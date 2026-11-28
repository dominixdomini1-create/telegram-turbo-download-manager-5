//! Real Telegram MTProto integration using `grammers-client 0.7` (MIT / Apache-2.0).
//!
//! V12 Capabilities & Hardening:
//! - Persistent versioned DPAPI session vault (`SessionEnvelope` v1) + DPAPI API credential vault
//! - Automatic non-destructive V11 raw-DPAPI -> V12 envelope migration with `.v11.bak` backup
//! - Automatic startup session restoration (`auto_restore`) without showing login screen
//! - Safe shutdown (`shutdown_disconnect`) that NEVER invokes Telegram `sign_out()`
//! - Explicit logout (`logout`) and explicit credential wipe
//! - FloodWait-protected `DialogCache` with Archived Chats, Saved Messages, and direct `@username` / `t.me/...` resolution
//! - `Media::Photo`, `Media::Document`, album (`grouped_id`), zero-RPC inline thumbnails, and lazy cached avatars
//! - Clean-room TDL-parity workflows: direct `t.me/.../<msg_id>` downloads, filtered JSON chat/member export
//!   with dry-run preview, single/album file uploads with real byte progress, and forward/clone with dry-run.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use grammers_client::types::media::Media;
use grammers_client::types::photo_sizes::PhotoSize;
use grammers_client::types::{Chat, InputMedia, InputMessage};
use grammers_client::{Client, Config, InitParams, SignInError};
use grammers_session::{PackedChat, Session};
use grammers_tl_types as tl;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncSeekExt, ReadBuf};
use tokio::sync::{Mutex, RwLock};

use crate::export::{
    classify_media_kind, matches_export_filter, write_json_export_atomic, ExportChatResult,
    ExportFilter, ExportMembersResult, ExportedMember, ExportedMessage, ForwardResult,
    UploadResult,
};
use crate::links::{
    expand_stripped_jpeg, jpeg_bytes_to_data_url, parse_telegram_target, TelegramTarget,
};
use crate::redact::redact_secrets;
use crate::source::{ChunkRequest, ChunkSource, FetchError};
use crate::vault::{self, LoadedSession, SessionEnvelopeMeta, SessionVaultStatus, VaultError};

const DIALOG_CACHE_TTL: Duration = Duration::from_secs(300);
const DIALOG_SINGLEFLIGHT_FRESH_WINDOW: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TelegramAccountInfo {
    pub id: i64,
    pub first_name: String,
    pub username: Option<String>,
    pub phone: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatSummary {
    pub id: i64,
    pub title: String,
    pub kind: String,
    pub username: Option<String>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub has_photo: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatsResponse {
    pub chats: Vec<ChatSummary>,
    pub from_cache: bool,
    pub cached_at_unix: Option<i64>,
    pub flood_wait_remaining_secs: Option<u64>,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MediaItem {
    pub chat_id: i64,
    pub message_id: i32,
    pub filename: String,
    pub size: u64,
    pub mime_type: String,
    pub date_unix: i64,
    pub dc_id: Option<u32>,
    #[serde(default)]
    pub media_kind: String,
    #[serde(default)]
    pub grouped_id: Option<i64>,
    #[serde(default)]
    pub caption: String,
    #[serde(default)]
    pub thumbnail_data_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MediaPage {
    pub items: Vec<MediaItem>,
    pub next_offset_id: Option<i32>,
    pub has_more: bool,
    pub scanned_messages: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolvedLinkResult {
    pub chat: ChatSummary,
    pub message_id: Option<i32>,
    pub media_item: Option<MediaItem>,
    pub album_items: Vec<MediaItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum LiveAuthState {
    Disconnected,
    AwaitingCode { phone: String },
    AwaitingPassword { hint: String },
    Ready { account: TelegramAccountInfo },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoRestoreResult {
    pub state: LiveAuthState,
    pub restored: bool,
    pub migrated_from_v11: bool,
    pub recovered_from_backup: bool,
    pub has_saved_credentials: bool,
    pub saved_api_id: Option<i32>,
    pub vault_status: SessionVaultStatus,
    pub warning: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedSessionDiagnostics {
    pub session_path: String,
    pub credentials_path: String,
    pub has_saved_credentials: bool,
    pub saved_api_id: Option<i32>,
    pub vault_status: SessionVaultStatus,
}

enum PendingLogin {
    None,
    Code(grammers_client::types::LoginToken),
    Password(Box<grammers_client::types::PasswordToken>),
}

/// Generic cached-dialog + single-flight + FloodWait coordinator.
/// Parameterized by the resolved peer type `P` (`grammers_client::types::Chat` in production,
/// lightweight test peers in deterministic unit tests).
pub struct DialogCache<P: Clone> {
    inner: Mutex<DialogCacheInner<P>>,
    refresh_lock: Mutex<()>,
}

struct DialogCacheInner<P> {
    peers: HashMap<i64, P>,
    summaries: Vec<ChatSummary>,
    cached_at: Option<Instant>,
    cached_at_unix: Option<i64>,
    flood_wait_until: Option<Instant>,
}

impl<P: Clone> Default for DialogCache<P> {
    fn default() -> Self {
        Self::new()
    }
}

impl<P: Clone> DialogCache<P> {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(DialogCacheInner {
                peers: HashMap::new(),
                summaries: Vec::new(),
                cached_at: None,
                cached_at_unix: None,
                flood_wait_until: None,
            }),
            refresh_lock: Mutex::new(()),
        }
    }

    pub async fn clear(&self) {
        let mut g = self.inner.lock().await;
        g.peers.clear();
        g.summaries.clear();
        g.cached_at = None;
        g.cached_at_unix = None;
        g.flood_wait_until = None;
    }

    pub async fn get_peer(&self, chat_id: i64) -> Option<P> {
        self.inner.lock().await.peers.get(&chat_id).cloned()
    }

    pub async fn get_summary(&self, chat_id: i64) -> Option<ChatSummary> {
        self.inner
            .lock()
            .await
            .summaries
            .iter()
            .find(|s| s.id == chat_id)
            .cloned()
    }

    /// Inserts or updates a directly resolved peer (e.g., from `@username` or `t.me/...`)
    /// so it can be browsed or downloaded immediately without invoking `messages.getDialogs`.
    pub async fn upsert_peer(&self, summary: ChatSummary, peer: P) {
        let mut g = self.inner.lock().await;
        g.peers.insert(summary.id, peer);
        if let Some(existing) = g.summaries.iter_mut().find(|s| s.id == summary.id) {
            *existing = summary;
        } else {
            g.summaries.insert(0, summary);
        }
    }

    pub async fn flood_wait_remaining(&self) -> Option<u64> {
        let now = Instant::now();
        let mut g = self.inner.lock().await;
        match g.flood_wait_until {
            Some(until) if until > now => Some(until.duration_since(now).as_secs().max(1)),
            Some(_) => {
                g.flood_wait_until = None;
                None
            }
            None => None,
        }
    }

    /// Loads dialogs using the cache unless `force_refresh` is true or the cache is empty/expired.
    /// Deduplicates concurrent refreshes via `refresh_lock`, enforces active FloodWait cooldowns,
    /// and preserves cached dialogs if a refresh encounters a FloodWait or transient error.
    pub async fn get_or_refresh<F, Fut>(
        &self,
        limit: usize,
        force_refresh: bool,
        fetch_fn: F,
    ) -> Result<ChatsResponse, String>
    where
        F: FnOnce(usize) -> Fut,
        Fut: Future<Output = Result<Vec<(ChatSummary, P)>, String>>,
    {
        let now = Instant::now();
        {
            let mut g = self.inner.lock().await;
            let flood_rem = remaining_flood(&mut g.flood_wait_until, now);
            let cache_fresh = !g.summaries.is_empty()
                && g.cached_at
                    .map(|t| now.saturating_duration_since(t) < DIALOG_CACHE_TTL)
                    .unwrap_or(false);
            if !force_refresh && cache_fresh {
                return Ok(ChatsResponse {
                    chats: g.summaries.iter().take(limit).cloned().collect(),
                    from_cache: true,
                    cached_at_unix: g.cached_at_unix,
                    flood_wait_remaining_secs: flood_rem,
                    warning: flood_rem.map(|s| {
                        format!(
                            "FLOOD_WAIT:{s}:dialogs:Telegram rate limit active ({s}s remaining); showing cached chats."
                        )
                    }),
                });
            }
        }

        // Single-flight lock: concurrent refresh requests serialize and reuse the fresh result.
        let _flight = self.refresh_lock.lock().await;
        let now = Instant::now();
        {
            let mut g = self.inner.lock().await;
            let flood_rem = remaining_flood(&mut g.flood_wait_until, now);
            let just_refreshed = !g.summaries.is_empty()
                && g.cached_at
                    .map(|t| now.saturating_duration_since(t) < DIALOG_SINGLEFLIGHT_FRESH_WINDOW)
                    .unwrap_or(false);
            if just_refreshed {
                return Ok(ChatsResponse {
                    chats: g.summaries.iter().take(limit).cloned().collect(),
                    from_cache: true,
                    cached_at_unix: g.cached_at_unix,
                    flood_wait_remaining_secs: flood_rem,
                    warning: None,
                });
            }
            if let Some(secs) = flood_rem {
                if !g.summaries.is_empty() {
                    return Ok(ChatsResponse {
                        chats: g.summaries.iter().take(limit).cloned().collect(),
                        from_cache: true,
                        cached_at_unix: g.cached_at_unix,
                        flood_wait_remaining_secs: Some(secs),
                        warning: Some(format!(
                            "FLOOD_WAIT:{secs}:dialogs:Telegram requested a {secs}s cooldown before refreshing dialogs; showing cached chats."
                        )),
                    });
                }
                return Err(format!(
                    "FLOOD_WAIT:{secs}:dialogs:Telegram requested a {secs}s cooldown on messages.getDialogs."
                ));
            }
        }

        let fetch_limit = limit.clamp(100, 250);
        match fetch_fn(fetch_limit).await {
            Ok(pairs) => {
                let mut g = self.inner.lock().await;
                g.peers.clear();
                g.summaries.clear();
                for (summary, peer) in pairs {
                    g.peers.insert(summary.id, peer);
                    g.summaries.push(summary);
                }
                let unix = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .ok();
                g.cached_at = Some(Instant::now());
                g.cached_at_unix = unix;
                g.flood_wait_until = None;
                Ok(ChatsResponse {
                    chats: g.summaries.iter().take(limit).cloned().collect(),
                    from_cache: false,
                    cached_at_unix: unix,
                    flood_wait_remaining_secs: None,
                    warning: None,
                })
            }
            Err(err) => {
                let mut g = self.inner.lock().await;
                if let Some(secs) = parse_flood_wait(&err) {
                    let wait = secs.max(1);
                    g.flood_wait_until = Some(Instant::now() + Duration::from_secs(wait));
                    if !g.summaries.is_empty() {
                        return Ok(ChatsResponse {
                            chats: g.summaries.iter().take(limit).cloned().collect(),
                            from_cache: true,
                            cached_at_unix: g.cached_at_unix,
                            flood_wait_remaining_secs: Some(wait),
                            warning: Some(format!("FLOOD_WAIT:{wait}:dialogs:{err}")),
                        });
                    }
                    return Err(format!("FLOOD_WAIT:{wait}:dialogs:{err}"));
                }
                Err(err)
            }
        }
    }
}

fn remaining_flood(slot: &mut Option<Instant>, now: Instant) -> Option<u64> {
    match *slot {
        Some(until) if until > now => Some(until.duration_since(now).as_secs().max(1)),
        Some(_) => {
            *slot = None;
            None
        }
        None => None,
    }
}

pub struct TelegramSessionManager {
    session_vault_path: PathBuf,
    credentials_vault_path: PathBuf,
    client: Mutex<Option<Client>>,
    pending: Mutex<PendingLogin>,
    state: Mutex<LiveAuthState>,
    last_warning: Mutex<Option<String>>,
    envelope_meta: Mutex<Option<SessionEnvelopeMeta>>,
    dialogs: DialogCache<Chat>,
    avatar_cache: Mutex<HashMap<i64, Option<String>>>,
}

impl TelegramSessionManager {
    pub fn new(session_vault_path: PathBuf) -> Self {
        let credentials_vault_path = session_vault_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("api_credentials.dpapi");
        Self {
            session_vault_path,
            credentials_vault_path,
            client: Mutex::new(None),
            pending: Mutex::new(PendingLogin::None),
            state: Mutex::new(LiveAuthState::Disconnected),
            last_warning: Mutex::new(None),
            envelope_meta: Mutex::new(None),
            dialogs: DialogCache::new(),
            avatar_cache: Mutex::new(HashMap::new()),
        }
    }

    pub async fn status(&self) -> LiveAuthState {
        self.state.lock().await.clone()
    }

    pub async fn take_warning(&self) -> Option<String> {
        self.last_warning.lock().await.take()
    }

    pub async fn dialog_flood_wait_remaining(&self) -> Option<u64> {
        self.dialogs.flood_wait_remaining().await
    }

    pub fn session_path(&self) -> &Path {
        &self.session_vault_path
    }

    pub fn credentials_path(&self) -> &Path {
        &self.credentials_vault_path
    }

    /// Returns safe, redacted session storage diagnostics (never returns `api_hash` or session bytes).
    pub fn diagnostics(&self) -> SavedSessionDiagnostics {
        let vault_status = vault::inspect_session_vault(&self.session_vault_path);
        let saved_creds = vault::load_api_credentials(&self.credentials_vault_path)
            .ok()
            .flatten();
        SavedSessionDiagnostics {
            session_path: self.session_vault_path.to_string_lossy().to_string(),
            credentials_path: self.credentials_vault_path.to_string_lossy().to_string(),
            has_saved_credentials: saved_creds.is_some(),
            saved_api_id: saved_creds.map(|c| c.api_id),
            vault_status,
        }
    }

    /// Loads an existing session from disk with V11->V12 migration and `.bak` fallback.
    /// NEVER silently overwrites or deletes a corrupt/undecryptable file.
    async fn load_session_strict(&self) -> Result<(Option<Session>, bool, bool), VaultError> {
        match vault::load_session_with_backup_fallback(&self.session_vault_path) {
            Ok((LoadedSession::Missing, _)) => Ok((None, false, false)),
            Ok((
                LoadedSession::Loaded {
                    session_bytes,
                    meta,
                    migrated_from_v11,
                },
                recovered_from_backup,
            )) => {
                let sess = Session::load(&session_bytes)
                    .map_err(|e| VaultError::InvalidSessionPayload(e.to_string()))?;
                *self.envelope_meta.lock().await = Some(meta);
                Ok((Some(sess), migrated_from_v11, recovered_from_backup))
            }
            Err(e) => Err(e),
        }
    }

    async fn persist_session_for_account(
        &self,
        client: &Client,
        account_id: Option<i64>,
    ) -> Result<(), String> {
        let bytes = client.session().save();
        let existing_created = self
            .envelope_meta
            .lock()
            .await
            .as_ref()
            .map(|m| m.created_unix);
        let meta = vault::save_session_envelope(
            &self.session_vault_path,
            &bytes,
            account_id,
            existing_created,
        )
        .map_err(|e| {
            format!(
                "Failed to save DPAPI-protected session: {}",
                redact_secrets(&e.to_string())
            )
        })?;
        *self.envelope_meta.lock().await = Some(meta);
        Ok(())
    }

    fn persist_credentials(&self, api_id: i32, api_hash: &str) -> Result<(), String> {
        vault::save_api_credentials(&self.credentials_vault_path, api_id, api_hash)
            .map(|_| ())
            .map_err(|e| {
                format!(
                    "Failed to save DPAPI-protected API credentials: {}",
                    redact_secrets(&e.to_string())
                )
            })
    }

    /// Automatic startup session restoration (V12 Milestone 1):
    /// 1. Checks for saved DPAPI API credentials (`api_credentials.dpapi`) and session vault
    ///    (`telegram_session.dpapi`, automatically migrating legacy V11 raw-DPAPI format).
    /// 2. Connects to Telegram MTProto and verifies `is_authorized()`.
    /// 3. If authorized, updates `last_restored_unix` atomically and returns `restored = true`
    ///    so the UI enters the authenticated workspace directly without showing the login screen.
    /// 4. If a stored session exists but fails decryption/parsing, preserves the file untouched
    ///    and returns an actionable recovery message in `error`.
    pub async fn auto_restore(&self) -> AutoRestoreResult {
        let initial_status = vault::inspect_session_vault(&self.session_vault_path);

        // If already Ready in memory, return immediately.
        if let LiveAuthState::Ready { account } = self.state.lock().await.clone() {
            let saved = vault::load_api_credentials(&self.credentials_vault_path)
                .ok()
                .flatten();
            return AutoRestoreResult {
                state: LiveAuthState::Ready { account },
                restored: true,
                migrated_from_v11: false,
                recovered_from_backup: false,
                has_saved_credentials: saved.is_some(),
                saved_api_id: saved.map(|c| c.api_id),
                vault_status: initial_status,
                warning: None,
                error: None,
            };
        }

        let creds = match vault::load_api_credentials(&self.credentials_vault_path) {
            Ok(Some(c)) => c,
            Ok(None) => {
                let warning = if initial_status.exists {
                    Some(
                        "A saved Telegram session was found, but API credentials are not yet stored in this vault. Enter your API ID and API Hash once to restore it."
                            .to_string(),
                    )
                } else {
                    None
                };
                return AutoRestoreResult {
                    state: LiveAuthState::Disconnected,
                    restored: false,
                    migrated_from_v11: false,
                    recovered_from_backup: false,
                    has_saved_credentials: false,
                    saved_api_id: None,
                    vault_status: initial_status,
                    warning,
                    error: None,
                };
            }
            Err(e) => {
                return AutoRestoreResult {
                    state: LiveAuthState::Disconnected,
                    restored: false,
                    migrated_from_v11: false,
                    recovered_from_backup: false,
                    has_saved_credentials: false,
                    saved_api_id: None,
                    vault_status: initial_status,
                    warning: None,
                    error: Some(redact_secrets(&e.to_string())),
                };
            }
        };

        let (maybe_session, migrated_from_v11, recovered_from_backup) = match self
            .load_session_strict()
            .await
        {
            Ok(triple) => triple,
            Err(e) => {
                return AutoRestoreResult {
                        state: LiveAuthState::Disconnected,
                        restored: false,
                        migrated_from_v11: false,
                        recovered_from_backup: false,
                        has_saved_credentials: true,
                        saved_api_id: Some(creds.api_id),
                        vault_status: vault::inspect_session_vault(&self.session_vault_path),
                        warning: None,
                        error: Some(format!(
                            "Saved Telegram session could not be restored ({}). Existing file was preserved untouched.",
                            redact_secrets(&e.to_string())
                        )),
                    };
            }
        };

        let Some(session) = maybe_session else {
            return AutoRestoreResult {
                state: LiveAuthState::Disconnected,
                restored: false,
                migrated_from_v11: false,
                recovered_from_backup: false,
                has_saved_credentials: true,
                saved_api_id: Some(creds.api_id),
                vault_status: vault::inspect_session_vault(&self.session_vault_path),
                warning: None,
                error: None,
            };
        };

        match self
            .connect_with_session(creds.api_id, creds.api_hash.clone(), session)
            .await
        {
            Ok(LiveAuthState::Ready { account }) => {
                let mut warn_parts = Vec::new();
                if migrated_from_v11 {
                    warn_parts.push(
                        "Migrated V11 Telegram session to V12 versioned DPAPI envelope (.v11.bak preserved)."
                            .to_string(),
                    );
                }
                if recovered_from_backup {
                    warn_parts.push(
                        "Recovered Telegram session automatically from verified .bak backup."
                            .to_string(),
                    );
                }
                AutoRestoreResult {
                    state: LiveAuthState::Ready { account },
                    restored: true,
                    migrated_from_v11,
                    recovered_from_backup,
                    has_saved_credentials: true,
                    saved_api_id: Some(creds.api_id),
                    vault_status: vault::inspect_session_vault(&self.session_vault_path),
                    warning: if warn_parts.is_empty() {
                        None
                    } else {
                        Some(warn_parts.join(" "))
                    },
                    error: None,
                }
            }
            Ok(other_state) => AutoRestoreResult {
                state: other_state,
                restored: false,
                migrated_from_v11,
                recovered_from_backup,
                has_saved_credentials: true,
                saved_api_id: Some(creds.api_id),
                vault_status: vault::inspect_session_vault(&self.session_vault_path),
                warning: Some(
                    "Saved Telegram session is no longer authorized (expired or revoked in Telegram). Please sign in again."
                        .to_string(),
                ),
                error: None,
            },
            Err(e) => AutoRestoreResult {
                state: LiveAuthState::Disconnected,
                restored: false,
                migrated_from_v11,
                recovered_from_backup,
                has_saved_credentials: true,
                saved_api_id: Some(creds.api_id),
                vault_status: vault::inspect_session_vault(&self.session_vault_path),
                warning: None,
                error: Some(redact_secrets(&e)),
            },
        }
    }

    async fn connect_with_session(
        &self,
        api_id: i32,
        api_hash: String,
        session: Session,
    ) -> Result<LiveAuthState, String> {
        let client = Client::connect(Config {
            session,
            api_id,
            api_hash: api_hash.clone(),
            params: InitParams {
                device_model: "Windows 11 x64".into(),
                system_version: "Windows 11".into(),
                app_version: "1.2.0".into(),
                ..Default::default()
            },
        })
        .await
        .map_err(|e| {
            format!(
                "MTProto connection failed: {}",
                redact_secrets(&e.to_string())
            )
        })?;

        let authorized = client.is_authorized().await.map_err(|e| {
            format!(
                "Authorization check failed: {}",
                redact_secrets(&e.to_string())
            )
        })?;

        let new_state = if authorized {
            let me = client
                .get_me()
                .await
                .map_err(|e| format!("get_me failed: {}", redact_secrets(&e.to_string())))?;
            self.persist_credentials(api_id, &api_hash)?;
            self.persist_session_for_account(&client, Some(me.id()))
                .await?;
            LiveAuthState::Ready {
                account: TelegramAccountInfo {
                    id: me.id(),
                    first_name: me.first_name().to_string(),
                    username: me.username().map(str::to_string),
                    phone: me.phone().map(str::to_string),
                },
            }
        } else {
            LiveAuthState::Disconnected
        };

        self.dialogs.clear().await;
        self.avatar_cache.lock().await.clear();
        *self.client.lock().await = Some(client);
        *self.state.lock().await = new_state.clone();
        Ok(new_state)
    }

    pub async fn connect_and_restore(
        &self,
        api_id: i32,
        api_hash: String,
    ) -> Result<LiveAuthState, String> {
        let session = match self.load_session_strict().await {
            Ok((Some(sess), migrated, recovered)) => {
                if migrated {
                    *self.last_warning.lock().await = Some(
                        "Migrated V11 Telegram session to V12 DPAPI envelope (.v11.bak preserved)."
                            .to_string(),
                    );
                } else if recovered {
                    *self.last_warning.lock().await =
                        Some("Recovered Telegram session from verified .bak backup.".to_string());
                }
                sess
            }
            Ok((None, _, _)) => Session::new(),
            Err(e) => {
                // NEVER overwrite or wipe an unreadable existing vault automatically.
                let msg = format!(
                    "Existing Telegram session vault could not be loaded ({}). File was preserved untouched; use explicit logout or reset data to start a fresh session.",
                    redact_secrets(&e.to_string())
                );
                *self.last_warning.lock().await = Some(msg.clone());
                return Err(msg);
            }
        };

        self.connect_with_session(api_id, api_hash, session).await
    }

    pub async fn request_login_code(
        &self,
        api_id: i32,
        api_hash: String,
        phone: String,
    ) -> Result<LiveAuthState, String> {
        // Save API credentials safely so auto-restore works immediately on next launch.
        self.persist_credentials(api_id, &api_hash)?;

        // Try restoring first; if already authorized, do not start a duplicate login flow.
        let restored = match self.load_session_strict().await {
            Ok((Some(sess), _, _)) => {
                self.connect_with_session(api_id, api_hash.clone(), sess)
                    .await?
            }
            Ok((None, _, _)) => {
                self.connect_with_session(api_id, api_hash.clone(), Session::new())
                    .await?
            }
            Err(e) => {
                // Start a fresh in-memory session for explicit new login, WITHOUT deleting the old file until sign-in succeeds.
                *self.last_warning.lock().await = Some(format!(
                    "Previous session file could not be unlocked ({}); requesting fresh login code.",
                    redact_secrets(&e.to_string())
                ));
                self.connect_with_session(api_id, api_hash.clone(), Session::new())
                    .await?
            }
        };

        if let LiveAuthState::Ready { account } = restored {
            return Ok(LiveAuthState::Ready { account });
        }

        let client = self
            .client
            .lock()
            .await
            .clone()
            .ok_or_else(|| "Client not connected".to_string())?;
        let token = client.request_login_code(&phone).await.map_err(|e| {
            format_rpc_error(
                "auth",
                &format!(
                    "request_login_code failed: {}",
                    redact_secrets(&e.to_string())
                ),
            )
        })?;
        *self.pending.lock().await = PendingLogin::Code(token);
        let st = LiveAuthState::AwaitingCode { phone };
        *self.state.lock().await = st.clone();
        Ok(st)
    }

    /// Retry-safe login code verification (`sign_in` borrows `&LoginToken`, keeping it on InvalidCode).
    pub async fn sign_in_code(&self, code: &str) -> Result<LiveAuthState, String> {
        let client = self
            .client
            .lock()
            .await
            .clone()
            .ok_or_else(|| "Client not connected".to_string())?;
        let mut guard = self.pending.lock().await;
        let PendingLogin::Code(ref token) = *guard else {
            return Err("No pending login code token".into());
        };
        match client.sign_in(token, code.trim()).await {
            Ok(user) => {
                *guard = PendingLogin::None;
                drop(guard);
                self.persist_session_for_account(&client, Some(user.id()))
                    .await?;
                self.dialogs.clear().await;
                self.avatar_cache.lock().await.clear();
                let st = LiveAuthState::Ready {
                    account: TelegramAccountInfo {
                        id: user.id(),
                        first_name: user.first_name().to_string(),
                        username: user.username().map(str::to_string),
                        phone: user.phone().map(str::to_string),
                    },
                };
                *self.state.lock().await = st.clone();
                Ok(st)
            }
            Err(SignInError::PasswordRequired(pwd_token)) => {
                let hint = pwd_token.hint().unwrap_or("").to_string();
                *guard = PendingLogin::Password(Box::new(pwd_token));
                drop(guard);
                let st = LiveAuthState::AwaitingPassword { hint };
                *self.state.lock().await = st.clone();
                Ok(st)
            }
            Err(SignInError::InvalidCode) => {
                Err("Invalid login code. Please check the code and try again.".into())
            }
            Err(e) => Err(format_rpc_error(
                "auth",
                &format!("Sign-in failed: {}", redact_secrets(&e.to_string())),
            )),
        }
    }

    /// 2FA verification compatible with `grammers-client 0.7.0` where `SignInError::InvalidPassword`
    /// is a unit variant and `check_password` consumes `PasswordToken` (F-NEW-02 fixed).
    /// On failure, resets auth state to `Disconnected` so the UI never deadlocks on a consumed token.
    pub async fn verify_2fa_password(&self, password: &str) -> Result<LiveAuthState, String> {
        let client = self
            .client
            .lock()
            .await
            .clone()
            .ok_or_else(|| "Client not connected".to_string())?;
        let mut guard = self.pending.lock().await;
        let pending = std::mem::replace(&mut *guard, PendingLogin::None);
        drop(guard);
        let PendingLogin::Password(pwd_token) = pending else {
            *self.state.lock().await = LiveAuthState::Disconnected;
            return Err("No pending 2FA password token; please restart login.".into());
        };
        match client.check_password(*pwd_token, password).await {
            Ok(user) => {
                self.persist_session_for_account(&client, Some(user.id()))
                    .await?;
                self.dialogs.clear().await;
                self.avatar_cache.lock().await.clear();
                let st = LiveAuthState::Ready {
                    account: TelegramAccountInfo {
                        id: user.id(),
                        first_name: user.first_name().to_string(),
                        username: user.username().map(str::to_string),
                        phone: user.phone().map(str::to_string),
                    },
                };
                *self.state.lock().await = st.clone();
                Ok(st)
            }
            Err(SignInError::InvalidPassword) => {
                *self.state.lock().await = LiveAuthState::Disconnected;
                Err(
                    "Incorrect 2FA password. Please request a fresh login code to retry safely."
                        .into(),
                )
            }
            Err(e) => {
                *self.state.lock().await = LiveAuthState::Disconnected;
                Err(format_rpc_error(
                    "auth",
                    &format!(
                        "2FA verification failed ({}); please restart login.",
                        redact_secrets(&e.to_string())
                    ),
                ))
            }
        }
    }

    /// Normal application shutdown handler (V12 Milestone 1):
    /// Persists the latest authorized session state (including any newly authorized DCs)
    /// and cleanly drops the MTProto `Client` WITHOUT calling Telegram `sign_out()` and
    /// WITHOUT deleting any persisted session or credential files.
    pub async fn shutdown_disconnect(&self) {
        let current_account_id = match &*self.state.lock().await {
            LiveAuthState::Ready { account } => Some(account.id),
            _ => None,
        };
        if let Some(client) = self.client.lock().await.take() {
            if current_account_id.is_some() {
                let _ = self
                    .persist_session_for_account(&client, current_account_id)
                    .await;
            }
            drop(client);
        }
        *self.pending.lock().await = PendingLogin::None;
        *self.state.lock().await = LiveAuthState::Disconnected;
    }

    /// Explicit user-initiated logout compatible with `grammers-client 0.7.0`:
    /// Calls `sign_out()`, drops `Client`, and deletes stored session vault files.
    /// When `wipe_credentials` is true, also deletes `api_credentials.dpapi`.
    pub async fn logout_with_options(&self, wipe_credentials: bool) -> Result<(), String> {
        let mut errors = Vec::new();
        if let Some(client) = self.client.lock().await.take() {
            if let Err(e) = client.sign_out().await {
                errors.push(format!(
                    "Remote Telegram sign_out failed: {}",
                    redact_secrets(&e.to_string())
                ));
            }
            drop(client);
        }
        self.dialogs.clear().await;
        self.avatar_cache.lock().await.clear();
        *self.pending.lock().await = PendingLogin::None;
        *self.envelope_meta.lock().await = None;
        *self.state.lock().await = LiveAuthState::Disconnected;

        if let Err(e) = vault::remove_session_files(&self.session_vault_path) {
            errors.push(format!("Failed to delete local DPAPI session vault: {e}"));
        } else if self.session_vault_path.exists() {
            errors.push("Local DPAPI session vault still exists after deletion attempt".into());
        }

        if wipe_credentials {
            if let Err(e) = vault::remove_api_credentials(&self.credentials_vault_path) {
                errors.push(format!("Failed to delete local API credentials vault: {e}"));
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    /// Backwards-compatible explicit logout (deletes session vault, retains API credentials unless explicitly wiped).
    pub async fn logout(&self) -> Result<(), String> {
        self.logout_with_options(false).await
    }

    /// Resolves a `Chat` peer from the in-memory dialog cache first, then an optional
    /// persisted 17-byte `PackedChat` hex hint (preserving access_hash across restarts and
    /// 6-day offline periods even for unjoined public channels or chats outside the top 200
    /// dialogs), before falling back to `messages.getDialogs`.
    async fn resolve_chat_with_hint(
        &self,
        client: &Client,
        chat_id: i64,
        peer_hex: Option<&str>,
    ) -> Result<Chat, String> {
        if let Some(cached) = self.dialogs.get_peer(chat_id).await {
            return Ok(cached);
        }
        if let Some(hex_str) = peer_hex.filter(|s| !s.trim().is_empty()) {
            if let Ok(packed) = decode_packed_chat_hex(hex_str) {
                if packed.id == chat_id {
                    if let Ok(chat) = client.unpack_chat(packed).await {
                        let summary = summarize_chat(&chat, false);
                        self.dialogs.upsert_peer(summary, chat.clone()).await;
                        return Ok(chat);
                    }
                }
            }
        }
        self.resolve_chat(client, chat_id).await
    }

    /// Resolves a `Chat` peer from the in-memory dialog cache first to avoid calling
    /// `messages.getDialogs` on every channel click or download enqueue (V11/V12 FloodWait fix).
    async fn resolve_chat(&self, client: &Client, chat_id: i64) -> Result<Chat, String> {
        if let Some(cached) = self.dialogs.get_peer(chat_id).await {
            return Ok(cached);
        }
        let _ = self
            .dialogs
            .get_or_refresh(200, false, |fetch_limit| {
                fetch_dialogs_rpc(client.clone(), fetch_limit)
            })
            .await?;
        self.dialogs
            .get_peer(chat_id)
            .await
            .ok_or_else(|| format!("Chat {chat_id} not found in cached dialogs"))
    }

    pub async fn get_cached_chat_title(&self, chat_id: i64) -> Option<String> {
        self.dialogs.get_summary(chat_id).await.map(|s| s.title)
    }

    /// Resolves `@username`, `t.me/<username>`, `t.me/<username>/<msg_id>`, or `t.me/c/<id>/<msg_id>`.
    /// Inserts resolved peers directly into `DialogCache` so opening/downloading needs zero `getDialogs`.
    pub async fn resolve_link_or_username(
        &self,
        raw_input: &str,
    ) -> Result<ResolvedLinkResult, String> {
        let target = parse_telegram_target(raw_input)?;
        let client = self
            .client
            .lock()
            .await
            .clone()
            .ok_or_else(|| "Not connected to Telegram".to_string())?;

        match target {
            TelegramTarget::Username { username } => {
                let chat = client
                    .resolve_username(&username)
                    .await
                    .map_err(|e| format_rpc_error("resolve", &e.to_string()))?
                    .ok_or_else(|| {
                        format!("Telegram user or channel '@{username}' was not found")
                    })?;
                let summary = summarize_chat(&chat, false);
                self.dialogs.upsert_peer(summary.clone(), chat).await;
                Ok(ResolvedLinkResult {
                    chat: summary,
                    message_id: None,
                    media_item: None,
                    album_items: Vec::new(),
                })
            }
            TelegramTarget::PublicMessage {
                username,
                message_id,
            } => {
                let chat = client
                    .resolve_username(&username)
                    .await
                    .map_err(|e| format_rpc_error("resolve", &e.to_string()))?
                    .ok_or_else(|| format!("Telegram channel '@{username}' was not found"))?;
                let summary = summarize_chat(&chat, false);
                self.dialogs
                    .upsert_peer(summary.clone(), chat.clone())
                    .await;
                let (media_item, album_items) =
                    fetch_message_and_album(&client, &chat, message_id).await?;
                Ok(ResolvedLinkResult {
                    chat: summary,
                    message_id: Some(message_id),
                    media_item,
                    album_items,
                })
            }
            TelegramTarget::PrivateMessage {
                channel_id,
                message_id,
            } => {
                let chat = self.resolve_chat(&client, channel_id).await.map_err(|_| {
                    format!(
                        "Private channel {channel_id} not found in your loaded dialogs. Make sure your account is a member and refresh chats once."
                    )
                })?;
                let summary = summarize_chat(&chat, false);
                let (media_item, album_items) =
                    fetch_message_and_album(&client, &chat, message_id).await?;
                Ok(ResolvedLinkResult {
                    chat: summary,
                    message_id: Some(message_id),
                    media_item,
                    album_items,
                })
            }
        }
    }

    /// Lists dialogs using the in-memory cache with single-flight deduplication and FloodWait
    /// preservation. Includes Saved Messages and Archived Chats (`archived: true`).
    pub async fn list_chats(
        &self,
        limit: usize,
        force_refresh: bool,
    ) -> Result<ChatsResponse, String> {
        let client = self
            .client
            .lock()
            .await
            .clone()
            .ok_or_else(|| "Not connected to Telegram".to_string())?;
        let bounded_limit = limit.clamp(1, 250);
        self.dialogs
            .get_or_refresh(bounded_limit, force_refresh, |fetch_limit| {
                fetch_dialogs_rpc(client, fetch_limit)
            })
            .await
    }

    /// Lazily fetches and caches a chat avatar thumbnail as a JPEG data URL.
    pub async fn get_chat_avatar(&self, chat_id: i64) -> Result<Option<String>, String> {
        if let Some(cached) = self.avatar_cache.lock().await.get(&chat_id).cloned() {
            return Ok(cached);
        }
        let client = self
            .client
            .lock()
            .await
            .clone()
            .ok_or_else(|| "Not connected to Telegram".to_string())?;
        let chat = self.resolve_chat(&client, chat_id).await?;
        let Some(downloadable) = chat.photo_downloadable(false) else {
            self.avatar_cache.lock().await.insert(chat_id, None);
            return Ok(None);
        };
        let mut iter = client.iter_download(&downloadable);
        let mut bytes = Vec::new();
        while let Some(chunk) = iter
            .next()
            .await
            .map_err(|e| format_rpc_error("avatar", &e.to_string()))?
        {
            bytes.extend_from_slice(&chunk);
            if bytes.len() > 256 * 1024 {
                break;
            }
        }
        let data_url = if bytes.is_empty() {
            None
        } else {
            Some(jpeg_bytes_to_data_url(&bytes))
        };
        self.avatar_cache
            .lock()
            .await
            .insert(chat_id, data_url.clone());
        Ok(data_url)
    }

    /// Loads downloadable documents, videos, audio, archives, AND photos (including album
    /// `grouped_id` metadata and zero-RPC inline thumbnails) from a specific chat using
    /// the cached peer and real `offset_id` pagination.
    pub async fn list_media(
        &self,
        chat_id: i64,
        limit: usize,
        offset_id: Option<i32>,
    ) -> Result<MediaPage, String> {
        let client = self
            .client
            .lock()
            .await
            .clone()
            .ok_or_else(|| "Not connected to Telegram".to_string())?;
        let chat = self.resolve_chat(&client, chat_id).await?;
        let bounded_limit = limit.clamp(1, 200);
        let max_scan = (bounded_limit * 6).clamp(120, 400);

        let mut iter = client.iter_messages(&chat);
        if let Some(oid) = offset_id {
            iter = iter.offset_id(oid);
        }

        let mut items = Vec::new();
        let mut scanned = 0usize;
        let mut last_msg_id: Option<i32> = None;
        let mut reached_end = false;

        loop {
            match iter.next().await {
                Ok(Some(msg)) => {
                    scanned += 1;
                    last_msg_id = Some(msg.id());
                    if let Some(item) = extract_media_item(chat_id, &msg) {
                        items.push(item);
                        if items.len() >= bounded_limit {
                            break;
                        }
                    }
                    if scanned >= max_scan {
                        break;
                    }
                }
                Ok(None) => {
                    reached_end = true;
                    break;
                }
                Err(e) => {
                    return Err(format_rpc_error("media", &e.to_string()));
                }
            }
        }

        Ok(MediaPage {
            items,
            next_offset_id: if reached_end { None } else { last_msg_id },
            has_more: !reached_end && last_msg_id.is_some(),
            scanned_messages: scanned,
        })
    }

    /// Clean-room TDL-parity JSON message & media metadata export with date/ID/type/query
    /// filtering and dry-run preview.
    pub async fn export_chat_json(
        &self,
        chat_id: i64,
        filter: ExportFilter,
        output_path: Option<&Path>,
    ) -> Result<ExportChatResult, String> {
        let client = self
            .client
            .lock()
            .await
            .clone()
            .ok_or_else(|| "Not connected to Telegram".to_string())?;
        let chat = self.resolve_chat(&client, chat_id).await?;
        let chat_title = chat.name().to_string();
        let max_scan = filter.max_messages.unwrap_or(500).clamp(1, 5_000);

        let mut iter = client.iter_messages(&chat);
        let mut scanned = 0usize;
        let mut messages = Vec::new();
        let mut total_media_bytes = 0u64;

        while scanned < max_scan {
            match iter.next().await {
                Ok(Some(msg)) => {
                    scanned += 1;
                    if let Some(min_id) = filter.min_id {
                        if msg.id() < min_id {
                            break;
                        }
                    }
                    let exported = message_to_exported(&msg);
                    if matches_export_filter(&exported, &filter) {
                        if let Some(sz) = exported.size {
                            total_media_bytes = total_media_bytes.saturating_add(sz);
                        }
                        messages.push(exported);
                    }
                }
                Ok(None) => break,
                Err(e) => return Err(format_rpc_error("export", &e.to_string())),
            }
        }

        let exported_at_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);

        let mut result = ExportChatResult {
            chat_id,
            chat_title,
            exported_at_unix,
            dry_run: filter.dry_run,
            output_path: None,
            scanned_messages: scanned,
            matched_messages: messages.len(),
            total_media_bytes,
            messages,
        };

        if !filter.dry_run {
            if let Some(path) = output_path {
                write_json_export_atomic(path, &result)
                    .map_err(|e| format!("Failed to write JSON export: {e}"))?;
                result.output_path = Some(path.to_string_lossy().to_string());
            }
        }

        Ok(result)
    }

    /// Clean-room TDL-parity channel/group member export where permitted by Telegram API & chat permissions.
    pub async fn export_members_json(
        &self,
        chat_id: i64,
        limit: usize,
        dry_run: bool,
        output_path: Option<&Path>,
    ) -> Result<ExportMembersResult, String> {
        let client = self
            .client
            .lock()
            .await
            .clone()
            .ok_or_else(|| "Not connected to Telegram".to_string())?;
        let chat = self.resolve_chat(&client, chat_id).await?;
        let chat_title = chat.name().to_string();
        let max_members = limit.clamp(1, 5_000);

        let mut iter = client.iter_participants(&chat);
        let mut members = Vec::new();
        while members.len() < max_members {
            match iter.next().await {
                Ok(Some(part)) => {
                    let role = match part.role {
                        grammers_client::types::participant::Role::Creator(_) => "creator",
                        grammers_client::types::participant::Role::Admin(_) => "admin",
                        grammers_client::types::participant::Role::Banned(_) => "banned",
                        grammers_client::types::participant::Role::Left(_) => "left",
                        grammers_client::types::participant::Role::User(_) => "member",
                        _ => "member",
                    };
                    members.push(ExportedMember {
                        id: part.user.id(),
                        first_name: part.user.first_name().to_string(),
                        last_name: part.user.last_name().map(str::to_string),
                        username: part.user.username().map(str::to_string),
                        is_bot: part.user.is_bot(),
                        role: role.to_string(),
                    });
                }
                Ok(None) => break,
                Err(e) => {
                    let raw = e.to_string();
                    if raw.contains("CHAT_ADMIN_REQUIRED") || raw.contains("CHANNEL_PRIVATE") {
                        return Err(
                            "Telegram restricts member list export for this chat (admin permission required)."
                                .into(),
                        );
                    }
                    return Err(format_rpc_error("members", &raw));
                }
            }
        }

        let exported_at_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);

        let mut result = ExportMembersResult {
            chat_id,
            chat_title,
            exported_at_unix,
            dry_run,
            output_path: None,
            total_members: members.len(),
            members,
        };

        if !dry_run {
            if let Some(path) = output_path {
                write_json_export_atomic(path, &result)
                    .map_err(|e| format!("Failed to write member export JSON: {e}"))?;
                result.output_path = Some(path.to_string_lossy().to_string());
            }
        }

        Ok(result)
    }

    /// Clean-room TDL-parity single or album file upload with real byte-level progress callback.
    pub async fn upload_files<F>(
        &self,
        chat_id: i64,
        file_paths: &[PathBuf],
        caption: &str,
        as_album: bool,
        on_progress: F,
    ) -> Result<UploadResult, String>
    where
        F: Fn(u64, u64, usize, usize, &str) + Send + Sync + 'static,
    {
        if file_paths.is_empty() {
            return Err("Select at least one file to upload".into());
        }
        let client = self
            .client
            .lock()
            .await
            .clone()
            .ok_or_else(|| "Not connected to Telegram".to_string())?;
        let chat = self.resolve_chat(&client, chat_id).await?;

        let mut file_sizes = Vec::with_capacity(file_paths.len());
        let mut grand_total = 0u64;
        for p in file_paths {
            let meta = tokio::fs::metadata(p)
                .await
                .map_err(|e| format!("Cannot read '{}': {e}", p.display()))?;
            if !meta.is_file() {
                return Err(format!("'{}' is not a regular file", p.display()));
            }
            grand_total = grand_total.saturating_add(meta.len());
            file_sizes.push(meta.len());
        }

        let progress_cb: UploadProgressCallback = Arc::new(on_progress);
        let uploaded_bytes_before = Arc::new(AtomicU64::new(0));
        let mut uploaded_handles = Vec::with_capacity(file_paths.len());

        for (idx, (path, &size)) in file_paths.iter().zip(file_sizes.iter()).enumerate() {
            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| format!("upload_{idx}.bin"));
            let mut f = tokio::fs::File::open(path)
                .await
                .map_err(|e| format!("Failed to open '{file_name}': {e}"))?;
            f.seek(io::SeekFrom::Start(0))
                .await
                .map_err(|e| format!("Seek failed on '{file_name}': {e}"))?;

            let file_read = Arc::new(AtomicU64::new(0));
            let base_done = uploaded_bytes_before.load(Ordering::Relaxed);
            let mut reader = ProgressAsyncReader {
                inner: f,
                file_read: file_read.clone(),
                base_done,
                grand_total,
                file_index: idx + 1,
                total_files: file_paths.len(),
                file_name: file_name.clone(),
                callback: progress_cb.clone(),
            };

            let uploaded = client
                .upload_stream(&mut reader, size as usize, file_name.clone())
                .await
                .map_err(|e| format!("Upload failed for '{file_name}': {e}"))?;
            uploaded_bytes_before.fetch_add(size, Ordering::Relaxed);
            progress_cb(
                uploaded_bytes_before.load(Ordering::Relaxed),
                grand_total,
                idx + 1,
                file_paths.len(),
                &file_name,
            );
            uploaded_handles.push(uploaded);
        }

        let mut sent_ids = Vec::new();
        let send_as_album = as_album && uploaded_handles.len() > 1;
        if send_as_album {
            let medias: Vec<InputMedia> = uploaded_handles
                .into_iter()
                .enumerate()
                .map(|(idx, up)| {
                    let cap = if idx == 0 { caption } else { "" };
                    InputMedia::caption(cap).file(up)
                })
                .collect();
            let msgs = client
                .send_album(&chat, medias)
                .await
                .map_err(|e| format_rpc_error("upload", &e.to_string()))?;
            for m in msgs.into_iter().flatten() {
                sent_ids.push(m.id());
            }
        } else {
            for (idx, up) in uploaded_handles.into_iter().enumerate() {
                let cap = if idx == 0 { caption } else { "" };
                let msg = client
                    .send_message(&chat, InputMessage::text(cap).file(up))
                    .await
                    .map_err(|e| format_rpc_error("upload", &e.to_string()))?;
                sent_ids.push(msg.id());
            }
        }

        Ok(UploadResult {
            chat_id,
            uploaded_files: file_paths.len(),
            total_bytes: grand_total,
            sent_message_ids: sent_ids,
            as_album: send_as_album,
        })
    }

    /// Clean-room TDL-parity message forward / clone (`drop_author: true`) with dry-run preview.
    pub async fn forward_messages(
        &self,
        source_chat_id: i64,
        destination_chat_id: i64,
        message_ids: &[i32],
        drop_author: bool,
        dry_run: bool,
    ) -> Result<ForwardResult, String> {
        if message_ids.is_empty() {
            return Err("Select at least one message to forward".into());
        }
        let client = self
            .client
            .lock()
            .await
            .clone()
            .ok_or_else(|| "Not connected to Telegram".to_string())?;
        let source = self.resolve_chat(&client, source_chat_id).await?;
        let dest = self.resolve_chat(&client, destination_chat_id).await?;

        let mode = if drop_author {
            "clone (drop author)"
        } else {
            "forward"
        };
        let summary = format!(
            "{} {} message(s) from '{}' -> '{}'",
            mode,
            message_ids.len(),
            source.name(),
            dest.name()
        );

        if dry_run {
            return Ok(ForwardResult {
                source_chat_id,
                destination_chat_id,
                message_ids: message_ids.to_vec(),
                drop_author,
                dry_run: true,
                forwarded_count: message_ids.len(),
                preview_summary: summary,
            });
        }

        let now_seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(1);
        let random_ids: Vec<i64> = message_ids
            .iter()
            .enumerate()
            .map(|(idx, &mid)| {
                now_seed.wrapping_add((idx as i64 + 1).wrapping_mul(7919)) ^ (mid as i64)
            })
            .collect();

        let request = tl::functions::messages::ForwardMessages {
            silent: false,
            background: false,
            with_my_score: false,
            drop_author,
            drop_media_captions: false,
            from_peer: source.pack().to_input_peer(),
            id: message_ids.to_vec(),
            random_id: random_ids,
            to_peer: dest.pack().to_input_peer(),
            top_msg_id: None,
            schedule_date: None,
            send_as: None,
            noforwards: false,
            quick_reply_shortcut: None,
        };
        client
            .invoke(&request)
            .await
            .map_err(|e| format_rpc_error("forward", &e.to_string()))?;

        Ok(ForwardResult {
            source_chat_id,
            destination_chat_id,
            message_ids: message_ids.to_vec(),
            drop_author,
            dry_run: false,
            forwarded_count: message_ids.len(),
            preview_summary: summary,
        })
    }

    pub async fn build_chunk_source_with_hint(
        &self,
        chat_id: i64,
        message_id: i32,
        peer_hex: Option<&str>,
        expected_media_id: Option<i64>,
        expected_size: Option<u64>,
    ) -> Result<BuiltChunkSource, String> {
        let client = self
            .client
            .lock()
            .await
            .clone()
            .ok_or_else(|| "Not connected to Telegram".to_string())?;
        let chat = self
            .resolve_chat_with_hint(&client, chat_id, peer_hex)
            .await?;
        let (location, identity, filename) =
            fetch_media_location(&client, &chat, message_id).await?;
        if let Some(exp_id) = expected_media_id {
            if identity.media_id != exp_id {
                return Err(format!(
                    "Remote Telegram media changed for chat {chat_id} message {message_id}: expected media_id={exp_id}, got {}",
                    identity.media_id
                ));
            }
        }
        if let Some(exp_size) = expected_size {
            if identity.size != exp_size {
                return Err(format!(
                    "Remote Telegram file size changed for chat {chat_id} message {message_id}: expected {exp_size} bytes, got {} bytes",
                    identity.size
                ));
            }
        }
        let encoded_peer = encode_packed_chat_hex(chat.pack());
        let media_id = identity.media_id;
        let size = identity.size;
        let src = Arc::new(GrammersChunkSource {
            client,
            chat,
            message_id,
            refresher: FileReferenceRefresher::new(location, identity),
            session_vault_path: self.session_vault_path.clone(),
        });
        Ok(BuiltChunkSource {
            source: src,
            filename,
            size,
            media_id,
            peer_hex: encoded_peer,
        })
    }

    pub async fn build_chunk_source(
        &self,
        chat_id: i64,
        message_id: i32,
    ) -> Result<(Arc<dyn ChunkSource>, String, u64), String> {
        let built = self
            .build_chunk_source_with_hint(chat_id, message_id, None, None, None)
            .await?;
        Ok((built.source, built.filename, built.size))
    }
}

/// Result of resolving a Telegram message into a resumable `ChunkSource` plus persistent peer/media identity.
pub struct BuiltChunkSource {
    pub source: Arc<dyn ChunkSource>,
    pub filename: String,
    pub size: u64,
    pub media_id: i64,
    pub peer_hex: String,
}

/// Immutable Telegram media identity verified across `FILE_REFERENCE_*` refreshes and app restarts
/// so an edited or replaced message can never silently corrupt an existing `.part` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaIdentity {
    pub media_kind: &'static str,
    pub media_id: i64,
    pub size: u64,
}

pub fn verify_media_identity(
    expected: &MediaIdentity,
    actual: &MediaIdentity,
) -> Result<(), String> {
    if expected.media_kind != actual.media_kind {
        return Err(format!(
            "Refreshed Telegram media kind changed (expected {}, got {})",
            expected.media_kind, actual.media_kind
        ));
    }
    if expected.media_id != actual.media_id {
        return Err(format!(
            "Refreshed Telegram media ID changed (expected {}, got {})",
            expected.media_id, actual.media_id
        ));
    }
    if expected.size != actual.size {
        return Err(format!(
            "Refreshed Telegram file size changed (expected {} bytes, got {} bytes)",
            expected.size, actual.size
        ));
    }
    Ok(())
}

/// Returns true for any Telegram `FILE_REFERENCE_*` error variant that requires refetching the
/// parent message to obtain a fresh `file_reference` token.
pub fn is_file_reference_error(msg: &str) -> bool {
    msg.contains("FILE_REFERENCE_EXPIRED")
        || msg.contains("FILE_REFERENCE_INVALID")
        || msg.contains("FILE_REFERENCE_EMPTY")
        || msg.contains("FILE_REFERENCE_")
}

/// Returns true when the Telegram authorization key or user session is permanently invalid.
pub fn is_auth_invalid_error(msg: &str) -> bool {
    msg.contains("AUTH_KEY_UNREGISTERED")
        || msg.contains("SESSION_REVOKED")
        || msg.contains("USER_DEACTIVATED")
        || msg.contains("AUTH_KEY_DUPLICATED")
}

/// Returns true when the referenced message/channel/file is permanently inaccessible or deleted.
pub fn is_permanent_media_error(msg: &str) -> bool {
    msg.contains("CHANNEL_PRIVATE")
        || msg.contains("MESSAGE_ID_INVALID")
        || msg.contains("LOCATION_INVALID")
        || msg.contains("FILE_ID_INVALID")
}

pub fn encode_packed_chat_hex(packed: PackedChat) -> String {
    hex::encode(packed.to_bytes())
}

pub fn decode_packed_chat_hex(raw: &str) -> Result<PackedChat, String> {
    let bytes = hex::decode(raw.trim()).map_err(|e| format!("Invalid peer_hex encoding: {e}"))?;
    PackedChat::from_bytes(&bytes).map_err(|e| format!("Invalid PackedChat bytes: {e}"))
}

/// Single-flight, identity-verified file-reference holder shared across all parallel workers of a job.
///
/// When multiple workers simultaneously encounter `FILE_REFERENCE_EXPIRED`, only ONE worker
/// executes the refresh RPC while concurrent workers await the lock and immediately observe the
/// updated generation without issuing redundant `messages.getMessages` calls.
pub struct FileReferenceRefresher<L: Clone> {
    expected: MediaIdentity,
    current: RwLock<(u64, L)>,
    refresh_lock: Mutex<()>,
}

impl<L: Clone> FileReferenceRefresher<L> {
    pub fn new(initial_location: L, expected: MediaIdentity) -> Self {
        Self {
            expected,
            current: RwLock::new((0, initial_location)),
            refresh_lock: Mutex::new(()),
        }
    }

    pub async fn snapshot(&self) -> (u64, L) {
        self.current.read().await.clone()
    }

    pub fn expected_identity(&self) -> &MediaIdentity {
        &self.expected
    }

    /// Refreshes the stored location ONLY if no other worker has already advanced past `stale_gen`.
    /// Verifies `MediaIdentity` before publishing the new location so a replaced/edited message is
    /// rejected immediately instead of mixing bytes from a different file.
    pub async fn refresh_if_stale<F, Fut>(
        &self,
        stale_gen: u64,
        fetcher: F,
    ) -> Result<(u64, L), String>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<(L, MediaIdentity), String>>,
    {
        let _guard = self.refresh_lock.lock().await;
        {
            let cur = self.current.read().await;
            if cur.0 > stale_gen {
                return Ok(cur.clone());
            }
        }
        let (fresh_loc, actual_identity) = fetcher().await?;
        verify_media_identity(&self.expected, &actual_identity)?;
        let mut cur = self.current.write().await;
        let next_gen = cur.0.saturating_add(1);
        *cur = (next_gen, fresh_loc.clone());
        Ok((next_gen, fresh_loc))
    }
}

type UploadProgressCallback = Arc<dyn Fn(u64, u64, usize, usize, &str) + Send + Sync>;

struct ProgressAsyncReader {
    inner: tokio::fs::File,
    file_read: Arc<AtomicU64>,
    base_done: u64,
    grand_total: u64,
    file_index: usize,
    total_files: usize,
    file_name: String,
    callback: UploadProgressCallback,
}

impl AsyncRead for ProgressAsyncReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let res = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = &res {
            let delta = (buf.filled().len() - before) as u64;
            if delta > 0 {
                let done_in_file = self.file_read.fetch_add(delta, Ordering::Relaxed) + delta;
                let total_done = self
                    .base_done
                    .saturating_add(done_in_file)
                    .min(self.grand_total);
                (self.callback)(
                    total_done,
                    self.grand_total,
                    self.file_index,
                    self.total_files,
                    &self.file_name,
                );
            }
        }
        res
    }
}

fn summarize_chat(chat: &Chat, archived: bool) -> ChatSummary {
    let (kind, title, has_photo) = match chat {
        Chat::User(u) => {
            if u.is_self() {
                ("saved", "Saved Messages".to_string(), u.photo().is_some())
            } else if u.is_bot() {
                ("bot", chat.name().to_string(), u.photo().is_some())
            } else {
                ("user", chat.name().to_string(), u.photo().is_some())
            }
        }
        Chat::Group(g) => ("group", chat.name().to_string(), g.photo().is_some()),
        Chat::Channel(c) => ("channel", chat.name().to_string(), c.photo().is_some()),
    };
    ChatSummary {
        id: chat.id(),
        title,
        kind: kind.to_string(),
        username: chat.username().map(str::to_string),
        archived,
        has_photo,
    }
}

fn dialog_is_archived(raw: &tl::enums::Dialog) -> bool {
    match raw {
        tl::enums::Dialog::Dialog(d) => d.folder_id == Some(1),
        tl::enums::Dialog::Folder(_) => true,
    }
}

async fn fetch_dialogs_rpc(
    client: Client,
    limit: usize,
) -> Result<Vec<(ChatSummary, Chat)>, String> {
    let mut dialogs = client.iter_dialogs();
    let mut out = Vec::new();
    let mut seen_saved = false;
    while let Some(dialog) = dialogs
        .next()
        .await
        .map_err(|e| format!("iter_dialogs failed: {e}"))?
    {
        let archived = dialog_is_archived(&dialog.raw);
        let chat = dialog.chat().clone();
        let summary = summarize_chat(&chat, archived);
        if summary.kind == "saved" {
            seen_saved = true;
        }
        out.push((summary, chat));
        if out.len() >= limit {
            break;
        }
    }
    // Guarantee Saved Messages is reachable even if it hasn't been messaged recently.
    if !seen_saved {
        if let Ok(me) = client.get_me().await {
            let saved_chat = Chat::User(me);
            let summary = ChatSummary {
                id: saved_chat.id(),
                title: "Saved Messages".to_string(),
                kind: "saved".to_string(),
                username: saved_chat.username().map(str::to_string),
                archived: false,
                has_photo: false,
            };
            out.insert(0, (summary, saved_chat));
        }
    }
    Ok(out)
}

fn extract_inline_thumbnail(thumbs: &[PhotoSize]) -> Option<String> {
    for thumb in thumbs {
        if let PhotoSize::Cached(cached) = thumb {
            if !cached.bytes.is_empty() {
                return Some(jpeg_bytes_to_data_url(&cached.bytes));
            }
        }
    }
    for thumb in thumbs {
        if let PhotoSize::Stripped(stripped) = thumb {
            if let Some(jpeg) = expand_stripped_jpeg(&stripped.bytes) {
                return Some(jpeg_bytes_to_data_url(&jpeg));
            }
        }
    }
    None
}

fn extract_media_item(chat_id: i64, msg: &grammers_client::types::Message) -> Option<MediaItem> {
    let caption = msg.text().to_string();
    let grouped_id = msg.grouped_id();
    let date_unix = msg.date().timestamp();

    match msg.media()? {
        Media::Document(doc) => {
            let name = if doc.name().is_empty() {
                format!("telegram_{}_{}.bin", chat_id, msg.id())
            } else {
                doc.name().to_string()
            };
            let mime = doc
                .mime_type()
                .unwrap_or("application/octet-stream")
                .to_string();
            let media_kind = classify_media_kind(false, Some(&mime), Some(&name));
            let thumbs = doc.thumbs();
            let thumbnail_data_url = extract_inline_thumbnail(&thumbs);
            Some(MediaItem {
                chat_id,
                message_id: msg.id(),
                filename: name,
                size: doc.size().max(0) as u64,
                mime_type: mime,
                date_unix,
                dc_id: None,
                media_kind,
                grouped_id,
                caption,
                thumbnail_data_url,
            })
        }
        Media::Photo(photo) => {
            let name = format!("photo_{}_{}.jpg", chat_id, msg.id());
            let thumbs = photo.thumbs();
            let thumbnail_data_url = extract_inline_thumbnail(&thumbs);
            Some(MediaItem {
                chat_id,
                message_id: msg.id(),
                filename: name,
                size: photo.size().max(0) as u64,
                mime_type: "image/jpeg".to_string(),
                date_unix,
                dc_id: None,
                media_kind: "photo".to_string(),
                grouped_id,
                caption,
                thumbnail_data_url,
            })
        }
        _ => None,
    }
}

fn message_to_exported(msg: &grammers_client::types::Message) -> ExportedMessage {
    let (media_kind, filename, mime_type, size) = match msg.media() {
        Some(Media::Document(doc)) => {
            let fname = if doc.name().is_empty() {
                format!("telegram_{}.bin", msg.id())
            } else {
                doc.name().to_string()
            };
            let mime = doc
                .mime_type()
                .unwrap_or("application/octet-stream")
                .to_string();
            let kind = classify_media_kind(false, Some(&mime), Some(&fname));
            (
                kind,
                Some(fname),
                Some(mime),
                Some(doc.size().max(0) as u64),
            )
        }
        Some(Media::Photo(photo)) => (
            "photo".to_string(),
            Some(format!("photo_{}.jpg", msg.id())),
            Some("image/jpeg".to_string()),
            Some(photo.size().max(0) as u64),
        ),
        _ => ("text".to_string(), None, None, None),
    };
    ExportedMessage {
        id: msg.id(),
        date_unix: msg.date().timestamp(),
        sender_id: msg.sender().map(|s| s.id()),
        text: msg.text().to_string(),
        media_kind,
        filename,
        mime_type,
        size,
        grouped_id: msg.grouped_id(),
    }
}

async fn fetch_message_and_album(
    client: &Client,
    chat: &Chat,
    message_id: i32,
) -> Result<(Option<MediaItem>, Vec<MediaItem>), String> {
    let msgs = client
        .get_messages_by_id(chat, &[message_id])
        .await
        .map_err(|e| format_rpc_error("media", &format!("get_messages_by_id failed: {e}")))?;
    let msg = msgs
        .into_iter()
        .flatten()
        .next()
        .ok_or_else(|| format!("Message {message_id} not found"))?;
    let primary = extract_media_item(chat.id(), &msg);
    let mut album_items = Vec::new();
    if let Some(gid) = msg.grouped_id() {
        let start = (message_id - 10).max(1);
        let ids: Vec<i32> = (start..=(message_id + 10)).collect();
        if let Ok(neighbors) = client.get_messages_by_id(chat, &ids).await {
            for candidate in neighbors.into_iter().flatten() {
                if candidate.grouped_id() == Some(gid) {
                    if let Some(item) = extract_media_item(chat.id(), &candidate) {
                        album_items.push(item);
                    }
                }
            }
        }
    }
    Ok((primary, album_items))
}

async fn fetch_media_location(
    client: &Client,
    chat: &Chat,
    message_id: i32,
) -> Result<(tl::enums::InputFileLocation, MediaIdentity, String), String> {
    let msgs = client
        .get_messages_by_id(chat, &[message_id])
        .await
        .map_err(|e| format_rpc_error("media", &format!("get_messages_by_id failed: {e}")))?;
    let msg = msgs
        .into_iter()
        .flatten()
        .next()
        .ok_or_else(|| format!("Message {message_id} not found (deleted or inaccessible)"))?;

    match msg.media() {
        Some(Media::Document(doc)) => {
            let location = doc.to_raw_input_location().ok_or_else(|| {
                "Unable to resolve Telegram document InputFileLocation".to_string()
            })?;
            let filename = if doc.name().is_empty() {
                format!("telegram_{}_{}.bin", chat.id(), message_id)
            } else {
                doc.name().to_string()
            };
            let identity = MediaIdentity {
                media_kind: "document",
                media_id: doc.id(),
                size: doc.size().max(0) as u64,
            };
            Ok((location, identity, filename))
        }
        Some(Media::Photo(photo)) => {
            let location = photo
                .to_raw_input_location()
                .ok_or_else(|| "Unable to resolve Telegram photo InputFileLocation".to_string())?;
            let filename = format!("photo_{}_{}.jpg", chat.id(), message_id);
            let identity = MediaIdentity {
                media_kind: "photo",
                media_id: photo.id(),
                size: photo.size().max(0) as u64,
            };
            Ok((location, identity, filename))
        }
        _ => Err("Message does not contain a downloadable document or photo".into()),
    }
}

/// Real Telegram MTProto `ChunkSource` backed by `grammers-client 0.7`:
/// - Supports both `Media::Document` and `Media::Photo`
/// - Uses `invoke_in_dc(&request, dc_id)` (request-first order, F-NEW-01 fixed)
/// - Persists updated DC authorization keys cleanly into the V12 session vault
/// - Refreshes expired `FILE_REFERENCE_*` via single-flight `FileReferenceRefresher` with
///   immutable `MediaIdentity` (`media_kind`, `media_id`, `size`) verification and one clean retry
///   without consuming chunk `max_retries`.
pub struct GrammersChunkSource {
    client: Client,
    chat: Chat,
    message_id: i32,
    refresher: FileReferenceRefresher<tl::enums::InputFileLocation>,
    session_vault_path: PathBuf,
}

impl GrammersChunkSource {
    async fn invoke_get_file(
        &self,
        loc: tl::enums::InputFileLocation,
        req: &ChunkRequest,
    ) -> Result<tl::enums::upload::File, grammers_client::InvocationError> {
        let rpc = tl::functions::upload::GetFile {
            precise: true,
            cdn_supported: false,
            location: loc,
            offset: req.offset as i64,
            limit: req.limit as i32,
        };
        match req.dc {
            Some(dc) if dc > 0 => self.client.invoke_in_dc(&rpc, dc as i32).await,
            _ => self.client.invoke(&rpc).await,
        }
    }

    fn classify_rpc_error(msg: &str) -> FetchError {
        if let Some(secs) = parse_flood_wait(msg) {
            return FetchError::FloodWait { seconds: secs };
        }
        if let Some(dc) = parse_file_migrate(msg) {
            return FetchError::FileMigrate { dc };
        }
        if is_auth_invalid_error(msg) {
            return FetchError::AuthInvalid;
        }
        if is_permanent_media_error(msg) {
            return FetchError::Fatal(msg.to_string());
        }
        FetchError::Transient(msg.to_string())
    }
}

#[async_trait]
impl ChunkSource for GrammersChunkSource {
    async fn ensure_dc(&self, dc: u32) -> Result<(), FetchError> {
        let dc_i32 = i32::try_from(dc).map_err(|_| FetchError::Fatal("invalid DC id".into()))?;
        let ping = tl::functions::help::GetConfig {};
        self.client.invoke_in_dc(&ping, dc_i32).await.map_err(|e| {
            let msg = e.to_string();
            if is_auth_invalid_error(&msg) {
                FetchError::AuthInvalid
            } else {
                FetchError::Transient(format!("DC{dc} authorization failed: {msg}"))
            }
        })?;
        // Persist newly authorized DC keys into the V12 session vault safely.
        let bytes = self.client.session().save();
        let existing_meta = vault::inspect_session_vault(&self.session_vault_path);
        let _ = vault::save_session_envelope(
            &self.session_vault_path,
            &bytes,
            existing_meta.account_id,
            existing_meta.created_unix,
        );
        Ok(())
    }

    async fn fetch(&self, req: &ChunkRequest) -> Result<Vec<u8>, FetchError> {
        let (gen, loc) = self.refresher.snapshot().await;
        match self.invoke_get_file(loc, req).await {
            Ok(tl::enums::upload::File::File(file)) => Ok(file.bytes),
            Ok(tl::enums::upload::File::CdnRedirect(_)) => Err(FetchError::CdnRedirect),
            Err(err) => {
                let msg = err.to_string();
                if is_file_reference_error(&msg) {
                    let (_, fresh_loc) = self
                        .refresher
                        .refresh_if_stale(gen, || async {
                            let (loc, identity, _filename) =
                                fetch_media_location(&self.client, &self.chat, self.message_id)
                                    .await?;
                            Ok((loc, identity))
                        })
                        .await
                        .map_err(|re| {
                            if let Some(secs) = parse_flood_wait(&re) {
                                FetchError::FloodWait { seconds: secs }
                            } else if is_auth_invalid_error(&re) {
                                FetchError::AuthInvalid
                            } else {
                                FetchError::Fatal(format!("FILE_REFERENCE refresh failed: {re}"))
                            }
                        })?;

                    // Retry once immediately on the refreshed file_reference without burning max_retries.
                    return match self.invoke_get_file(fresh_loc, req).await {
                        Ok(tl::enums::upload::File::File(file)) => Ok(file.bytes),
                        Ok(tl::enums::upload::File::CdnRedirect(_)) => Err(FetchError::CdnRedirect),
                        Err(retry_err) => Err(Self::classify_rpc_error(&retry_err.to_string())),
                    };
                }
                Err(Self::classify_rpc_error(&msg))
            }
        }
    }
}

fn format_rpc_error(scope: &str, raw: &str) -> String {
    if let Some(secs) = parse_flood_wait(raw) {
        return format!("FLOOD_WAIT:{}:{scope}:{raw}", secs.max(1));
    }
    raw.to_string()
}

/// Parses Telegram FloodWait seconds from both classic `FLOOD_WAIT_30` / `SLOWMODE_WAIT_15`
/// strings AND `grammers-client 0.7` formatted RPC errors such as:
/// `RPC error 420: FLOOD_WAIT caused by messages.getDialogs (value: 30)`.
pub fn parse_flood_wait(msg: &str) -> Option<u64> {
    for prefix in ["FLOOD_WAIT_", "SLOWMODE_WAIT_"] {
        if let Some(idx) = msg.find(prefix) {
            let digits: String = msg[idx + prefix.len()..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(v) = digits.parse::<u64>() {
                return Some(v);
            }
        }
    }
    if msg.contains("FLOOD_WAIT") || msg.contains("SLOWMODE_WAIT") {
        if let Some(v) = parse_parenthesized_value(msg) {
            return Some(v);
        }
    }
    None
}

/// Parses Telegram DC migration target from both `FILE_MIGRATE_4` and grammers
/// `FILE_MIGRATE caused by ... (value: 4)`.
pub fn parse_file_migrate(msg: &str) -> Option<u32> {
    if let Some(idx) = msg.find("FILE_MIGRATE_") {
        let digits: String = msg[idx + "FILE_MIGRATE_".len()..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(v) = digits.parse::<u32>() {
            return Some(v);
        }
    }
    if msg.contains("FILE_MIGRATE") {
        if let Some(v) = parse_parenthesized_value(msg) {
            return u32::try_from(v).ok();
        }
    }
    None
}

fn parse_parenthesized_value(msg: &str) -> Option<u64> {
    let idx = msg.find("(value:")?;
    let after = msg[idx + "(value:".len()..].trim_start();
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn sample_dialogs() -> Vec<(ChatSummary, String)> {
        vec![
            (
                ChatSummary {
                    id: 1001,
                    title: "Tech Releases".into(),
                    kind: "channel".into(),
                    username: Some("tech_releases".into()),
                    archived: false,
                    has_photo: true,
                },
                "peer-1001".into(),
            ),
            (
                ChatSummary {
                    id: 1002,
                    title: "Archived Updates".into(),
                    kind: "channel".into(),
                    username: None,
                    archived: true,
                    has_photo: false,
                },
                "peer-1002".into(),
            ),
        ]
    }

    #[test]
    fn parses_both_legacy_and_grammers_flood_wait_and_migrate_formats() {
        assert_eq!(parse_flood_wait("FLOOD_WAIT_30"), Some(30));
        assert_eq!(parse_flood_wait("SLOWMODE_WAIT_12"), Some(12));
        assert_eq!(
            parse_flood_wait("RPC error 420: FLOOD_WAIT caused by messages.getDialogs (value: 30)"),
            Some(30)
        );
        assert_eq!(
            parse_flood_wait(
                "iter_dialogs failed: RPC error 420: FLOOD_WAIT caused by messages.getDialogs (value: 45)"
            ),
            Some(45)
        );
        assert_eq!(parse_flood_wait("connection reset by peer"), None);

        assert_eq!(parse_file_migrate("FILE_MIGRATE_4"), Some(4));
        assert_eq!(
            parse_file_migrate("RPC error 303: FILE_MIGRATE caused by upload.getFile (value: 2)"),
            Some(2)
        );
        assert_eq!(parse_file_migrate("AUTH_KEY_UNREGISTERED"), None);
    }

    #[tokio::test]
    async fn dialog_cache_populates_once_serves_cached_and_resolves_peers_without_rpc() {
        let cache = DialogCache::<String>::new();
        let rpc_calls = Arc::new(AtomicUsize::new(0));

        let c1 = rpc_calls.clone();
        let first = cache
            .get_or_refresh(50, false, move |_| async move {
                c1.fetch_add(1, Ordering::SeqCst);
                Ok(sample_dialogs())
            })
            .await
            .unwrap();
        assert!(!first.from_cache);
        assert_eq!(first.chats.len(), 2);
        assert_eq!(rpc_calls.load(Ordering::SeqCst), 1);

        let c2 = rpc_calls.clone();
        let second = cache
            .get_or_refresh(50, false, move |_| async move {
                c2.fetch_add(1, Ordering::SeqCst);
                Ok(sample_dialogs())
            })
            .await
            .unwrap();
        assert!(second.from_cache);
        assert_eq!(second.chats.len(), 2);
        assert_eq!(rpc_calls.load(Ordering::SeqCst), 1);

        assert_eq!(cache.get_peer(1001).await.as_deref(), Some("peer-1001"));
        assert_eq!(cache.get_peer(1002).await.as_deref(), Some("peer-1002"));
        assert_eq!(cache.get_peer(9999).await, None);

        // Direct resolved peer insertion works without getDialogs
        cache
            .upsert_peer(
                ChatSummary {
                    id: 7777,
                    title: "Direct Channel".into(),
                    kind: "channel".into(),
                    username: Some("direct_ch".into()),
                    archived: false,
                    has_photo: false,
                },
                "peer-7777".into(),
            )
            .await;
        assert_eq!(cache.get_peer(7777).await.as_deref(), Some("peer-7777"));
    }

    #[tokio::test]
    async fn concurrent_dialog_refreshes_are_deduplicated_via_single_flight() {
        let cache = Arc::new(DialogCache::<String>::new());
        let rpc_calls = Arc::new(AtomicUsize::new(0));

        let mut handles = Vec::new();
        for _ in 0..5 {
            let cache_c = cache.clone();
            let calls_c = rpc_calls.clone();
            handles.push(tokio::spawn(async move {
                cache_c
                    .get_or_refresh(50, true, move |_| async move {
                        calls_c.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        Ok(sample_dialogs())
                    })
                    .await
            }));
        }

        for h in handles {
            let resp = h.await.unwrap().unwrap();
            assert_eq!(resp.chats.len(), 2);
        }
        assert_eq!(
            rpc_calls.load(Ordering::SeqCst),
            1,
            "5 concurrent dialog refreshes must deduplicate into 1 RPC"
        );
    }

    #[tokio::test]
    async fn flood_wait_preserves_cached_dialogs_and_blocks_premature_retry() {
        let cache = DialogCache::<String>::new();
        cache
            .get_or_refresh(50, false, |_| async { Ok(sample_dialogs()) })
            .await
            .unwrap();

        {
            let mut g = cache.inner.lock().await;
            g.cached_at = Some(Instant::now() - Duration::from_secs(600));
        }
        let rpc_calls = Arc::new(AtomicUsize::new(0));
        let c1 = rpc_calls.clone();
        let res = cache
            .get_or_refresh(50, true, move |_| async move {
                c1.fetch_add(1, Ordering::SeqCst);
                Err(
                    "iter_dialogs failed: RPC error 420: FLOOD_WAIT caused by messages.getDialogs (value: 30)"
                        .into(),
                )
            })
            .await
            .unwrap();
        assert!(res.from_cache);
        assert_eq!(res.chats.len(), 2);
        assert_eq!(res.flood_wait_remaining_secs, Some(30));
        assert!(res
            .warning
            .as_deref()
            .unwrap_or("")
            .starts_with("FLOOD_WAIT:30:dialogs:"));
        assert_eq!(rpc_calls.load(Ordering::SeqCst), 1);

        let c2 = rpc_calls.clone();
        let res2 = cache
            .get_or_refresh(50, true, move |_| async move {
                c2.fetch_add(1, Ordering::SeqCst);
                Ok(sample_dialogs())
            })
            .await
            .unwrap();
        assert!(res2.from_cache);
        assert!(res2.flood_wait_remaining_secs.unwrap_or(0) >= 25);
        assert_eq!(rpc_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn empty_cache_flood_wait_and_network_errors_surface_explicitly() {
        let cache = DialogCache::<String>::new();
        let err = cache
            .get_or_refresh(50, false, |_| async {
                Err("RPC error 420: FLOOD_WAIT caused by messages.getDialogs (value: 20)".into())
            })
            .await
            .unwrap_err();
        assert!(err.starts_with("FLOOD_WAIT:20:dialogs:"));
        assert!(cache.flood_wait_remaining().await.unwrap_or(0) >= 18);

        let fresh_cache = DialogCache::<String>::new();
        let net_err = fresh_cache
            .get_or_refresh(50, false, |_| async {
                Err("network disconnected: timed out".into())
            })
            .await
            .unwrap_err();
        assert!(net_err.contains("network disconnected"));
        assert!(fresh_cache.flood_wait_remaining().await.is_none());
    }

    #[test]
    fn classifies_file_reference_auth_and_permanent_media_errors() {
        assert!(is_file_reference_error(
            "RPC error 400: FILE_REFERENCE_EXPIRED"
        ));
        assert!(is_file_reference_error("FILE_REFERENCE_INVALID"));
        assert!(is_file_reference_error("FILE_REFERENCE_EMPTY"));
        assert!(is_file_reference_error("FILE_REFERENCE_0_EXPIRED"));
        assert!(!is_file_reference_error("FLOOD_WAIT_30"));

        assert!(is_auth_invalid_error("AUTH_KEY_UNREGISTERED"));
        assert!(is_auth_invalid_error("SESSION_REVOKED"));
        assert!(is_auth_invalid_error("USER_DEACTIVATED"));
        assert!(is_auth_invalid_error("AUTH_KEY_DUPLICATED"));

        assert!(is_permanent_media_error("CHANNEL_PRIVATE"));
        assert!(is_permanent_media_error("MESSAGE_ID_INVALID"));
    }

    #[test]
    fn packed_chat_hex_round_trips_exact_access_hash() {
        let packed = PackedChat {
            ty: grammers_session::PackedType::Broadcast,
            id: 1_987_654_321,
            access_hash: Some(0x1122_3344_5566_7788),
        };
        let encoded = encode_packed_chat_hex(packed);
        assert_eq!(encoded.len(), 34); // 17 bytes * 2 hex chars
        let decoded = decode_packed_chat_hex(&encoded).unwrap();
        assert_eq!(decoded.id, packed.id);
        assert_eq!(decoded.access_hash, packed.access_hash);
        assert_eq!(decoded.ty, packed.ty);
    }

    #[tokio::test]
    async fn file_reference_refresher_deduplicates_12_concurrent_workers_into_one_rpc() {
        let identity = MediaIdentity {
            media_kind: "document",
            media_id: 987_654_321,
            size: 50 * 1024 * 1024 * 1024,
        };
        let refresher = Arc::new(FileReferenceRefresher::new(
            "ref-v0".to_string(),
            identity.clone(),
        ));
        let rpc_calls = Arc::new(AtomicUsize::new(0));
        let (stale_gen, _) = refresher.snapshot().await;

        let mut handles = Vec::new();
        for _ in 0..12 {
            let r = refresher.clone();
            let calls = rpc_calls.clone();
            let id = identity.clone();
            handles.push(tokio::spawn(async move {
                r.refresh_if_stale(stale_gen, move || async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    Ok(("ref-v1".to_string(), id))
                })
                .await
            }));
        }

        for h in handles {
            let (gen, loc) = h.await.unwrap().unwrap();
            assert_eq!(gen, 1);
            assert_eq!(loc, "ref-v1");
        }
        assert_eq!(
            rpc_calls.load(Ordering::SeqCst),
            1,
            "12 concurrent FILE_REFERENCE_EXPIRED workers must coalesce into 1 refresh RPC"
        );
    }

    #[tokio::test]
    async fn file_reference_refresher_rejects_changed_media_identity_without_mutating_location() {
        let expected = MediaIdentity {
            media_kind: "document",
            media_id: 111,
            size: 10_000,
        };
        let refresher = FileReferenceRefresher::new("ref-v0".to_string(), expected);
        let (gen, _) = refresher.snapshot().await;

        let err = refresher
            .refresh_if_stale(gen, || async {
                Ok((
                    "ref-tampered".to_string(),
                    MediaIdentity {
                        media_kind: "document",
                        media_id: 222,
                        size: 10_000,
                    },
                ))
            })
            .await
            .unwrap_err();
        assert!(err.contains("media ID changed"));
        let (after_gen, after_loc) = refresher.snapshot().await;
        assert_eq!(after_gen, 0);
        assert_eq!(after_loc, "ref-v0");

        let size_err = refresher
            .refresh_if_stale(gen, || async {
                Ok((
                    "ref-resized".to_string(),
                    MediaIdentity {
                        media_kind: "document",
                        media_id: 111,
                        size: 20_000,
                    },
                ))
            })
            .await
            .unwrap_err();
        assert!(size_err.contains("file size changed"));
    }
}

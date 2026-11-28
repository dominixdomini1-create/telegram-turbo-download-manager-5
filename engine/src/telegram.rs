//! Real Telegram MTProto integration using `grammers-client 0.7` (MIT / Apache-2.0).
//! Verified against grammers-client 0.7.0 APIs:
//! - `invoke_in_dc(&request, dc_id)` request-first argument order (F-NEW-01 fixed)
//! - `SignInError::InvalidPassword` unit variant with safe state reset (F-NEW-02 fixed)
//! - `client.sign_out().await` + drop(client) instead of panicking `sign_out_disconnect()` (F-NEW-03 fixed)
//! - Automatic `FILE_REFERENCE_EXPIRED` refresh by re-fetching the source message (F-013)
//! - Explicit `cdn_supported: false` (CDN remains scoped as unsupported)
//! - V11: In-memory dialog/peer cache, single-flight refresh deduplication, FloodWait cooldown
//!   preservation, cursor pagination (`offset_id`), and grammers `(value: N)` FloodWait parsing.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use grammers_client::types::{Chat, Media};
use grammers_client::{Client, Config, InitParams, SignInError};
use grammers_session::Session;
use grammers_tl_types as tl;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock};

use crate::source::{ChunkRequest, ChunkSource, FetchError};
use crate::vault;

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
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MediaPage {
    pub items: Vec<MediaItem>,
    pub next_offset_id: Option<i32>,
    pub has_more: bool,
    pub scanned_messages: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum LiveAuthState {
    Disconnected,
    AwaitingCode { phone: String },
    AwaitingPassword { hint: String },
    Ready { account: TelegramAccountInfo },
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

        let fetch_limit = limit.clamp(100, 200);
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
    client: Mutex<Option<Client>>,
    pending: Mutex<PendingLogin>,
    state: Mutex<LiveAuthState>,
    last_warning: Mutex<Option<String>>,
    dialogs: DialogCache<Chat>,
}

impl TelegramSessionManager {
    pub fn new(session_vault_path: PathBuf) -> Self {
        Self {
            session_vault_path,
            client: Mutex::new(None),
            pending: Mutex::new(PendingLogin::None),
            state: Mutex::new(LiveAuthState::Disconnected),
            last_warning: Mutex::new(None),
            dialogs: DialogCache::new(),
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

    async fn load_or_create_session(&self) -> Session {
        if self.session_vault_path.exists() {
            match vault::load_protected_file(&self.session_vault_path) {
                Ok(bytes) => match Session::load(&bytes) {
                    Ok(sess) => return sess,
                    Err(e) => {
                        *self.last_warning.lock().await = Some(format!(
                            "Saved Telegram session could not be parsed ({e}); starting fresh session."
                        ));
                    }
                },
                Err(e) => {
                    *self.last_warning.lock().await = Some(format!(
                        "Saved DPAPI session could not be decrypted ({e}); starting fresh session."
                    ));
                }
            }
        }
        Session::new()
    }

    async fn persist_session(&self, client: &Client) -> Result<(), String> {
        let bytes = client.session().save();
        vault::save_protected_file(&self.session_vault_path, &bytes)
            .map_err(|e| format!("Failed to save DPAPI-protected session: {e}"))
    }

    pub async fn connect_and_restore(
        &self,
        api_id: i32,
        api_hash: String,
    ) -> Result<LiveAuthState, String> {
        let session = self.load_or_create_session().await;
        let client = Client::connect(Config {
            session,
            api_id,
            api_hash,
            params: InitParams {
                device_model: "Windows 11 x64".into(),
                system_version: "Windows 11".into(),
                app_version: "1.1.0".into(),
                ..Default::default()
            },
        })
        .await
        .map_err(|e| format!("MTProto connection failed: {e}"))?;

        let authorized = client
            .is_authorized()
            .await
            .map_err(|e| format!("Authorization check failed: {e}"))?;

        let new_state = if authorized {
            let me = client
                .get_me()
                .await
                .map_err(|e| format!("get_me failed: {e}"))?;
            self.persist_session(&client).await?;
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
        *self.client.lock().await = Some(client);
        *self.state.lock().await = new_state.clone();
        Ok(new_state)
    }

    pub async fn request_login_code(
        &self,
        api_id: i32,
        api_hash: String,
        phone: String,
    ) -> Result<LiveAuthState, String> {
        let _ = self.connect_and_restore(api_id, api_hash).await?;
        let client = self
            .client
            .lock()
            .await
            .clone()
            .ok_or_else(|| "Client not connected".to_string())?;
        let token = client
            .request_login_code(&phone)
            .await
            .map_err(|e| format_rpc_error("auth", &format!("request_login_code failed: {e}")))?;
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
                self.persist_session(&client).await?;
                self.dialogs.clear().await;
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
            Err(e) => Err(format_rpc_error("auth", &format!("Sign-in failed: {e}"))),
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
                self.persist_session(&client).await?;
                self.dialogs.clear().await;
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
                    &format!("2FA verification failed ({e}); please restart login."),
                ))
            }
        }
    }

    /// Safe logout compatible with `grammers-client 0.7.0`: calls `sign_out()` and drops `Client`
    /// instead of panicking `sign_out_disconnect()` (F-NEW-03 fixed).
    pub async fn logout(&self) -> Result<(), String> {
        let mut errors = Vec::new();
        if let Some(client) = self.client.lock().await.take() {
            if let Err(e) = client.sign_out().await {
                errors.push(format!("Remote Telegram sign_out failed: {e}"));
            }
            drop(client);
        }
        self.dialogs.clear().await;
        *self.pending.lock().await = PendingLogin::None;
        *self.state.lock().await = LiveAuthState::Disconnected;
        if self.session_vault_path.exists() {
            if let Err(e) = std::fs::remove_file(&self.session_vault_path) {
                errors.push(format!("Failed to delete local DPAPI session vault: {e}"));
            } else if self.session_vault_path.exists() {
                errors.push("Local DPAPI session vault still exists after deletion attempt".into());
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    /// Resolves a `Chat` peer from the in-memory dialog cache first to avoid calling
    /// `messages.getDialogs` on every channel click or download enqueue (V11 FloodWait fix).
    async fn resolve_chat(&self, client: &Client, chat_id: i64) -> Result<Chat, String> {
        if let Some(cached) = self.dialogs.get_peer(chat_id).await {
            return Ok(cached);
        }
        // Only populate dialog cache if missing (e.g., task restore right after app launch).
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

    /// Lists dialogs using the in-memory cache with single-flight deduplication and FloodWait
    /// preservation. Pass `force_refresh = true` only for explicit user-initiated refresh.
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
        let bounded_limit = limit.clamp(1, 200);
        self.dialogs
            .get_or_refresh(bounded_limit, force_refresh, |fetch_limit| {
                fetch_dialogs_rpc(client, fetch_limit)
            })
            .await
    }

    /// Loads downloadable document/video/audio/file messages from a specific chat using
    /// the cached peer (ZERO `messages.getDialogs` RPCs on chat selection) and real
    /// `offset_id` pagination.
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
                    if let Some(Media::Document(doc)) = msg.media() {
                        let name = if doc.name().is_empty() {
                            format!("telegram_{}_{}.bin", chat_id, msg.id())
                        } else {
                            doc.name().to_string()
                        };
                        items.push(MediaItem {
                            chat_id,
                            message_id: msg.id(),
                            filename: name,
                            size: doc.size().max(0) as u64,
                            mime_type: doc
                                .mime_type()
                                .unwrap_or("application/octet-stream")
                                .to_string(),
                            date_unix: msg.date().timestamp(),
                            dc_id: None,
                        });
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

    pub async fn build_chunk_source(
        &self,
        chat_id: i64,
        message_id: i32,
    ) -> Result<(Arc<dyn ChunkSource>, String, u64), String> {
        let client = self
            .client
            .lock()
            .await
            .clone()
            .ok_or_else(|| "Not connected to Telegram".to_string())?;
        let chat = self.resolve_chat(&client, chat_id).await?;
        let (location, filename, size) = fetch_doc_location(&client, &chat, message_id).await?;
        let src = Arc::new(GrammersChunkSource {
            client,
            chat,
            message_id,
            location: RwLock::new(location),
        });
        Ok((src, filename, size))
    }

    pub fn session_path(&self) -> &Path {
        &self.session_vault_path
    }
}

async fn fetch_dialogs_rpc(
    client: Client,
    limit: usize,
) -> Result<Vec<(ChatSummary, Chat)>, String> {
    let mut dialogs = client.iter_dialogs();
    let mut out = Vec::new();
    while let Some(dialog) = dialogs
        .next()
        .await
        .map_err(|e| format!("iter_dialogs failed: {e}"))?
    {
        let chat = dialog.chat().clone();
        let kind = match &chat {
            Chat::User(_) => "user",
            Chat::Group(_) => "group",
            Chat::Channel(_) => "channel",
        };
        let summary = ChatSummary {
            id: chat.id(),
            title: chat.name().to_string(),
            kind: kind.to_string(),
            username: chat.username().map(str::to_string),
        };
        out.push((summary, chat));
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

async fn fetch_doc_location(
    client: &Client,
    chat: &Chat,
    message_id: i32,
) -> Result<(tl::enums::InputFileLocation, String, u64), String> {
    let msgs = client
        .get_messages_by_id(chat, &[message_id])
        .await
        .map_err(|e| format_rpc_error("media", &format!("get_messages_by_id failed: {e}")))?;
    let msg = msgs
        .into_iter()
        .flatten()
        .next()
        .ok_or_else(|| format!("Message {message_id} not found"))?;
    let Some(Media::Document(doc)) = msg.media() else {
        return Err("Message does not contain a downloadable document".into());
    };
    let location = doc
        .to_raw_input_location()
        .ok_or_else(|| "Unable to resolve Telegram InputFileLocation".to_string())?;
    let filename = if doc.name().is_empty() {
        format!("telegram_{}_{}.bin", chat.id(), message_id)
    } else {
        doc.name().to_string()
    };
    let size = doc.size().max(0) as u64;
    Ok((location, filename, size))
}

/// Real Telegram MTProto `ChunkSource` backed by `grammers-client 0.7`:
/// - Uses `invoke_in_dc(&request, dc_id)` (request-first order, F-NEW-01 fixed)
/// - Refreshes expired `FILE_REFERENCE_EXPIRED` automatically (F-013)
pub struct GrammersChunkSource {
    client: Client,
    chat: Chat,
    message_id: i32,
    location: RwLock<tl::enums::InputFileLocation>,
}

#[async_trait]
impl ChunkSource for GrammersChunkSource {
    async fn ensure_dc(&self, dc: u32) -> Result<(), FetchError> {
        let dc_i32 = i32::try_from(dc).map_err(|_| FetchError::Fatal("invalid DC id".into()))?;
        let ping = tl::functions::help::GetConfig {};
        self.client
            .invoke_in_dc(&ping, dc_i32)
            .await
            .map(|_| ())
            .map_err(|e| FetchError::Transient(format!("DC{dc} authorization failed: {e}")))
    }

    async fn fetch(&self, req: &ChunkRequest) -> Result<Vec<u8>, FetchError> {
        let loc = self.location.read().await.clone();
        let rpc = tl::functions::upload::GetFile {
            precise: true,
            cdn_supported: false,
            location: loc,
            offset: req.offset as i64,
            limit: req.limit as i32,
        };
        let res = match req.dc {
            Some(dc) if dc > 0 => self.client.invoke_in_dc(&rpc, dc as i32).await,
            _ => self.client.invoke(&rpc).await,
        };
        match res {
            Ok(tl::enums::upload::File::File(file)) => Ok(file.bytes),
            Ok(tl::enums::upload::File::CdnRedirect(_)) => Err(FetchError::CdnRedirect),
            Err(err) => {
                let msg = err.to_string();
                if let Some(secs) = parse_flood_wait(&msg) {
                    return Err(FetchError::FloodWait { seconds: secs });
                }
                if let Some(dc) = parse_file_migrate(&msg) {
                    return Err(FetchError::FileMigrate { dc });
                }
                if msg.contains("AUTH_KEY_UNREGISTERED") || msg.contains("SESSION_REVOKED") {
                    return Err(FetchError::AuthInvalid);
                }
                if msg.contains("FILE_REFERENCE_EXPIRED") {
                    match fetch_doc_location(&self.client, &self.chat, self.message_id).await {
                        Ok((fresh_loc, _, _)) => {
                            *self.location.write().await = fresh_loc;
                            return Err(FetchError::Transient(
                                "FILE_REFERENCE_EXPIRED refreshed; retrying chunk".into(),
                            ));
                        }
                        Err(re) => {
                            return Err(FetchError::Fatal(format!(
                                "FILE_REFERENCE_EXPIRED refresh failed: {re}"
                            )));
                        }
                    }
                }
                Err(FetchError::Transient(msg))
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn sample_dialogs() -> Vec<(ChatSummary, String)> {
        vec![
            (
                ChatSummary {
                    id: 1001,
                    title: "Tech Releases".into(),
                    kind: "channel".into(),
                    username: Some("tech_releases".into()),
                },
                "peer-1001".into(),
            ),
            (
                ChatSummary {
                    id: 1002,
                    title: "Empty Announcements".into(),
                    kind: "channel".into(),
                    username: None,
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

        // 1. Initial load fetches once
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

        // 2. Subsequent dialog reads come from cache with ZERO additional RPC calls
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

        // 3. Channel selection resolves peer directly from cache (zero getDialogs calls)
        assert_eq!(cache.get_peer(1001).await.as_deref(), Some("peer-1001"));
        assert_eq!(cache.get_peer(1002).await.as_deref(), Some("peer-1002"));
        assert_eq!(cache.get_peer(9999).await, None);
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
        // Seed cache first
        cache
            .get_or_refresh(50, false, |_| async { Ok(sample_dialogs()) })
            .await
            .unwrap();

        // Force expire cached_at so force_refresh executes the RPC and hits FloodWait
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
        assert_eq!(
            res.chats.len(),
            2,
            "Cached chats must be preserved on FloodWait"
        );
        assert_eq!(res.flood_wait_remaining_secs, Some(30));
        assert!(res
            .warning
            .as_deref()
            .unwrap_or("")
            .starts_with("FLOOD_WAIT:30:dialogs:"));
        assert_eq!(rpc_calls.load(Ordering::SeqCst), 1);

        // Immediate retry while FloodWait is active MUST NOT hit Telegram again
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
        assert_eq!(
            rpc_calls.load(Ordering::SeqCst),
            1,
            "Refresh during active FloodWait must not call RPC"
        );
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
}

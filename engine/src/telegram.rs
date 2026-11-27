//! Real Telegram MTProto integration using `grammers-client 0.7` (MIT / Apache-2.0).
//! Verified against grammers-client 0.7.0 APIs:
//! - `invoke_in_dc(&request, dc_id)` request-first argument order (F-NEW-01 fixed)
//! - `SignInError::InvalidPassword` unit variant with safe state reset (F-NEW-02 fixed)
//! - `client.sign_out().await` + drop(client) instead of panicking `sign_out_disconnect()` (F-NEW-03 fixed)
//! - Automatic `FILE_REFERENCE_EXPIRED` refresh by re-fetching the source message (F-013)
//! - Explicit `cdn_supported: false` (CDN remains scoped as unsupported)

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use grammers_client::types::{Chat, Media};
use grammers_client::{Client, Config, InitParams, SignInError};
use grammers_session::Session;
use grammers_tl_types as tl;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock};

use crate::source::{ChunkRequest, ChunkSource, FetchError};
use crate::vault;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelegramAccountInfo {
    pub id: i64,
    pub first_name: String,
    pub username: Option<String>,
    pub phone: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatSummary {
    pub id: i64,
    pub title: String,
    pub kind: String,
    pub username: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaItem {
    pub chat_id: i64,
    pub message_id: i32,
    pub filename: String,
    pub size: u64,
    pub mime_type: String,
    pub date_unix: i64,
    pub dc_id: Option<u32>,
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

pub struct TelegramSessionManager {
    session_vault_path: PathBuf,
    client: Mutex<Option<Client>>,
    pending: Mutex<PendingLogin>,
    state: Mutex<LiveAuthState>,
    last_warning: Mutex<Option<String>>,
}

impl TelegramSessionManager {
    pub fn new(session_vault_path: PathBuf) -> Self {
        Self {
            session_vault_path,
            client: Mutex::new(None),
            pending: Mutex::new(PendingLogin::None),
            state: Mutex::new(LiveAuthState::Disconnected),
            last_warning: Mutex::new(None),
        }
    }

    pub async fn status(&self) -> LiveAuthState {
        self.state.lock().await.clone()
    }

    pub async fn take_warning(&self) -> Option<String> {
        self.last_warning.lock().await.take()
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
                app_version: "1.0.0".into(),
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
            .map_err(|e| format!("request_login_code failed: {e}"))?;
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
            Err(e) => Err(format!("Sign-in failed: {e}")),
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
                Err(format!(
                    "2FA verification failed ({e}); please restart login."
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

    async fn resolve_chat(&self, client: &Client, chat_id: i64) -> Result<Chat, String> {
        let mut dialogs = client.iter_dialogs();
        while let Some(d) = dialogs.next().await.map_err(|e| e.to_string())? {
            if d.chat().id() == chat_id {
                return Ok(d.chat().clone());
            }
        }
        Err(format!("Chat {chat_id} not found"))
    }

    pub async fn list_chats(&self, limit: usize) -> Result<Vec<ChatSummary>, String> {
        let client = self
            .client
            .lock()
            .await
            .clone()
            .ok_or_else(|| "Not connected to Telegram".to_string())?;
        let mut dialogs = client.iter_dialogs();
        let mut out = Vec::new();
        while let Some(dialog) = dialogs
            .next()
            .await
            .map_err(|e| format!("iter_dialogs failed: {e}"))?
        {
            let chat = dialog.chat();
            let kind = match chat {
                Chat::User(_) => "user",
                Chat::Group(_) => "group",
                Chat::Channel(_) => "channel",
            };
            out.push(ChatSummary {
                id: chat.id(),
                title: chat.name().to_string(),
                kind: kind.to_string(),
                username: chat.username().map(str::to_string),
            });
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }

    pub async fn list_media(&self, chat_id: i64, limit: usize) -> Result<Vec<MediaItem>, String> {
        let client = self
            .client
            .lock()
            .await
            .clone()
            .ok_or_else(|| "Not connected to Telegram".to_string())?;
        let chat = self.resolve_chat(&client, chat_id).await?;
        let mut messages = client.iter_messages(&chat);
        let mut items = Vec::new();
        while let Some(msg) = messages.next().await.map_err(|e| e.to_string())? {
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
                if items.len() >= limit {
                    break;
                }
            }
        }
        Ok(items)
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

async fn fetch_doc_location(
    client: &Client,
    chat: &Chat,
    message_id: i32,
) -> Result<(tl::enums::InputFileLocation, String, u64), String> {
    let msgs = client
        .get_messages_by_id(chat, &[message_id])
        .await
        .map_err(|e| format!("get_messages_by_id failed: {e}"))?;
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

fn parse_flood_wait(msg: &str) -> Option<u64> {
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
    None
}

fn parse_file_migrate(msg: &str) -> Option<u32> {
    if let Some(idx) = msg.find("FILE_MIGRATE_") {
        let digits: String = msg[idx + "FILE_MIGRATE_".len()..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        return digits.parse::<u32>().ok();
    }
    None
}

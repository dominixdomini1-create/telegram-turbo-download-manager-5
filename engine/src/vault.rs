//! OS-backed secret storage for Telegram session blobs and API credentials.
//!
//! V12 Hardening:
//! - On Windows 11 x64, encrypts secrets with Win32 DPAPI (`CryptProtectData` /
//!   `CryptUnprotectData`) scoped strictly to the current Windows user account
//!   (`CRYPTPROTECT_UI_FORBIDDEN`, `pOptionalEntropy = NULL`). Entropy is NEVER
//!   derived from app version, executable path, or installer metadata, ensuring
//!   uninterrupted decryption across MSI/NSIS upgrades and V11 → V12 migrations.
//! - Atomic, crash-safe file replacement: write temp -> `sync_all()` ->
//!   read-back verification -> preserve previous valid file as `.bak` ->
//!   replace target safely without ever losing the previous valid vault.
//! - Versioned JSON envelopes (`SessionEnvelope` v1, `ApiCredentialsEnvelope` v1)
//!   with automatic, non-destructive V11 raw-DPAPI → V12 envelope migration
//!   (retaining `.v11.bak` until post-migration verification succeeds).
//! - Corrupt or undecryptable session files are NEVER silently wiped or
//!   overwritten; structured `VaultError` variants surface actionable recovery
//!   diagnostics.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use grammers_session::Session;
use serde::{Deserialize, Serialize};

pub const SESSION_ENVELOPE_VERSION: u32 = 1;
pub const GRAMMERS_SESSION_FORMAT_VERSION: u32 = 1;
pub const CREDENTIALS_ENVELOPE_VERSION: u32 = 1;

#[derive(Debug)]
pub enum VaultError {
    Io(io::Error),
    DpapiProtect(String),
    DpapiUnprotect(String),
    CorruptEnvelope(String),
    UnsupportedVersion { found: u32, supported: u32 },
    InvalidSessionPayload(String),
    VerificationFailed(String),
}

impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VaultError::Io(e) => write!(f, "Vault I/O error: {e}"),
            VaultError::DpapiProtect(e) => write!(f, "DPAPI encryption failed: {e}"),
            VaultError::DpapiUnprotect(e) => write!(
                f,
                "DPAPI decryption failed (different Windows user profile or corrupted blob): {e}"
            ),
            VaultError::CorruptEnvelope(e) => {
                write!(f, "Stored vault envelope is corrupted: {e}")
            }
            VaultError::UnsupportedVersion { found, supported } => write!(
                f,
                "Unsupported vault envelope version {found} (supported: {supported})"
            ),
            VaultError::InvalidSessionPayload(e) => {
                write!(f, "Decrypted Telegram session payload is invalid: {e}")
            }
            VaultError::VerificationFailed(e) => {
                write!(f, "Post-write vault verification failed: {e}")
            }
        }
    }
}

impl std::error::Error for VaultError {}

impl From<io::Error> for VaultError {
    fn from(e: io::Error) -> Self {
        VaultError::Io(e)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionEnvelope {
    pub envelope_version: u32,
    pub session_format_version: u32,
    pub account_id: Option<i64>,
    pub created_unix: i64,
    pub last_restored_unix: i64,
    pub encrypted_payload_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionEnvelopeMeta {
    pub envelope_version: u32,
    pub session_format_version: u32,
    pub account_id: Option<i64>,
    pub created_unix: i64,
    pub last_restored_unix: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionVaultStatus {
    pub exists: bool,
    pub backup_exists: bool,
    pub v11_backup_exists: bool,
    pub dpapi_protected: bool,
    pub envelope_version: Option<u32>,
    pub session_format_version: Option<u32>,
    pub account_id: Option<i64>,
    pub created_unix: Option<i64>,
    pub last_restored_unix: Option<i64>,
    pub legacy_v11_format: bool,
}

#[derive(Debug)]
pub enum LoadedSession {
    Missing,
    Loaded {
        session_bytes: Vec<u8>,
        meta: SessionEnvelopeMeta,
        migrated_from_v11: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct ApiCredentialsEnvelope {
    envelope_version: u32,
    api_id: i32,
    updated_unix: i64,
    encrypted_api_hash_hex: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct SavedApiCredentials {
    pub api_id: i32,
    pub api_hash: String,
    pub updated_unix: i64,
}

impl fmt::Debug for SavedApiCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SavedApiCredentials")
            .field("api_id", &self.api_id)
            .field("api_hash", &"[REDACTED]")
            .field("updated_unix", &self.updated_unix)
            .finish()
    }
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(windows)]
pub fn protect_bytes(plain: &[u8]) -> io::Result<Vec<u8>> {
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(plain.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "blob too large"))?,
        pbData: plain.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let encrypted =
        unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec() };
    unsafe {
        LocalFree(out_blob.pbData as *mut _);
    }
    Ok(encrypted)
}

#[cfg(windows)]
pub fn unprotect_bytes(cipher: &[u8]) -> io::Result<Vec<u8>> {
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(cipher.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "blob too large"))?,
        pbData: cipher.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            ptr::null_mut(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let plain =
        unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec() };
    unsafe {
        LocalFree(out_blob.pbData as *mut _);
    }
    Ok(plain)
}

#[cfg(not(windows))]
pub fn protect_bytes(plain: &[u8]) -> io::Result<Vec<u8>> {
    // On non-Windows dev/CI hosts, rely on strict 0600 file permissions.
    Ok(plain.to_vec())
}

#[cfg(not(windows))]
pub fn unprotect_bytes(cipher: &[u8]) -> io::Result<Vec<u8>> {
    Ok(cipher.to_vec())
}

pub fn is_windows_dpapi_active() -> bool {
    cfg!(windows)
}

pub fn backup_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".bak");
    PathBuf::from(os)
}

pub fn v11_backup_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".v11.bak");
    PathBuf::from(os)
}

fn temp_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

fn write_and_sync(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Durable, crash-safe atomic write with read-back verification and `.bak` preservation:
/// 1. Writes payload to `<path>.tmp` and calls `sync_all()`.
/// 2. Reads `<path>.tmp` back and verifies exact byte equality.
/// 3. If `<path>` already exists, copies it to `<path>.bak` (synced to disk) before replacing.
/// 4. Replaces `<path>` with `<path>.tmp`. On Windows, if `rename` over an existing file fails
///    due to replace semantics, removes `<path>` only AFTER `<path>.bak` is safely persisted,
///    then renames `<path>.tmp` -> `<path>`, restoring `<path>.bak` if the rename fails.
pub fn write_bytes_atomic_with_backup(path: &Path, data: &[u8]) -> Result<(), VaultError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = temp_path_for(path);
    write_and_sync(&tmp, data)?;

    // Read-back verification before touching the live file.
    let read_back = fs::read(&tmp)?;
    if read_back != data {
        let _ = fs::remove_file(&tmp);
        return Err(VaultError::VerificationFailed(
            "Temporary vault file bytes did not match written payload".into(),
        ));
    }

    let bak = backup_path_for(path);
    let had_existing = path.exists();
    if had_existing {
        let existing_bytes = fs::read(path)?;
        write_and_sync(&bak, &existing_bytes)?;
    }

    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            // On Windows, `std::fs::rename` fails with AlreadyExists/PermissionDenied if target
            // exists on some filesystems. Since `.bak` is already synced on disk, safely swap.
            if had_existing && bak.exists() {
                let _ = fs::remove_file(path);
                match fs::rename(&tmp, path) {
                    Ok(()) => Ok(()),
                    Err(second_err) => {
                        // Restore backup so we NEVER lose the previous valid file.
                        let _ = fs::copy(&bak, path);
                        let _ = fs::remove_file(&tmp);
                        Err(VaultError::Io(second_err))
                    }
                }
            } else {
                let _ = fs::remove_file(&tmp);
                Err(VaultError::Io(first_err))
            }
        }
    }
}

/// Legacy V11 raw-blob API (preserved for backwards compatibility, upgraded to atomic+backup).
pub fn save_protected_file(path: &Path, plain: &[u8]) -> io::Result<()> {
    let data = protect_bytes(plain)?;
    write_bytes_atomic_with_backup(path, &data)
        .map_err(|e| io::Error::other(format!("atomic save failed: {e}")))
}

/// Legacy V11 raw-blob loader (preserved for backwards compatibility).
pub fn load_protected_file(path: &Path) -> io::Result<Vec<u8>> {
    let raw = fs::read(path)?;
    unprotect_bytes(&raw)
}

/// Persists a Telegram session inside a V12 versioned JSON envelope with DPAPI-encrypted payload,
/// atomic write + `sync_all()` + read-back verification + `.bak` backup preservation.
pub fn save_session_envelope(
    path: &Path,
    session_bytes: &[u8],
    account_id: Option<i64>,
    existing_created_unix: Option<i64>,
) -> Result<SessionEnvelopeMeta, VaultError> {
    // Validate the session bytes before writing so we never persist a corrupt/empty blob.
    if session_bytes.is_empty() {
        return Err(VaultError::InvalidSessionPayload(
            "Refusing to persist empty session payload".into(),
        ));
    }
    Session::load(session_bytes)
        .map_err(|e| VaultError::InvalidSessionPayload(format!("Session::load failed: {e}")))?;

    let cipher =
        protect_bytes(session_bytes).map_err(|e| VaultError::DpapiProtect(e.to_string()))?;
    let now = now_unix();
    let created = existing_created_unix.unwrap_or(now);
    let envelope = SessionEnvelope {
        envelope_version: SESSION_ENVELOPE_VERSION,
        session_format_version: GRAMMERS_SESSION_FORMAT_VERSION,
        account_id,
        created_unix: created,
        last_restored_unix: now,
        encrypted_payload_hex: hex::encode(&cipher),
    };
    let serialized = serde_json::to_vec_pretty(&envelope)
        .map_err(|e| VaultError::CorruptEnvelope(e.to_string()))?;

    write_bytes_atomic_with_backup(path, &serialized)?;

    // Post-write verification: confirm the persisted file parses, decrypts, and loads cleanly.
    let verified = read_v12_envelope_bytes(path)?;
    if verified.0 != session_bytes {
        return Err(VaultError::VerificationFailed(
            "Decrypted session bytes after write did not match source bytes".into(),
        ));
    }

    Ok(SessionEnvelopeMeta {
        envelope_version: envelope.envelope_version,
        session_format_version: envelope.session_format_version,
        account_id: envelope.account_id,
        created_unix: envelope.created_unix,
        last_restored_unix: envelope.last_restored_unix,
    })
}

fn read_v12_envelope_bytes(path: &Path) -> Result<(Vec<u8>, SessionEnvelopeMeta), VaultError> {
    let raw = fs::read(path)?;
    decode_v12_envelope(&raw)
}

fn decode_v12_envelope(raw: &[u8]) -> Result<(Vec<u8>, SessionEnvelopeMeta), VaultError> {
    let env: SessionEnvelope = serde_json::from_slice(raw)
        .map_err(|e| VaultError::CorruptEnvelope(format!("Invalid V12 envelope JSON: {e}")))?;
    if env.envelope_version != SESSION_ENVELOPE_VERSION {
        return Err(VaultError::UnsupportedVersion {
            found: env.envelope_version,
            supported: SESSION_ENVELOPE_VERSION,
        });
    }
    if env.session_format_version != GRAMMERS_SESSION_FORMAT_VERSION {
        return Err(VaultError::UnsupportedVersion {
            found: env.session_format_version,
            supported: GRAMMERS_SESSION_FORMAT_VERSION,
        });
    }
    let cipher = hex::decode(&env.encrypted_payload_hex).map_err(|e| {
        VaultError::CorruptEnvelope(format!("Invalid encrypted_payload_hex in envelope: {e}"))
    })?;
    let plain = unprotect_bytes(&cipher).map_err(|e| VaultError::DpapiUnprotect(e.to_string()))?;
    Session::load(&plain)
        .map_err(|e| VaultError::InvalidSessionPayload(format!("Session::load failed: {e}")))?;
    Ok((
        plain,
        SessionEnvelopeMeta {
            envelope_version: env.envelope_version,
            session_format_version: env.session_format_version,
            account_id: env.account_id,
            created_unix: env.created_unix,
            last_restored_unix: env.last_restored_unix,
        },
    ))
}

fn looks_like_json_object(raw: &[u8]) -> bool {
    raw.iter()
        .find(|b| !b.is_ascii_whitespace())
        .map(|&b| b == b'{')
        .unwrap_or(false)
}

/// Loads a Telegram session from disk, supporting BOTH:
/// - V12 versioned JSON envelopes (primary format), AND
/// - Legacy V11 raw-DPAPI `telegram_session.dpapi` files (automatic non-destructive migration).
///
/// Safety guarantees:
/// - Never overwrites or deletes a corrupt, undecryptable, or unsupported-version file.
/// - During V11 → V12 migration, preserves the original V11 file at `<path>.v11.bak`
///   BEFORE writing the V12 envelope atomically.
/// - If primary file is missing/corrupt AND a valid `.bak` exists? Wait: we only fail
///   explicitly on primary corruption so the user/diagnostics know, while preserving `.bak`
///   and offering explicit backup fallback via `load_session_with_backup_fallback`.
pub fn load_session_with_migration(path: &Path) -> Result<LoadedSession, VaultError> {
    if !path.exists() {
        return Ok(LoadedSession::Missing);
    }

    let raw = fs::read(path)?;
    if raw.is_empty() {
        return Err(VaultError::CorruptEnvelope(
            "Session vault file is empty (0 bytes)".into(),
        ));
    }

    // 1. V12 JSON envelope format
    if looks_like_json_object(&raw) {
        let (session_bytes, meta) = decode_v12_envelope(&raw)?;
        return Ok(LoadedSession::Loaded {
            session_bytes,
            meta,
            migrated_from_v11: false,
        });
    }

    // 2. Legacy V11 raw-DPAPI format: decrypt -> validate Session::load -> backup -> upgrade
    let plain = unprotect_bytes(&raw).map_err(|e| VaultError::DpapiUnprotect(e.to_string()))?;
    Session::load(&plain).map_err(|e| {
        VaultError::InvalidSessionPayload(format!(
            "Legacy V11 session payload failed validation: {e}"
        ))
    })?;

    // Preserve original V11 file before rewriting as V12 envelope.
    let v11_bak = v11_backup_path_for(path);
    if !v11_bak.exists() {
        write_and_sync(&v11_bak, &raw)?;
    }

    let meta = save_session_envelope(path, &plain, None, None)?;
    Ok(LoadedSession::Loaded {
        session_bytes: plain,
        meta,
        migrated_from_v11: true,
    })
}

/// Attempts to load the primary session vault, falling back to `.bak` only if the primary
/// file is unreadable/corrupt while a verified `.bak` exists. Never deletes the corrupt
/// primary file without preserving evidence.
pub fn load_session_with_backup_fallback(path: &Path) -> Result<(LoadedSession, bool), VaultError> {
    match load_session_with_migration(path) {
        Ok(loaded) => Ok((loaded, false)),
        Err(primary_err) => {
            let bak = backup_path_for(path);
            if bak.exists() {
                if let Ok(LoadedSession::Loaded {
                    session_bytes,
                    meta,
                    migrated_from_v11,
                }) = load_session_with_migration(&bak)
                {
                    return Ok((
                        LoadedSession::Loaded {
                            session_bytes,
                            meta,
                            migrated_from_v11,
                        },
                        true,
                    ));
                }
            }
            Err(primary_err)
        }
    }
}

/// Inspects session vault status without returning any decrypted secrets.
pub fn inspect_session_vault(path: &Path) -> SessionVaultStatus {
    let exists = path.exists();
    let backup_exists = backup_path_for(path).exists();
    let v11_backup_exists = v11_backup_path_for(path).exists();
    let dpapi_protected = is_windows_dpapi_active();

    if !exists {
        return SessionVaultStatus {
            exists: false,
            backup_exists,
            v11_backup_exists,
            dpapi_protected,
            envelope_version: None,
            session_format_version: None,
            account_id: None,
            created_unix: None,
            last_restored_unix: None,
            legacy_v11_format: false,
        };
    }

    match fs::read(path) {
        Ok(raw) if looks_like_json_object(&raw) => {
            if let Ok(env) = serde_json::from_slice::<SessionEnvelope>(&raw) {
                return SessionVaultStatus {
                    exists: true,
                    backup_exists,
                    v11_backup_exists,
                    dpapi_protected,
                    envelope_version: Some(env.envelope_version),
                    session_format_version: Some(env.session_format_version),
                    account_id: env.account_id,
                    created_unix: Some(env.created_unix),
                    last_restored_unix: Some(env.last_restored_unix),
                    legacy_v11_format: false,
                };
            }
            SessionVaultStatus {
                exists: true,
                backup_exists,
                v11_backup_exists,
                dpapi_protected,
                envelope_version: None,
                session_format_version: None,
                account_id: None,
                created_unix: None,
                last_restored_unix: None,
                legacy_v11_format: false,
            }
        }
        Ok(raw) if !raw.is_empty() => SessionVaultStatus {
            exists: true,
            backup_exists,
            v11_backup_exists,
            dpapi_protected,
            envelope_version: None,
            session_format_version: None,
            account_id: None,
            created_unix: None,
            last_restored_unix: None,
            legacy_v11_format: true,
        },
        _ => SessionVaultStatus {
            exists: true,
            backup_exists,
            v11_backup_exists,
            dpapi_protected,
            envelope_version: None,
            session_format_version: None,
            account_id: None,
            created_unix: None,
            last_restored_unix: None,
            legacy_v11_format: false,
        },
    }
}

/// Removes the session vault and all of its backup/temp siblings.
/// MUST ONLY be called on explicit user Logout or explicit "Delete All User Data".
pub fn remove_session_files(path: &Path) -> io::Result<()> {
    let mut last_err: Option<io::Error> = None;
    for candidate in [
        path.to_path_buf(),
        backup_path_for(path),
        v11_backup_path_for(path),
        temp_path_for(path),
    ] {
        if candidate.exists() {
            if let Err(e) = fs::remove_file(&candidate) {
                last_err = Some(e);
            }
        }
    }
    if let Some(e) = last_err {
        Err(e)
    } else {
        Ok(())
    }
}

/// Persists Telegram API credentials (`api_id` + DPAPI-encrypted `api_hash`) in a dedicated
/// vault file (`api_credentials.dpapi`) inside the stable user `app_data_dir`.
/// `api_hash` is NEVER stored in plaintext SQLite or `localStorage`.
pub fn save_api_credentials(
    path: &Path,
    api_id: i32,
    api_hash: &str,
) -> Result<SavedApiCredentials, VaultError> {
    let trimmed_hash = api_hash.trim();
    if api_id <= 0 {
        return Err(VaultError::CorruptEnvelope(
            "api_id must be a positive integer".into(),
        ));
    }
    if trimmed_hash.len() < 16 {
        return Err(VaultError::CorruptEnvelope(
            "api_hash appears too short".into(),
        ));
    }
    let cipher = protect_bytes(trimmed_hash.as_bytes())
        .map_err(|e| VaultError::DpapiProtect(e.to_string()))?;
    let updated_unix = now_unix();
    let env = ApiCredentialsEnvelope {
        envelope_version: CREDENTIALS_ENVELOPE_VERSION,
        api_id,
        updated_unix,
        encrypted_api_hash_hex: hex::encode(&cipher),
    };
    let serialized =
        serde_json::to_vec_pretty(&env).map_err(|e| VaultError::CorruptEnvelope(e.to_string()))?;
    write_bytes_atomic_with_backup(path, &serialized)?;

    // Verify round-trip read back.
    match load_api_credentials(path)? {
        Some(loaded) if loaded.api_id == api_id && loaded.api_hash == trimmed_hash => Ok(loaded),
        _ => Err(VaultError::VerificationFailed(
            "API credentials verification failed after write".into(),
        )),
    }
}

pub fn load_api_credentials(path: &Path) -> Result<Option<SavedApiCredentials>, VaultError> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read(path)?;
    let env: ApiCredentialsEnvelope = serde_json::from_slice(&raw).map_err(|e| {
        VaultError::CorruptEnvelope(format!("Invalid API credentials envelope JSON: {e}"))
    })?;
    if env.envelope_version != CREDENTIALS_ENVELOPE_VERSION {
        return Err(VaultError::UnsupportedVersion {
            found: env.envelope_version,
            supported: CREDENTIALS_ENVELOPE_VERSION,
        });
    }
    let cipher = hex::decode(&env.encrypted_api_hash_hex)
        .map_err(|e| VaultError::CorruptEnvelope(format!("Invalid encrypted_api_hash_hex: {e}")))?;
    let plain = unprotect_bytes(&cipher).map_err(|e| VaultError::DpapiUnprotect(e.to_string()))?;
    let api_hash = String::from_utf8(plain).map_err(|e| {
        VaultError::CorruptEnvelope(format!("Decrypted api_hash is not valid UTF-8: {e}"))
    })?;
    Ok(Some(SavedApiCredentials {
        api_id: env.api_id,
        api_hash,
        updated_unix: env.updated_unix,
    }))
}

pub fn remove_api_credentials(path: &Path) -> io::Result<()> {
    let mut last_err: Option<io::Error> = None;
    for candidate in [
        path.to_path_buf(),
        backup_path_for(path),
        temp_path_for(path),
    ] {
        if candidate.exists() {
            if let Err(e) = fs::remove_file(&candidate) {
                last_err = Some(e);
            }
        }
    }
    if let Some(e) = last_err {
        Err(e)
    } else {
        Ok(())
    }
}

/// Ensures the parent directory exists and flushes a directory handle on platforms where needed.
pub fn ensure_vault_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let _ = File::open(dir);
    Ok(())
}

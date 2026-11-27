//! Structured engine errors. Every variant maps to a stable `code()` used by the IPC layer
//! and a human-readable `user_message()` for the GUI.

use std::io;
use std::path::PathBuf;

/// Coarse classification of an I/O failure so the UI can give actionable advice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskKind {
    Full,
    PermissionDenied,
    Other,
}

pub fn classify_io(e: &io::Error) -> DiskKind {
    match e.kind() {
        io::ErrorKind::StorageFull => return DiskKind::Full,
        io::ErrorKind::PermissionDenied => return DiskKind::PermissionDenied,
        _ => {}
    }
    match e.raw_os_error() {
        // Windows: ERROR_DISK_FULL (112), ERROR_HANDLE_DISK_FULL (39)
        #[cfg(windows)]
        Some(112) | Some(39) => DiskKind::Full,
        // POSIX: ENOSPC (28), EDQUOT (122 on Linux)
        #[cfg(unix)]
        Some(28) | Some(122) => DiskKind::Full,
        // Windows: ERROR_ACCESS_DENIED (5)
        #[cfg(windows)]
        Some(5) => DiskKind::PermissionDenied,
        // POSIX: EPERM (1), EACCES (13), EROFS (30)
        #[cfg(unix)]
        Some(13) | Some(1) | Some(30) => DiskKind::PermissionDenied,
        _ => DiskKind::Other,
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("invalid configuration: {0}")]
    Config(String),
    #[error("disk error ({kind:?}): {source}")]
    Disk { kind: DiskKind, source: io::Error },
    #[error("the Telegram session is invalid or was revoked")]
    AuthInvalid,
    #[error(
        "Telegram redirected this file to a CDN; CDN downloads are not supported by this engine"
    )]
    CdnUnsupported,
    #[error("fatal source error: {0}")]
    Source(String),
    #[error("{failed} chunk(s) failed after all retries; progress was kept so the download can be resumed")]
    Incomplete { failed: u32 },
    #[error("Telegram asked us to wait {seconds}s, which exceeds the configured limit; progress was kept")]
    FloodWaitTooLong { seconds: u64 },
    #[error("integrity check failed: {0}")]
    Integrity(String),
    #[error("destination already exists: {0}")]
    DestinationExists(PathBuf),
    #[error("manifest error: {0}")]
    Manifest(String),
}

impl EngineError {
    pub fn from_io(e: io::Error) -> Self {
        EngineError::Disk {
            kind: classify_io(&e),
            source: e,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            EngineError::Config(_) => "config",
            EngineError::Disk {
                kind: DiskKind::Full,
                ..
            } => "disk_full",
            EngineError::Disk {
                kind: DiskKind::PermissionDenied,
                ..
            } => "permission_denied",
            EngineError::Disk { .. } => "disk_error",
            EngineError::AuthInvalid => "auth_invalid",
            EngineError::CdnUnsupported => "cdn_unsupported",
            EngineError::Source(_) => "source_error",
            EngineError::Incomplete { .. } => "incomplete",
            EngineError::FloodWaitTooLong { .. } => "flood_wait_too_long",
            EngineError::Integrity(_) => "integrity",
            EngineError::DestinationExists(_) => "destination_exists",
            EngineError::Manifest(_) => "manifest",
        }
    }

    pub fn user_message(&self) -> String {
        match self {
            EngineError::Disk { kind: DiskKind::Full, .. } => {
                "The disk is full. Free some space and resume the download; completed parts are kept.".into()
            }
            EngineError::Disk { kind: DiskKind::PermissionDenied, .. } => {
                "Access to the download folder was denied. Choose a folder you can write to.".into()
            }
            EngineError::AuthInvalid => "Your Telegram session is no longer valid. Please sign in again.".into(),
            other => other.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_disk_errors() {
        assert_eq!(
            classify_io(&io::Error::from(io::ErrorKind::StorageFull)),
            DiskKind::Full
        );
        assert_eq!(
            classify_io(&io::Error::from(io::ErrorKind::PermissionDenied)),
            DiskKind::PermissionDenied
        );
        assert_eq!(
            classify_io(&io::Error::from(io::ErrorKind::NotFound)),
            DiskKind::Other
        );
        #[cfg(unix)]
        assert_eq!(
            classify_io(&io::Error::from_raw_os_error(28)),
            DiskKind::Full
        );
        #[cfg(windows)]
        assert_eq!(
            classify_io(&io::Error::from_raw_os_error(112)),
            DiskKind::Full
        );
    }
}

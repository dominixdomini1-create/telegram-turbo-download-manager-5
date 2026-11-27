//! Authentication state machine and secret handling.
//!
//! This module is the *transport-independent* part of login: states, legal transitions, error
//! recovery, secret redaction and the session-store interface. The actual MTProto calls
//! (`request_login_code`, `sign_in`, `check_password`, QR export) belong to the grammers adapter in
//! the desktop shell and are NOT implemented here (see docs/STATUS.md).

use std::fmt;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::Serialize;

/// A value that must never reach logs: API hash, login code, 2FA password, session blob.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Self {
        Secret(s.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}
impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}
impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// `+15551234567` -> `+1•••••••67`. Phone numbers are personal data and are never logged in full.
pub fn mask_phone(p: &str) -> String {
    let digits: Vec<char> = p.chars().collect();
    if digits.len() <= 4 {
        return "•".repeat(digits.len());
    }
    let head: String = digits[..2].iter().collect();
    let tail: String = digits[digits.len() - 2..].iter().collect();
    format!("{head}{}{tail}", "•".repeat(digits.len() - 4))
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AuthState {
    /// The user has not configured their own api_id / api_hash yet.
    NeedApiCredentials,
    LoggedOut,
    AwaitingCode {
        phone: String,
        attempts: u8,
    },
    AwaitingPassword {
        hint: Option<String>,
        attempts: u8,
    },
    AwaitingQr,
    LoggedIn {
        user_id: i64,
    },
    /// A stored session was rejected by Telegram; credentials are kept, a new login is needed.
    SessionInvalid,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AuthEvent {
    CredentialsSaved,
    PhoneSubmitted {
        phone: String,
    },
    CodeRejected,
    PasswordRequired {
        hint: Option<String>,
    },
    PasswordRejected,
    QrRequested,
    LoginSucceeded {
        user_id: i64,
    },
    /// Transient network trouble: never changes the state (login recovery).
    NetworkError,
    /// `AUTH_KEY_UNREGISTERED`, `SESSION_REVOKED`, …
    SessionRevoked,
    SessionRestored {
        user_id: i64,
    },
    Logout,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum AuthError {
    #[error("event {event} is not valid in state {state}")]
    Illegal { state: String, event: String },
    #[error("too many wrong attempts; request a new code")]
    TooManyAttempts,
}

const MAX_ATTEMPTS: u8 = 5;

pub fn transition(state: &AuthState, event: AuthEvent) -> Result<AuthState, AuthError> {
    use AuthEvent as E;
    use AuthState as S;
    let illegal = || AuthError::Illegal {
        state: format!("{state:?}"),
        event: format!("{event:?}"),
    };
    Ok(match (state, &event) {
        (_, E::NetworkError) => state.clone(),
        (
            S::LoggedIn { .. }
            | S::AwaitingCode { .. }
            | S::AwaitingPassword { .. }
            | S::AwaitingQr,
            E::SessionRevoked,
        ) => S::SessionInvalid,
        (_, E::SessionRevoked) => state.clone(),
        (S::NeedApiCredentials, E::CredentialsSaved) => S::LoggedOut,
        (
            S::LoggedOut | S::SessionInvalid | S::AwaitingCode { .. } | S::AwaitingQr,
            E::PhoneSubmitted { phone },
        ) => S::AwaitingCode {
            phone: mask_phone(phone),
            attempts: 0,
        },
        (S::AwaitingCode { phone, attempts }, E::CodeRejected) => {
            if attempts + 1 >= MAX_ATTEMPTS {
                return Err(AuthError::TooManyAttempts);
            }
            S::AwaitingCode {
                phone: phone.clone(),
                attempts: attempts + 1,
            }
        }
        (S::AwaitingCode { .. }, E::PasswordRequired { hint }) => S::AwaitingPassword {
            hint: hint.clone(),
            attempts: 0,
        },
        (S::AwaitingPassword { hint, attempts }, E::PasswordRejected) => {
            if attempts + 1 >= MAX_ATTEMPTS {
                return Err(AuthError::TooManyAttempts);
            }
            S::AwaitingPassword {
                hint: hint.clone(),
                attempts: attempts + 1,
            }
        }
        (S::LoggedOut | S::SessionInvalid, E::QrRequested) => S::AwaitingQr,
        (S::AwaitingQr, E::PasswordRequired { hint }) => S::AwaitingPassword {
            hint: hint.clone(),
            attempts: 0,
        },
        (
            S::AwaitingCode { .. } | S::AwaitingPassword { .. } | S::AwaitingQr,
            E::LoginSucceeded { user_id },
        ) => S::LoggedIn { user_id: *user_id },
        (S::LoggedOut | S::SessionInvalid, E::SessionRestored { user_id }) => {
            S::LoggedIn { user_id: *user_id }
        }
        (
            S::LoggedIn { .. }
            | S::SessionInvalid
            | S::AwaitingCode { .. }
            | S::AwaitingPassword { .. }
            | S::AwaitingQr,
            E::Logout,
        ) => S::LoggedOut,
        _ => return Err(illegal()),
    })
}

/// Where the session blob lives. The Windows build must provide a DPAPI / Credential Manager
/// implementation (TeleWire uses the `keyring` crate for the API hash); the file store below only
/// restricts permissions and is intended for tests and non-Windows development.
pub trait SessionStore: Send + Sync {
    fn save(&self, s: &Secret) -> io::Result<()>;
    fn load(&self) -> io::Result<Option<Secret>>;
    fn clear(&self) -> io::Result<()>;
}

pub struct FileSessionStore {
    path: PathBuf,
}

impl FileSessionStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl SessionStore for FileSessionStore {
    fn save(&self, s: &Secret) -> io::Result<()> {
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, s.expose())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(tmp, &self.path)
    }
    fn load(&self) -> io::Result<Option<Secret>> {
        match std::fs::read_to_string(&self.path) {
            Ok(s) if !s.is_empty() => Ok(Some(Secret::new(s))),
            Ok(_) => Ok(None),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    fn clear(&self) -> io::Result<()> {
        match std::fs::remove_file(&self.path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

#[derive(Default)]
pub struct MemorySessionStore(Mutex<Option<Secret>>);

impl SessionStore for MemorySessionStore {
    fn save(&self, s: &Secret) -> io::Result<()> {
        *self.0.lock().unwrap() = Some(s.clone());
        Ok(())
    }
    fn load(&self) -> io::Result<Option<Secret>> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn clear(&self) -> io::Result<()> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AuthEvent as E;
    use AuthState as S;

    #[test]
    fn full_phone_login_with_2fa() {
        let s = S::NeedApiCredentials;
        let s = transition(&s, E::CredentialsSaved).unwrap();
        let s = transition(
            &s,
            E::PhoneSubmitted {
                phone: "+15551234567".into(),
            },
        )
        .unwrap();
        assert_eq!(
            s,
            S::AwaitingCode {
                phone: "+1••••••••67".into(),
                attempts: 0
            }
        );
        let s = transition(&s, E::CodeRejected).unwrap();
        let s = transition(
            &s,
            E::PasswordRequired {
                hint: Some("pet".into()),
            },
        )
        .unwrap();
        let s = transition(&s, E::PasswordRejected).unwrap();
        let s = transition(&s, E::LoginSucceeded { user_id: 42 }).unwrap();
        assert_eq!(s, S::LoggedIn { user_id: 42 });
        assert_eq!(transition(&s, E::Logout).unwrap(), S::LoggedOut);
    }

    #[test]
    fn qr_login_and_illegal_transitions() {
        let s = transition(&S::LoggedOut, E::QrRequested).unwrap();
        assert_eq!(
            transition(&s, E::LoginSucceeded { user_id: 1 }).unwrap(),
            S::LoggedIn { user_id: 1 }
        );
        assert!(transition(&S::LoggedOut, E::LoginSucceeded { user_id: 1 }).is_err());
        assert!(transition(&S::NeedApiCredentials, E::QrRequested).is_err());
    }

    #[test]
    fn network_errors_do_not_lose_login_progress() {
        let s = S::AwaitingPassword {
            hint: None,
            attempts: 2,
        };
        assert_eq!(transition(&s, E::NetworkError).unwrap(), s);
        let s = S::LoggedIn { user_id: 5 };
        assert_eq!(transition(&s, E::NetworkError).unwrap(), s);
    }

    #[test]
    fn revoked_session_requires_new_login_but_keeps_credentials() {
        let s = transition(&S::LoggedIn { user_id: 9 }, E::SessionRevoked).unwrap();
        assert_eq!(s, S::SessionInvalid);
        let s = transition(
            &s,
            E::PhoneSubmitted {
                phone: "+4915112345678".into(),
            },
        )
        .unwrap();
        assert!(matches!(s, S::AwaitingCode { .. }));
    }

    #[test]
    fn attempt_limit_enforced() {
        let mut s = S::AwaitingCode {
            phone: "x".into(),
            attempts: 0,
        };
        for _ in 0..4 {
            s = transition(&s, E::CodeRejected).unwrap();
        }
        assert_eq!(
            transition(&s, E::CodeRejected),
            Err(AuthError::TooManyAttempts)
        );
    }

    #[test]
    fn secrets_never_print() {
        let s = Secret::new("hunter2-api-hash");
        assert!(!format!("{s:?}").contains("hunter2"));
        assert!(!format!("{s}").contains("hunter2"));
        let st = format!("{:?}", Some(&s));
        assert!(!st.contains("hunter2"));
        assert!(!mask_phone("+15551234567").contains("5551234"));
    }

    #[test]
    fn session_persists_across_store_instances_and_clears_on_logout() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("session");
        FileSessionStore::new(p.clone())
            .save(&Secret::new("blob"))
            .unwrap();
        let reopened = FileSessionStore::new(p.clone());
        assert_eq!(reopened.load().unwrap().unwrap().expose(), "blob");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        reopened.clear().unwrap();
        assert!(reopened.load().unwrap().is_none());
        MemorySessionStore::default().clear().unwrap();
    }
}

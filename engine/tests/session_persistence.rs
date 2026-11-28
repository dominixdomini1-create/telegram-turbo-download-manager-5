//! Comprehensive V12 Session Persistence, DPAPI Vault, V11 Migration, and Recovery Tests.
//! Covers all 16 mandatory persistence & safety scenarios from the V12 release specification.

use std::fs;

use grammers_session::Session;
use tempfile::tempdir;
use turbo_engine::redact::redact_secrets;
use turbo_engine::telegram::{LiveAuthState, TelegramSessionManager};
use turbo_engine::vault::{
    backup_path_for, inspect_session_vault, load_api_credentials,
    load_session_with_backup_fallback, load_session_with_migration, protect_bytes,
    remove_api_credentials, remove_session_files, save_api_credentials, save_protected_file,
    save_session_envelope, unprotect_bytes, v11_backup_path_for, LoadedSession, VaultError,
    SESSION_ENVELOPE_VERSION,
};

fn valid_grammers_session_bytes() -> Vec<u8> {
    let sess = Session::new();
    let bytes = sess.save();
    assert!(
        !bytes.is_empty(),
        "grammers Session::new().save() must be non-empty"
    );
    bytes
}

#[test]
fn t01_v12_session_envelope_roundtrip_save_and_load_after_restart() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("telegram_session.dpapi");
    let raw = valid_grammers_session_bytes();

    let meta = save_session_envelope(&path, &raw, Some(987_654_321), None).unwrap();
    assert_eq!(meta.envelope_version, SESSION_ENVELOPE_VERSION);
    assert_eq!(meta.account_id, Some(987_654_321));
    assert!(meta.created_unix > 0);

    // Simulate process restart by loading fresh from disk.
    match load_session_with_migration(&path).unwrap() {
        LoadedSession::Loaded {
            session_bytes,
            meta: loaded_meta,
            migrated_from_v11,
        } => {
            assert_eq!(session_bytes, raw);
            assert_eq!(loaded_meta.account_id, Some(987_654_321));
            assert!(!migrated_from_v11);
            assert!(Session::load(&session_bytes).is_ok());
        }
        other => panic!("Expected Loaded session, got {other:?}"),
    }
}

#[test]
fn t02_multiple_consecutive_restarts_preserve_created_timestamp_and_backup() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("telegram_session.dpapi");
    let raw = valid_grammers_session_bytes();

    let m1 = save_session_envelope(&path, &raw, Some(42), Some(1_700_000_000)).unwrap();
    assert_eq!(m1.created_unix, 1_700_000_000);
    assert!(!backup_path_for(&path).exists());

    // Second save (simulating restart #2 update) preserves created_unix and creates `.bak`.
    let m2 = save_session_envelope(&path, &raw, Some(42), Some(m1.created_unix)).unwrap();
    assert_eq!(m2.created_unix, 1_700_000_000);
    assert!(m2.last_restored_unix >= m1.last_restored_unix);
    assert!(backup_path_for(&path).exists());

    // Third load succeeds cleanly.
    let loaded = load_session_with_migration(&path).unwrap();
    assert!(matches!(loaded, LoadedSession::Loaded { .. }));
}

#[test]
fn t03_legacy_v11_raw_dpapi_session_migrates_safely_with_v11_backup() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("telegram_session.dpapi");
    let raw = valid_grammers_session_bytes();

    // Write exact V11 raw-DPAPI format (no JSON envelope).
    save_protected_file(&path, &raw).unwrap();
    let before_status = inspect_session_vault(&path);
    assert!(before_status.exists);
    assert!(before_status.legacy_v11_format);
    assert_eq!(before_status.envelope_version, None);

    // Load with V12 migration.
    match load_session_with_migration(&path).unwrap() {
        LoadedSession::Loaded {
            session_bytes,
            meta,
            migrated_from_v11,
        } => {
            assert!(
                migrated_from_v11,
                "V11 raw blob must report migrated_from_v11=true"
            );
            assert_eq!(session_bytes, raw);
            assert_eq!(meta.envelope_version, SESSION_ENVELOPE_VERSION);
        }
        other => panic!("Expected migrated Loaded session, got {other:?}"),
    }

    // Verify `.v11.bak` was created and primary file is now V12 JSON envelope.
    let v11_bak = v11_backup_path_for(&path);
    assert!(
        v11_bak.exists(),
        ".v11.bak must be preserved after migration"
    );
    let after_status = inspect_session_vault(&path);
    assert!(!after_status.legacy_v11_format);
    assert_eq!(
        after_status.envelope_version,
        Some(SESSION_ENVELOPE_VERSION)
    );
    assert!(after_status.v11_backup_exists);

    // Subsequent loads read V12 directly without re-migrating.
    match load_session_with_migration(&path).unwrap() {
        LoadedSession::Loaded {
            migrated_from_v11, ..
        } => assert!(!migrated_from_v11),
        other => panic!("Expected V12 Loaded session, got {other:?}"),
    }
}

#[test]
fn t04_corrupt_session_file_is_never_overwritten_or_deleted() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("telegram_session.dpapi");
    let garbage = b"{ \"envelope_version\": 1, \"corrupted\": true }";
    fs::write(&path, garbage).unwrap();

    let err = load_session_with_migration(&path).unwrap_err();
    assert!(matches!(err, VaultError::CorruptEnvelope(_)));

    // Corrupt file MUST still exist untouched for forensics/recovery.
    assert!(path.exists());
    assert_eq!(fs::read(&path).unwrap(), garbage);
}

#[test]
fn t05_unsupported_future_envelope_version_is_preserved_untouched() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("telegram_session.dpapi");
    let future_json = br#"{
        "envelope_version": 99,
        "session_format_version": 1,
        "account_id": 123,
        "created_unix": 1700000000,
        "last_restored_unix": 1700000000,
        "encrypted_payload_hex": "00"
    }"#;
    fs::write(&path, future_json).unwrap();

    let err = load_session_with_migration(&path).unwrap_err();
    assert!(matches!(
        err,
        VaultError::UnsupportedVersion {
            found: 99,
            supported: 1
        }
    ));
    assert_eq!(fs::read(&path).unwrap(), future_json);
}

#[test]
fn t06_corrupt_primary_recovers_from_verified_bak_backup() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("telegram_session.dpapi");
    let raw = valid_grammers_session_bytes();

    // Save twice so `.bak` holds a verified V12 envelope.
    save_session_envelope(&path, &raw, Some(777), None).unwrap();
    save_session_envelope(&path, &raw, Some(777), None).unwrap();
    assert!(backup_path_for(&path).exists());

    // Simulate power loss / corruption of primary file only.
    fs::write(&path, b"TRUNCATED_CORRUPT_PRIMARY").unwrap();

    // Strict primary load reports error without deleting primary.
    assert!(load_session_with_migration(&path).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"TRUNCATED_CORRUPT_PRIMARY");

    // Backup-fallback loader recovers cleanly from `.bak`.
    let (loaded, recovered_from_backup) = load_session_with_backup_fallback(&path).unwrap();
    assert!(recovered_from_backup);
    match loaded {
        LoadedSession::Loaded {
            session_bytes,
            meta,
            ..
        } => {
            assert_eq!(session_bytes, raw);
            assert_eq!(meta.account_id, Some(777));
        }
        other => panic!("Expected backup recovery, got {other:?}"),
    }
}

#[test]
fn t07_empty_session_payload_is_refused_and_never_clobbers_existing_valid_vault() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("telegram_session.dpapi");
    let raw = valid_grammers_session_bytes();

    save_session_envelope(&path, &raw, Some(555), None).unwrap();
    let before = fs::read(&path).unwrap();

    let err = save_session_envelope(&path, &[], Some(555), None).unwrap_err();
    assert!(matches!(err, VaultError::InvalidSessionPayload(_)));
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn t08_api_credentials_dpapi_vault_roundtrip_and_redacted_debug() {
    let dir = tempdir().unwrap();
    let cred_path = dir.path().join("api_credentials.dpapi");
    let fake_hash = "0123456789abcdef0123456789abcdef";

    let saved = save_api_credentials(&cred_path, 24_680, fake_hash).unwrap();
    assert_eq!(saved.api_id, 24_680);
    assert_eq!(saved.api_hash, fake_hash);

    // Debug output MUST NEVER leak api_hash!
    let dbg = format!("{saved:?}");
    assert!(!dbg.contains(fake_hash));
    assert!(dbg.contains("[REDACTED]"));

    let loaded = load_api_credentials(&cred_path).unwrap().unwrap();
    assert_eq!(loaded.api_id, 24_680);
    assert_eq!(loaded.api_hash, fake_hash);

    // Removing credentials cleans up primary + backups cleanly.
    remove_api_credentials(&cred_path).unwrap();
    assert!(!cred_path.exists());
    assert!(load_api_credentials(&cred_path).unwrap().is_none());
}

#[tokio::test]
async fn t09_normal_shutdown_disconnect_never_deletes_session_or_credentials() {
    let dir = tempdir().unwrap();
    let sess_path = dir.path().join("telegram_session.dpapi");
    let mgr = TelegramSessionManager::new(sess_path.clone());
    let raw = valid_grammers_session_bytes();

    save_session_envelope(&sess_path, &raw, Some(101), None).unwrap();
    save_api_credentials(
        mgr.credentials_path(),
        12_345,
        "fedcba9876543210fedcba9876543210",
    )
    .unwrap();

    // Simulate closing the desktop app normally.
    mgr.shutdown_disconnect().await;

    // Both session vault and credentials vault MUST remain intact for next startup.
    assert!(
        sess_path.exists(),
        "shutdown_disconnect must NOT delete session file"
    );
    assert!(
        mgr.credentials_path().exists(),
        "shutdown_disconnect must NOT delete credentials file"
    );
    assert!(matches!(mgr.status().await, LiveAuthState::Disconnected));
}

#[tokio::test]
async fn t10_explicit_logout_deletes_session_vault_and_optional_credentials() {
    let dir = tempdir().unwrap();
    let sess_path = dir.path().join("telegram_session.dpapi");
    let mgr = TelegramSessionManager::new(sess_path.clone());
    let raw = valid_grammers_session_bytes();

    save_session_envelope(&sess_path, &raw, Some(202), None).unwrap();
    save_session_envelope(&sess_path, &raw, Some(202), None).unwrap(); // creates .bak
    save_api_credentials(
        mgr.credentials_path(),
        12_345,
        "fedcba9876543210fedcba9876543210",
    )
    .unwrap();

    // Logout without wiping credentials: deletes session + .bak, keeps api_credentials.dpapi
    mgr.logout_with_options(false).await.unwrap();
    assert!(!sess_path.exists());
    assert!(!backup_path_for(&sess_path).exists());
    assert!(mgr.credentials_path().exists());

    // Logout with wipe_credentials=true: removes api_credentials.dpapi as well
    save_session_envelope(&sess_path, &raw, Some(202), None).unwrap();
    mgr.logout_with_options(true).await.unwrap();
    assert!(!sess_path.exists());
    assert!(!mgr.credentials_path().exists());
}

#[tokio::test]
async fn t11_auto_restore_without_credentials_surfaces_safe_guidance_without_wiping_session() {
    let dir = tempdir().unwrap();
    let sess_path = dir.path().join("telegram_session.dpapi");
    let raw = valid_grammers_session_bytes();
    save_session_envelope(&sess_path, &raw, Some(303), None).unwrap();

    let mgr = TelegramSessionManager::new(sess_path.clone());
    let res = mgr.auto_restore().await;
    assert!(!res.restored);
    assert!(!res.has_saved_credentials);
    assert!(res.vault_status.exists);
    assert!(res.warning.is_some());
    assert!(
        sess_path.exists(),
        "auto_restore must preserve existing session file"
    );
}

#[tokio::test]
async fn t12_auto_restore_with_corrupt_session_preserves_file_and_reports_error() {
    let dir = tempdir().unwrap();
    let sess_path = dir.path().join("telegram_session.dpapi");
    let mgr = TelegramSessionManager::new(sess_path.clone());
    save_api_credentials(
        mgr.credentials_path(),
        12_345,
        "fedcba9876543210fedcba9876543210",
    )
    .unwrap();
    fs::write(&sess_path, b"{ not valid json").unwrap();

    let res = mgr.auto_restore().await;
    assert!(!res.restored);
    assert!(res.has_saved_credentials);
    assert!(res
        .error
        .as_deref()
        .unwrap_or("")
        .contains("preserved untouched"));
    assert_eq!(fs::read(&sess_path).unwrap(), b"{ not valid json");
}

#[test]
fn t13_secret_redaction_strips_api_hash_codes_passwords_and_session_hex() {
    let secret_hash = "abcdef0123456789abcdef0123456789";
    let session_hex = "9f".repeat(48);
    let log_line = format!(
        "auth failed api_hash={secret_hash} code 839201 password=SuperSecret! payload={session_hex}"
    );
    let redacted = redact_secrets(&log_line);
    assert!(!redacted.contains(secret_hash));
    assert!(!redacted.contains("839201"));
    assert!(!redacted.contains("SuperSecret!"));
    assert!(!redacted.contains(&session_hex));
}

#[test]
fn t14_remove_session_files_clears_primary_bak_and_v11_bak() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("telegram_session.dpapi");
    let raw = valid_grammers_session_bytes();

    // Simulate V11 -> V12 migration followed by another update so all backup files exist.
    save_protected_file(&path, &raw).unwrap();
    let _ = load_session_with_migration(&path).unwrap();
    save_session_envelope(&path, &raw, Some(404), None).unwrap();
    assert!(path.exists());
    assert!(backup_path_for(&path).exists());
    assert!(v11_backup_path_for(&path).exists());

    remove_session_files(&path).unwrap();
    assert!(!path.exists());
    assert!(!backup_path_for(&path).exists());
    assert!(!v11_backup_path_for(&path).exists());
}

#[test]
fn t15_dpapi_protect_and_unprotect_roundtrip_and_tamper_detection() {
    let payload = valid_grammers_session_bytes();
    let protected = protect_bytes(&payload).unwrap();
    let restored = unprotect_bytes(&protected).unwrap();
    assert_eq!(restored, payload);

    // On Windows, real Win32 DPAPI ciphertext MUST differ from plaintext AND fail on tampering.
    #[cfg(windows)]
    {
        assert!(turbo_engine::vault::is_windows_dpapi_active());
        assert_ne!(
            protected, payload,
            "Win32 DPAPI output must be encrypted ciphertext, never plaintext"
        );
        let mut tampered = protected.clone();
        let mid = tampered.len() / 2;
        tampered[mid] ^= 0xFF;
        assert!(
            unprotect_bytes(&tampered).is_err(),
            "Win32 DPAPI must reject tampered ciphertext"
        );
    }
}

#[test]
fn t16_diagnostics_never_expose_api_hash_or_raw_session_bytes() {
    let dir = tempdir().unwrap();
    let sess_path = dir.path().join("telegram_session.dpapi");
    let mgr = TelegramSessionManager::new(sess_path.clone());
    let raw = valid_grammers_session_bytes();
    let secret_hash = "11223344556677889900aabbccddeeff";

    save_session_envelope(&sess_path, &raw, Some(8080), None).unwrap();
    save_api_credentials(mgr.credentials_path(), 99_112, secret_hash).unwrap();

    let diag = mgr.diagnostics();
    let serialized = serde_json::to_string(&diag).unwrap();
    assert!(!serialized.contains(secret_hash));
    assert!(diag.has_saved_credentials);
    assert_eq!(diag.saved_api_id, Some(99_112));
    assert_eq!(diag.vault_status.account_id, Some(8080));
    assert_eq!(
        diag.vault_status.envelope_version,
        Some(SESSION_ENVELOPE_VERSION)
    );
}

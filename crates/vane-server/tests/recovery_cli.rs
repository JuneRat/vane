//! Offline recovery preparation validates arguments before opening any database.
use std::process::Command;

#[allow(clippy::unwrap_used)] // Test-only subprocess setup.
fn invoke(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_vane"))
        .env_clear()
        .args(args)
        .env("VANE_DATABASE_URL", "fixture-secret-invalid-database")
        .env("VANE_MASTER_KEY", "fixture-secret-invalid-key")
        .env("VANE_CONFIG", "/does/not/exist/recovery-config")
        .env("VANE_DATA_DIR", "/does/not/exist/recovery-data")
        .output()
        .unwrap()
}

#[test]
fn preparation_rejects_malformed_or_secret_arguments_without_database_access_or_echo() {
    for args in [
        vec!["prepare-recovery", "--restore-id"],
        vec![
            "prepare-recovery",
            "--restore-id",
            "fixture-secret-invalid-uuid",
        ],
        vec![
            "prepare-recovery",
            "--restore-id",
            "00000000-0000-0000-0000-000000000000",
        ],
        vec!["prepare-recovery", "--master-key", "fixture-secret-key"],
        vec![
            "prepare-recovery",
            "--restore-id",
            "019ea40d-5810-7000-8000-000000000001",
            "--restore-id",
            "fixture-secret",
        ],
    ] {
        let output = invoke(&args);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(!error.contains("fixture-secret"));
        assert!(!error.contains("cannot connect"));
    }
}

#[test]
fn valid_restore_identity_only_uses_offline_database_preparation() {
    for args in [
        vec!["prepare-recovery"],
        vec![
            "prepare-recovery",
            "--restore-id",
            "019ea40d-5810-7000-8000-000000000001",
        ],
    ] {
        let output = invoke(&args);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(
            error.contains("cannot connect to restored database"),
            "{error}"
        );
        assert!(!error.contains("fixture-secret"));
        assert!(!error.contains("master key"));
        assert!(!std::path::Path::new("/does/not/exist/recovery-data").exists());
    }
}

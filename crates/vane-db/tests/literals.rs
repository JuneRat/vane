//! Controlled SQL literals must stay in lock-step with the `vane-core` enums
//! (docs/database.md §1): every `UPPER_SNAKE` literal in the migration is a
//! known wire value, and repository SQL keeps literals only where a partial
//! index depends on them (`'ACTIVE'` hot path, `'PENDING'` conflict target) —
//! everything else binds `as_str()`.

use std::collections::BTreeSet;

use vane_core::enums::{
    AccountStatus, DriverKind, FileCategory, FileStatus, IpScope, PendingDeleteResolution,
    ServerKind, SyncRunMode, SyncRunStatus,
};

const MIGRATION: &str = include_str!("../migrations/0001_init.sql");

fn known_wire_values() -> BTreeSet<String> {
    let mut all = BTreeSet::new();
    macro_rules! add {
        ($ty:ty) => {
            for v in <$ty>::ALL {
                all.insert(v.as_str().to_owned());
            }
        };
    }
    add!(DriverKind);
    add!(AccountStatus);
    add!(IpScope);
    add!(ServerKind);
    add!(FileCategory);
    add!(FileStatus);
    add!(SyncRunMode);
    add!(SyncRunStatus);
    add!(PendingDeleteResolution);
    all
}

/// Extract `'UPPER_SNAKE'` literals (underscores plus at least one uppercase word).
fn upper_literals(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            if bytes.get(i + 1) == Some(&b'\'') {
                i += 2; // escaped quote
                continue;
            }
            let Some(end_rel) = text[i + 1..].find('\'') else {
                break;
            };
            let lit = &text[i + 1..i + 1 + end_rel];
            let is_upper = !lit.is_empty()
                && lit.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
                && lit.bytes().any(|b| b.is_ascii_uppercase());
            if is_upper {
                found.insert(lit.to_owned());
            }
            i += end_rel + 2;
            continue;
        }
        i += 1;
    }
    found
}

#[test]
fn every_upper_snake_literal_in_the_migration_is_a_known_enum_value() {
    let known = known_wire_values();
    let mut offenders = Vec::new();
    for lit in upper_literals(MIGRATION) {
        if !known.contains(&lit) {
            offenders.push(format!("0001_init.sql: '{lit}'"));
        }
    }
    assert!(
        offenders.is_empty(),
        "unknown status/type literals: {offenders:#?}"
    );
}

#[test]
fn hot_path_and_conflict_predicates_keep_exact_enum_literals() {
    use vane_db::repos::{
        media_files::RESOLVE_SCOPED_SQL,
        media_files::RESOLVE_SHARED_SQL,
        pending_deletes::{FREEZE_SQL, PENDING_CONFLICT_CLAUSE},
    };
    // Bound parameters everywhere except the two predicates a partial index needs.
    for sql in [RESOLVE_SCOPED_SQL, RESOLVE_SHARED_SQL] {
        assert!(
            sql.contains("driver_kind = $1"),
            "driver_kind must be bound"
        );
        assert!(sql.contains("play_key = $2"), "play_key must be bound");
        assert!(
            sql.contains("AND status = 'ACTIVE'"),
            "hot path must keep the 'ACTIVE' literal"
        );
        assert!(sql.ends_with("LIMIT 16"));
    }
    assert!(RESOLVE_SCOPED_SQL.contains("task_id = ANY($3::uuid[])"));
    assert!(
        !RESOLVE_SHARED_SQL.contains("task_id = ANY"),
        "shared mode must not filter by task"
    );
    assert_eq!(FileStatus::Active.as_str(), "ACTIVE");
    assert_eq!(PendingDeleteResolution::Pending.as_str(), "PENDING");
    assert_eq!(
        PENDING_CONFLICT_CLAUSE,
        "ON CONFLICT (media_file_id) WHERE resolution = 'PENDING' DO NOTHING"
    );
    assert!(
        FREEZE_SQL.ends_with(PENDING_CONFLICT_CLAUSE),
        "freeze SQL must target the partial unique index"
    );
    assert!(MIGRATION.contains("ON pending_deletes (media_file_id) WHERE resolution = 'PENDING'"));
}

#[test]
fn partial_index_predicates_use_exact_enum_spellings() {
    assert!(
        MIGRATION.contains("WHERE status = 'ACTIVE'"),
        "idx_media_resolve_active predicate"
    );
    for s in [
        "ACTIVE",
        "WRITING",
        "MOVING",
        "DELETE_FROZEN",
        "CONFLICT_MOVE",
    ] {
        assert!(FileStatus::from_str(s).is_ok());
        assert!(
            MIGRATION.contains(&format!("'{s}'")),
            "uq_media_files_owned_local_path must list {s}"
        );
    }
    assert!(
        MIGRATION.contains("WHERE resolution = 'PENDING'"),
        "uq_pending_deletes_active_file predicate"
    );
    assert!(
        MIGRATION.contains("NOT NULL DEFAULT 'GLOBAL'"),
        "ip_scope default literal"
    );
    assert_eq!(IpScope::Global.as_str(), "GLOBAL");
}

use std::str::FromStr as _;

#[test]
fn phase_2_columns_are_absent_from_the_initial_migration() {
    for col in ["playback_cooldown_until", "window_snapshot"] {
        assert!(
            !MIGRATION.contains(col),
            "{col} is a [Phase 2 迁移新增] column"
        );
    }
    for mode in ["INCREMENTAL", "PATH_TRIGGER"] {
        assert!(!MIGRATION.contains(mode));
    }
}

#[test]
fn all_ten_tables_and_required_indexes_exist() {
    for t in [
        "accounts",
        "account_quota_states",
        "media_servers",
        "sync_tasks",
        "task_media_servers",
        "cloud_dirs",
        "sync_runs",
        "media_files",
        "pending_deletes",
        "sync_run_items",
    ] {
        assert!(
            MIGRATION.contains(&format!("CREATE TABLE {t} (")),
            "missing table {t}"
        );
    }
    for i in [
        "uq_media_files_owned_local_path",
        "idx_media_resolve_active",
        "uq_pending_deletes_active_file",
        "idx_media_files_task_status",
        "idx_media_files_task_play_key",
        "idx_media_files_task_sha1_size",
        "uq_media_servers_route_host",
        "uq_media_servers_listen_port",
    ] {
        assert!(MIGRATION.contains(i), "missing index {i}");
    }
    for fk in [
        "REFERENCES accounts(id) ON DELETE CASCADE",
        "REFERENCES accounts(id) ON DELETE RESTRICT",
        "REFERENCES sync_tasks(id) ON DELETE CASCADE",
        "REFERENCES sync_runs(id) ON DELETE RESTRICT",
        "REFERENCES media_files(id) ON DELETE CASCADE",
    ] {
        assert!(MIGRATION.contains(fk), "missing FK clause {fk}");
    }
}

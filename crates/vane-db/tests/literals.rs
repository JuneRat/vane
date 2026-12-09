//! Controlled SQL literals must stay in lock-step with the `vane-core` enums
//! (docs/database.md §1): every `UPPER_SNAKE` literal in the migration is a
//! known wire value, and repository SQL keeps literals only where a partial
//! index depends on them (`'ACTIVE'` hot path, `'PENDING'` conflict target) —
//! everything else binds `as_str()`.

use std::collections::BTreeSet;
use vane_media::ServerKind;

use vane_core::{
    enums::AccountStatus, enums::DriverKind, enums::IpScope, enums::PendingDeleteResolution,
    enums::SyncRunMode, enums::SyncRunStatus,
};
use vane_library::{enums::FileCategory, enums::FileStatus};
use vane_organizer::{enums::OrganizerRunMode, enums::OrganizerRunStatus};

const MIGRATION: &str = include_str!("../migrations/0001_init.sql");
const PHASE2: &str = include_str!("../migrations/0002_phase2.sql");

/// Every embedded migration, in order: the literal check runs over all of
/// them so a later `ALTER` cannot smuggle in a status spelling the enums
/// do not know.
const MIGRATIONS: &[(&str, &str)] = &[
    (
        "0023_library_requests.sql",
        include_str!("../migrations/0023_library_requests.sql"),
    ),
    (
        "0022_organizer_sync_handoff.sql",
        include_str!("../migrations/0022_organizer_sync_handoff.sql"),
    ),
    (
        "0021_organizer_execution_control.sql",
        include_str!("../migrations/0021_organizer_execution_control.sql"),
    ),
    (
        "0020_organizer_execution_journal.sql",
        include_str!("../migrations/0020_organizer_execution_journal.sql"),
    ),
    (
        "0019_inbox_organizer.sql",
        include_str!("../migrations/0019_inbox_organizer.sql"),
    ),
    (
        "0016_account_115_identities.sql",
        include_str!("../migrations/0016_account_115_identities.sql"),
    ),
    (
        "0015_application_settings.sql",
        include_str!("../migrations/0015_application_settings.sql"),
    ),
    (
        "0014_event_observability.sql",
        include_str!("../migrations/0014_event_observability.sql"),
    ),
    (
        "0013_run_retention.sql",
        include_str!("../migrations/0013_run_retention.sql"),
    ),
    (
        "0012_targeted_prewarm.sql",
        include_str!("../migrations/0012_targeted_prewarm.sql"),
    ),
    (
        "0011_task_sync_options.sql",
        include_str!("../migrations/0011_task_sync_options.sql"),
    ),
    (
        "0010_event_batches.sql",
        include_str!("../migrations/0010_event_batches.sql"),
    ),
    (
        "0009_event_sync.sql",
        include_str!("../migrations/0009_event_sync.sql"),
    ),
    ("0001_init.sql", MIGRATION),
    ("0002_phase2.sql", PHASE2),
    (
        "0003_alert_cooldowns.sql",
        include_str!("../migrations/0003_alert_cooldowns.sql"),
    ),
    (
        "0004_task_prewarm.sql",
        include_str!("../migrations/0004_task_prewarm.sql"),
    ),
    (
        "0005_resolver_isolation.sql",
        include_str!("../migrations/0005_resolver_isolation.sql"),
    ),
    (
        "0006_panel_controls.sql",
        include_str!("../migrations/0006_panel_controls.sql"),
    ),
    (
        "0007_run_progress.sql",
        include_str!("../migrations/0007_run_progress.sql"),
    ),
    (
        "0008_managed_files.sql",
        include_str!("../migrations/0008_managed_files.sql"),
    ),
];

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
    add!(OrganizerRunMode);
    add!(OrganizerRunStatus);
    add!(vane_organizer::enums::OrganizerExecutionStatus);
    add!(vane_organizer::enums::OrganizerExecutionEnvironment);
    add!(vane_organizer::enums::OrganizerStepStatus);
    add!(vane_organizer::enums::OrganizerControlKind);
    add!(vane_organizer::enums::OrganizerSyncStatus);
    for v in [
        vane_organizer::CleanupMode::Delete,
        vane_organizer::CleanupMode::MoveToTrashDir,
        vane_organizer::CleanupMode::Keep,
    ] {
        all.insert(v.as_str().to_owned());
    }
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
fn every_upper_snake_literal_in_every_migration_is_a_known_enum_value() {
    let known = known_wire_values();
    let mut offenders = Vec::new();
    for (file, sql) in MIGRATIONS {
        for lit in upper_literals(sql) {
            if !known.contains(&lit) {
                offenders.push(format!("{file}: '{lit}'"));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "unknown status/type literals: {offenders:#?}"
    );
    // The Phase 2 wire values are known to the enum now (0002 adds no literal
    // of its own — its columns are plain types — but the enum side must exist).
    for mode in ["INCREMENTAL", "PATH_TRIGGER"] {
        assert!(
            SyncRunMode::from_str(mode).is_ok(),
            "{mode} must be a SyncRunMode"
        );
        assert!(known.contains(mode));
    }
    assert!(
        upper_literals(PHASE2).is_empty(),
        "0002 carries no status literals"
    );
}

#[test]
fn hot_path_and_conflict_predicates_keep_exact_enum_literals() {
    use vane_db::repos::{
        media_files::RESOLVE_AUTHORIZED_SQL,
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
    assert!(RESOLVE_AUTHORIZED_SQL.contains("f.status = 'ACTIVE'"));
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
    for col in [
        "playback_cooldown_until",
        "window_snapshot",
        "incremental_watermark",
        "incremental_cron_expr",
    ] {
        assert!(
            !MIGRATION.contains(col),
            "{col} is a [0002 迁移新增] column"
        );
        assert!(PHASE2.contains(col), "{col} must arrive with 0002");
    }
    for mode in ["INCREMENTAL", "PATH_TRIGGER"] {
        assert!(!MIGRATION.contains(mode));
    }
}

#[test]
fn phase2_migration_is_purely_additive_with_the_documented_columns() {
    // Exactly four columns, each nullable or defaulted, so Phase 1 rows are
    // rewritten in place (database.md §2.2, §2.4).
    for stmt in [
        "ALTER TABLE account_quota_states\n    ADD COLUMN playback_cooldown_until TIMESTAMPTZ,\n    ADD COLUMN window_snapshot         JSONB NOT NULL DEFAULT '{}'::jsonb;",
        "ALTER TABLE sync_tasks\n    ADD COLUMN incremental_watermark  TIMESTAMPTZ,\n    ADD COLUMN incremental_cron_expr  VARCHAR(64);",
    ] {
        assert!(PHASE2.contains(stmt), "missing statement:\n{stmt}");
    }
    // Nothing destructive: judge the statements, not the comments.
    let statements: String = PHASE2
        .lines()
        .filter(|l| !l.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n")
        .to_ascii_uppercase();
    for forbidden in [
        "DROP ",
        "RENAME",
        "ALTER COLUMN",
        "CREATE TABLE",
        "DELETE FROM",
        "UPDATE ",
        "TRUNCATE",
    ] {
        assert!(
            !statements.contains(forbidden),
            "0002 must not contain {forbidden:?}"
        );
    }
    // The only `NOT NULL` is the defaulted `window_snapshot` (a bare NOT NULL
    // would force a table rewrite of existing rows).
    assert_eq!(statements.matches("NOT NULL").count(), 1);
    assert!(statements.contains("NOT NULL DEFAULT '{}'::JSONB"));
    // `ADD COLUMN` is the only shape used, four times, on exactly two tables.
    assert_eq!(statements.matches("ADD COLUMN").count(), 4);
    assert_eq!(statements.matches("ALTER TABLE").count(), 2);
    for untouched in ["MEDIA_FILES", "SYNC_RUNS", "ACCOUNTS ", "MEDIA_SERVERS"] {
        assert!(
            !statements.contains(untouched),
            "{untouched} is not altered in 0002"
        );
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

#[test]
fn resolver_isolation_migration_only_adds_defaulted_columns_and_partial_unique_index() {
    let sql = include_str!("../migrations/0005_resolver_isolation.sql");
    assert_eq!(sql.matches("ADD COLUMN").count(), 2);
    assert!(sql.contains("resolver_host VARCHAR(255)"));
    assert!(sql.contains("resolver_allow_cidrs JSONB NOT NULL DEFAULT '[]'::jsonb"));
    assert!(sql.contains("ON media_servers (resolver_host) WHERE resolver_host IS NOT NULL"));
    assert!(!sql.contains("DROP ") && !sql.contains("RENAME ") && !sql.contains("ALTER COLUMN"));
}

#[test]
fn durable_request_status_constraint_matches_the_job_states() {
    let sql = include_str!("../migrations/0023_library_requests.sql");
    let statuses = sql
        .split("CHECK (status IN (")
        .nth(1)
        .unwrap()
        .split(')')
        .next()
        .unwrap()
        .split(',')
        .map(|v| v.trim().trim_matches('\'').to_owned())
        .collect::<BTreeSet<_>>();
    let domain = vane_library::State::ALL
        .into_iter()
        .map(|state| {
            serde_json::to_value(state)
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(statuses, domain);
}

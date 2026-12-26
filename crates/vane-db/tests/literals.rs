//! Controlled SQL literals must stay in lock-step with their owning domain enums
//! (docs/database.md): every `UPPER_SNAKE` literal in the migration is a
//! known wire value, and repository SQL keeps literals only where a partial
//! index depends on them (`'ACTIVE'` hot path, `'PENDING'` conflict target) —
//! everything else binds `as_str()`.

use std::collections::BTreeSet;
use vane_cloud::enums::{AccountStatus, IpScope};
use vane_library::enums::{PendingDeleteResolution, SyncRunMode, SyncRunStatus};
use vane_media::ServerKind;

use vane_core::enums::DriverKind;
use vane_library::{enums::FileCategory, enums::FileStatus};
use vane_organizer::{enums::OrganizerRunMode, enums::OrganizerRunStatus};

const MIGRATION: &str = include_str!("../migrations/2026122302_current.sql");
const MIGRATIONS: &[(&str, &str)] = &[
    ("current", MIGRATION),
    (
        "organizer_authorization",
        include_str!("../migrations/2026122601_organizer_authorization.sql"),
    ),
    (
        "push_receipts",
        include_str!("../migrations/2026122506_push_receipts.sql"),
    ),
    (
        "prewarm_source",
        include_str!("../migrations/2026122505_prewarm_source.sql"),
    ),
    (
        "optional_archive",
        include_str!("../migrations/2026122504_optional_archive.sql"),
    ),
    (
        "organizer_rename",
        include_str!("../migrations/2026122503_organizer_rename.sql"),
    ),
    (
        "organizer_policy",
        include_str!("../migrations/2026122502_organizer_policy.sql"),
    ),
    (
        "event_sync",
        include_str!("../migrations/2026122501_event_sync.sql"),
    ),
    (
        "manual_organizer",
        include_str!("../migrations/2026122303_manual_organizer.sql"),
    ),
    (
        "organizer_cleanup",
        include_str!("../migrations/2026122304_organizer_cleanup.sql"),
    ),
    (
        "organizer_events",
        include_str!("../migrations/2026122401_organizer_events.sql"),
    ),
    (
        "event_review",
        include_str!("../migrations/2026122402_event_review.sql"),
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
    add!(vane_organizer::enums::OrganizerSyncStatus);
    for v in [
        vane_organizer::CleanupMode::Delete,
        vane_organizer::CleanupMode::MoveToTrashDir,
        vane_organizer::CleanupMode::Keep,
    ] {
        all.insert(v.as_str().to_owned());
    }
    // PostgreSQL trigger operation, rather than a persisted domain state.
    all.insert("UPDATE".into());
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
    // Current run modes remain explicit domain values.
    for mode in ["INCREMENTAL", "PATH_TRIGGER"] {
        assert!(
            SyncRunMode::from_str(mode).is_ok(),
            "{mode} must be a SyncRunMode"
        );
        assert!(known.contains(mode));
    }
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
    assert!(MIGRATION.contains(
        "ON public.pending_deletes USING btree (media_file_id) WHERE ((resolution)::text = 'PENDING'::text)"
    ));
}

#[test]
fn partial_index_predicates_use_exact_enum_spellings() {
    assert!(
        MIGRATION.contains("WHERE ((status)::text = 'ACTIVE'::text)"),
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
        MIGRATION.contains("WHERE ((resolution)::text = 'PENDING'::text)"),
        "uq_pending_deletes_active_file predicate"
    );
    assert!(
        MIGRATION.contains("DEFAULT 'GLOBAL'::character varying NOT NULL"),
        "ip_scope default literal"
    );
    assert_eq!(IpScope::Global.as_str(), "GLOBAL");
}

use std::str::FromStr as _;

#[test]
fn current_baseline_has_domain_tables_and_exact_request_states() {
    for table in [
        "accounts",
        "media_files",
        "sync_tasks",
        "library_requests",
        "organizer_executions",
        "application_settings",
        "library_observations",
        "media_refresh_intents",
        "master_key_check",
        "account_115_identities",
        "organizer_checks",
        "organizer_alerts",
    ] {
        assert!(
            MIGRATION.contains(&format!("CREATE TABLE public.{table} (")),
            "{table}"
        );
    }
    let start = MIGRATION
        .find("CREATE TABLE public.library_requests (")
        .unwrap();
    let table = MIGRATION[start..].split("\n);").next().unwrap();
    for state in vane_library::State::ALL {
        let state = serde_json::to_value(state).unwrap();
        assert!(table.contains(&format!("'{}'::text", state.as_str().unwrap())));
    }
    assert!(!MIGRATION.contains("missing_scans"));
    assert!(!MIGRATION.contains("last_missing_run_seq"));
}

//! Repositories. Every module owns one table (or a tight group) and exposes
//! typed functions over `&PgPool`; callers compose transactions where the
//! architecture demands atomicity (see `sync_runs::commit_page`).

pub mod account_auth;
pub mod accounts;
pub mod alerts;
pub mod cloud_dirs;
pub mod credential_recovery_authorizations;
pub mod credential_recovery_dispositions;
pub mod credential_recovery_journal;
pub mod media_files;
pub mod media_refresh;
pub mod media_servers;
pub mod pending_deletes;
pub mod prewarm;
pub mod sync_runs;
pub mod sync_tasks;

pub mod events;

pub mod console;
pub mod organizer;
pub mod organizer_dispositions;
pub mod organizer_executions;
pub mod organizer_recovery;
pub mod organizer_sync;
pub mod route_config;
pub mod settings;

pub mod library_cron;
pub mod library_events;
pub mod library_intent_recovery;
pub mod library_requests;
pub mod proxy_grants;

pub mod library_cleanup;
pub mod library_observations;
pub mod library_subtrees;

pub mod recovery;

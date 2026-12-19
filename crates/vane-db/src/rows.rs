//! Row structs (`sqlx::FromRow`) and Row → Domain mapping (docs/database.md).
//!
//! Tables whose rows carry ciphertext (`accounts`, `media_servers`) are mapped
//! through explicit `into_domain(&MasterKey)`; everything else is a plain
//! `TryFrom`. Every mapping passes through its owning domain's checked
//! constructor, including media instance restoration. SQL constraints provide
//! an additional guard and do not replace domain validation.
use vane_library::enums::{PendingDeleteResolution, SyncRunMode, SyncRunStatus};
use vane_media::{MediaServer, MediaServerParams};

use std::{convert::TryFrom, str::FromStr};

use sqlx::FromRow;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_cloud::{
    account::{Account, AccountParams, QuotaParams, RateLimits},
    credentials::Credentials,
};
use vane_core::{
    CoreError,
    crypto::{MasterKey, RowAad},
    entity::{InvariantError, UpstreamUrl},
    error::EnumParseError,
    ids::{AccountId, FileId, MediaFileId, MediaServerId, PlayKey, Sha1Hex, TaskId},
    path::{self, PathPolicy, RemotePath},
    secret::SecretString,
};
use vane_library::{
    entity::{MediaFile, MediaFileParams, SyncTask, SyncTaskParams},
    enums::FileCategory,
};

use crate::{
    error::{DbError, Result},
    json::{DeleteBudgetJson, path_prefix_map_from_value},
};

/// Parse a `str_enum!` value; unknown literals surface as `CoreError::Enum`.
fn parse_enum<T: FromStr<Err = EnumParseError>>(raw: &str) -> Result<T> {
    raw.parse().map_err(|e| DbError::Core(CoreError::Enum(e)))
}

fn invariant(msg: impl Into<String>) -> DbError {
    DbError::Core(CoreError::Invariant(InvariantError(msg.into())))
}

fn non_neg_u32(field: &str, v: i32) -> Result<u32> {
    u32::try_from(v).map_err(|_| invariant(format!("{field} is negative: {v}")))
}

fn non_neg_u64(field: &str, v: i64) -> Result<u64> {
    u64::try_from(v).map_err(|_| invariant(format!("{field} is negative: {v}")))
}

fn port_u16(field: &str, v: i32) -> Result<u16> {
    u16::try_from(v)
        .ok()
        .filter(|p| *p != 0)
        .ok_or_else(|| invariant(format!("{field} must be 1..=65535, got {v}")))
}

// ------------------------------------------------------------------ accounts

/// `accounts` row.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct AccountRow {
    pub id: Uuid,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub name: String,
    pub driver_kind: String,
    pub status: String,
    pub credentials_enc: Vec<u8>,
    pub token_version: i64,
    pub refresh_token_expires_at: OffsetDateTime,
    pub ip_scope: String,
    pub quota_config: serde_json::Value,
    pub quota_revision: i64,
}

impl AccountRow {
    /// Raw parameters for display and edits. Runtime callers use `limits`.
    pub fn quota_params(&self) -> Result<QuotaParams> {
        crate::json::quota_params(&self.quota_config)
    }

    pub fn limits(&self) -> Result<RateLimits> {
        Ok(RateLimits::from_params(self.quota_params()?)?)
    }

    pub fn quota_revision(&self) -> Result<vane_cloud::quota::PolicyRevision> {
        u64::try_from(self.quota_revision)
            .ok()
            .and_then(|v| vane_cloud::quota::PolicyRevision::new(v).ok())
            .ok_or_else(|| DbError::invariant("accounts.quota_revision is invalid"))
    }
    /// Decrypt the credential envelope and rebuild the domain account.
    pub fn into_domain(self, key: &MasterKey) -> Result<Account> {
        let quota_revision = self.quota_revision()?;
        let id = AccountId::from_uuid(self.id);
        let plain = key.open(&self.credentials_enc, &RowAad::Account(id))?;
        let credentials = vane_cloud::credentials::StoredCredentials::new(
            Credentials::from_envelope_plaintext(&plain)?,
            self.token_version(),
        )?
        .into_credentials();
        let limits = self.limits()?;
        Ok(Account::rehydrate(AccountParams {
            id,
            name: self.name,
            driver_kind: parse_enum(&self.driver_kind)?,
            status: parse_enum(&self.status)?,
            ip_scope: parse_enum(&self.ip_scope)?,
            limits,
            quota_revision,
            credentials,
        })?)
    }

    /// Optimistic-lock version stored alongside the credentials.
    #[must_use]
    pub fn token_version(&self) -> u64 {
        u64::try_from(self.token_version).unwrap_or(0)
    }
}

/// Seal credentials for an account row (AAD = `accounts.id`).
pub fn seal_credentials(
    key: &MasterKey,
    account_id: AccountId,
    credentials: &Credentials,
) -> Result<Vec<u8>> {
    Ok(key.seal(
        &credentials.to_envelope_plaintext()?,
        &RowAad::Account(account_id),
    )?)
}

// -------------------------------------------------------- account_quota_states

/// `account_quota_states` row. The three cooldown columns are written by
/// separate single-column UPSERTs (`accounts::set_*_cooldown`) so one channel
/// can never wipe another's cooldown.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct AccountQuotaStateRow {
    pub account_id: Uuid,
    pub sync_cooldown_until: Option<OffsetDateTime>,
    pub refresh_cooldown_until: Option<OffsetDateTime>,
    /// `PlaybackBreaker` cooldown (`[0002 迁移新增]`).
    pub playback_cooldown_until: Option<OffsetDateTime>,
    /// QPM/QPH + daily-traffic window snapshot (`[0002 迁移新增]`, `{}` when
    /// never written).
    pub window_snapshot: serde_json::Value,
}

// -------------------------------------------------------------- media_servers

/// `media_servers` row.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct MediaServerRow {
    pub id: Uuid,
    pub name: String,
    pub server_kind: String,
    pub upstream_url: String,
    pub api_key_enc: Vec<u8>,
    pub route_host: Option<String>,
    pub resolver_host: Option<String>,
    pub resolver_allow_cidrs: serde_json::Value,
    pub listen_port: Option<i32>,
    pub path_prefix_map: serde_json::Value,
    pub enabled: bool,
}

impl MediaServerRow {
    /// Decrypt the API key and rebuild the domain media server.
    pub fn into_domain(self, key: &MasterKey) -> Result<MediaServer> {
        let id = MediaServerId::from_uuid(self.id);
        let plain = key.open(&self.api_key_enc, &RowAad::MediaServer(id))?;
        let api_key = String::from_utf8(plain)
            .map_err(|_| invariant("media_servers.api_key_enc is not UTF-8"))?;
        let listen_port = self
            .listen_port
            .map(|p| port_u16("media_servers.listen_port", p))
            .transpose()?;
        Ok(MediaServer::rehydrate(MediaServerParams {
            id,
            name: self.name,
            server_kind: parse_enum(&self.server_kind)?,
            upstream_url: UpstreamUrl::new(&self.upstream_url)?,
            api_key: SecretString::new(api_key),
            route_host: self.route_host,
            resolver_host: self.resolver_host,
            resolver_allow_cidrs: serde_json::from_value(self.resolver_allow_cidrs)
                .map_err(|_| invariant("invalid media_servers.resolver_allow_cidrs"))?,
            listen_port,
            path_prefix_map: path_prefix_map_from_value(&self.path_prefix_map)?,
            enabled: self.enabled,
        })?)
    }

    /// Seal an API key for a media-server row (AAD = `media_servers.id`).
    pub fn seal_api_key(
        key: &MasterKey,
        id: MediaServerId,
        api_key: &SecretString,
    ) -> Result<Vec<u8>> {
        Ok(key.seal(api_key.expose().as_bytes(), &RowAad::MediaServer(id))?)
    }
}

// ---------------------------------------------------------------- sync_tasks

/// `sync_tasks` row. `last_run_seq` and `incremental_watermark` are runtime
/// counters the engine advances through dedicated statements — they never pass
/// through [`SyncTaskParams`].
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct SyncTaskRow {
    pub source_task_id: Option<Uuid>,
    pub retired_at: Option<OffsetDateTime>,
    pub id: Uuid,
    pub name: String,
    pub account_id: Uuid,
    pub remote_root_id: String,
    pub remote_root_path: String,
    pub local_root: String,
    pub local_root_dev: Option<String>,
    pub local_root_ino: Option<String>,
    pub last_run_seq: i64,
    pub delete_budget_config: serde_json::Value,
    pub soft_delete_scans: i32,
    pub max_component_bytes: i32,
    pub fsync_files: bool,
    pub sync_options: serde_json::Value,
    pub enabled: bool,
    /// Newest user_utime seen by a finished incremental run.
    pub incremental_watermark: Option<OffsetDateTime>,
    pub incremental_cron_expr: Option<String>,
}

impl TryFrom<SyncTaskRow> for SyncTask {
    type Error = DbError;
    fn try_from(r: SyncTaskRow) -> Result<Self> {
        crate::repos::sync_tasks::decode_identity(
            r.local_root_dev.as_deref(),
            r.local_root_ino.as_deref(),
        )?;
        let budget: DeleteBudgetJson = serde_json::from_value(r.delete_budget_config)?;
        Ok(SyncTask::restore_lifecycle(
            SyncTaskParams {
                id: TaskId::from_uuid(r.id),
                name: r.name,
                account_id: AccountId::from_uuid(r.account_id),
                remote_root_id: FileId::new(&r.remote_root_id)?,
                remote_root_path: RemotePath::new(&r.remote_root_path)?,
                local_root: path::normalize_local_root(&r.local_root)?,
                delete_budget: budget.to_budget()?,
                soft_delete_scans: non_neg_u32(
                    "sync_tasks.soft_delete_scans",
                    r.soft_delete_scans,
                )?,
                path_policy: PathPolicy::new(non_neg_u32(
                    "sync_tasks.max_component_bytes",
                    r.max_component_bytes,
                )? as usize)?,
                fsync_files: r.fsync_files,
                sync_options: vane_library::sync_options::SyncOptions::new(
                    serde_json::from_value(r.sync_options)?,
                )?,
                incremental_cron_expr: r.incremental_cron_expr,
                enabled: r.enabled,
            },
            r.retired_at,
        )?)
    }
}

/// `task_media_servers` row.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct TaskMediaServerRow {
    pub task_id: Uuid,
    pub media_server_id: Uuid,
    pub library_id: Option<String>,
}

// ---------------------------------------------------------------- cloud_dirs

/// `cloud_dirs` row.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct CloudDirRow {
    pub id: Uuid,
    pub task_id: Uuid,
    pub dir_id: String,
    pub parent_dir_id: Option<String>,
    pub remote_rel_path: String,
    pub remote_mtime: Option<OffsetDateTime>,
    pub last_seen_run_seq: i64,
}

/// A directory to upsert into `cloud_dirs` (UNNEST batch input).
#[derive(Debug, Clone, PartialEq)]
pub struct CloudDirRecord {
    /// Netdisk directory id.
    pub dir_id: String,
    /// Parent directory id (`None` for the task root).
    pub parent_dir_id: Option<String>,
    /// Path relative to the task's remote root.
    pub remote_rel_path: String,
    /// Remote mtime, if reported.
    pub remote_mtime: Option<OffsetDateTime>,
}

// ---------------------------------------------------------------- media_files

/// `media_files` row.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct MediaFileRow {
    pub id: Uuid,
    pub task_id: Uuid,
    pub account_id: Uuid,
    pub driver_kind: String,
    pub file_id: String,
    pub play_key: Option<String>,
    pub file_category: String,
    pub remote_rel_path: String,
    pub local_rel_path: Option<String>,
    pub pending_target_path: Option<String>,
    pub size_bytes: i64,
    pub sha1: Option<String>,
    pub remote_mtime: Option<OffsetDateTime>,
    pub status: String,
    pub row_version: i64,
    pub delete_protected: bool,
    pub last_seen_run_seq: i64,
    pub last_seen_at: OffsetDateTime,
}

impl TryFrom<MediaFileRow> for MediaFile {
    type Error = DbError;
    fn try_from(r: MediaFileRow) -> Result<Self> {
        Ok(MediaFile::rehydrate(MediaFileParams {
            id: MediaFileId::from_uuid(r.id),
            task_id: TaskId::from_uuid(r.task_id),
            account_id: AccountId::from_uuid(r.account_id),
            driver_kind: parse_enum(&r.driver_kind)?,
            file_id: FileId::new(&r.file_id)?,
            play_key: r.play_key.as_deref().map(PlayKey::new).transpose()?,
            category: parse_enum(&r.file_category)?,
            remote_rel_path: r.remote_rel_path,
            local_rel_path: r.local_rel_path,
            pending_target_path: r.pending_target_path,
            size_bytes: non_neg_u64("media_files.size_bytes", r.size_bytes)?,
            sha1: r.sha1.as_deref().map(Sha1Hex::new).transpose()?,
            remote_mtime: r.remote_mtime,
            status: parse_enum(&r.status)?,
            row_version: non_neg_u64("media_files.row_version", r.row_version)?,
            delete_protected: r.delete_protected,
            last_seen_run_seq: non_neg_u64("media_files.last_seen_run_seq", r.last_seen_run_seq)?,
            last_seen_at: r.last_seen_at,
        })?)
    }
}

/// One playback hot-path hit (docs/database.md). The caller applies the
/// fail-closed rule via [`fail_closed_select`].
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct ResolveHit {
    pub id: Uuid,
    pub account_id: Uuid,
    pub task_id: Uuid,
    pub file_category: String,
    pub size_bytes: i64,
}

/// Outcome of applying the cross-account fail-closed rule.
#[derive(Debug, Clone, PartialEq)]
pub enum ResolveOutcome {
    /// Exactly one account owns the key.
    Single(ResolveHit),
    /// No active row.
    NotFound,
    /// Two or more accounts own the same `play_key` — never guess.
    Ambiguous {
        /// Distinct owners found.
        accounts: Vec<Uuid>,
    },
}

/// Apply the §3.2 judgement to a candidate list: `0` rows → `NotFound`; rows
/// from one account → `Single`; rows spanning several accounts → `Ambiguous`.
#[must_use]
pub fn fail_closed_select(mut hits: Vec<ResolveHit>) -> ResolveOutcome {
    let mut accounts: Vec<Uuid> = hits.iter().map(|h| h.account_id).collect();
    accounts.sort_unstable();
    accounts.dedup();
    match accounts.len() {
        0 => ResolveOutcome::NotFound,
        1 => ResolveOutcome::Single(hits.remove(0)),
        _ => ResolveOutcome::Ambiguous { accounts },
    }
}

/// A staged BFS page item (`sync_run_items`), batched with UNNEST.
#[derive(Debug, Clone, PartialEq)]
pub struct StagedItem {
    /// Netdisk file id.
    pub file_id: String,
    /// Play key, when the driver reports one.
    pub play_key: Option<String>,
    /// Category.
    pub file_category: FileCategory,
    /// Path relative to the task's remote root.
    pub remote_rel_path: String,
    /// Size in bytes.
    pub size_bytes: u64,
    /// Remote SHA-1, if known.
    pub sha1: Option<String>,
    /// Remote mtime, if reported.
    pub remote_mtime: Option<OffsetDateTime>,
}

/// `sync_run_items` row.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct SyncRunItemRow {
    pub file_id: String,
    pub play_key: Option<String>,
    pub file_category: String,
    pub remote_rel_path: String,
    pub size_bytes: i64,
    pub sha1: Option<String>,
    pub remote_mtime: Option<OffsetDateTime>,
}

// ----------------------------------------------------------------- sync_runs

/// `sync_runs` row.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct SyncRunRow {
    pub scope_kind: String,
    #[sqlx(default)]
    pub requested_target_id: Option<String>,
    pub scope_path: Option<String>,
    pub progress: serde_json::Value,
    pub cancel_requested: bool,
    pub id: Uuid,
    pub task_id: Uuid,
    pub run_seq: i64,
    pub mode: String,
    pub status: String,
    pub failed_dirs: i32,
    pub baseline_video_count: i32,
    pub baseline_meta_count: i32,
    pub bfs_checkpoint: Option<serde_json::Value>,
    pub stats: serde_json::Value,
    pub error_summary: Option<String>,
    pub started_at: OffsetDateTime,
    pub finished_at: Option<OffsetDateTime>,
}

impl SyncRunRow {
    pub fn library_evidence(&self) -> Result<vane_library::execution::RunEvidence<'_>> {
        Ok(vane_library::execution::RunEvidence {
            id: self.id,
            task: self.task_id,
            mode: self.mode()?,
            status: self.status()?,
            scope: self.library_scope()?,
            relative_path: self.scope_path.as_deref(),
            directory_id: self.requested_target_id.as_deref(),
            checkpoint: self.bfs_checkpoint.as_ref(),
            finished: self.finished_at.is_some(),
        })
    }

    /// Explicit library scope, independent of cursor and execution mode.
    pub fn library_scope(&self) -> Result<vane_library::Scope> {
        serde_json::from_value(serde_json::Value::String(self.scope_kind.clone()))
            .map_err(Into::into)
    }
    /// Parsed run status (fails loudly on an unknown literal).
    pub fn status(&self) -> Result<SyncRunStatus> {
        parse_enum(&self.status)
    }

    /// Parsed run mode.
    pub fn mode(&self) -> Result<SyncRunMode> {
        parse_enum(&self.mode)
    }

    /// `run_seq` as an unsigned monotonic counter.
    #[must_use]
    pub fn seq(&self) -> u64 {
        u64::try_from(self.run_seq).unwrap_or(0)
    }
}

// ----------------------------------------------------------- pending_deletes

/// `pending_deletes` row.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct PendingDeleteRow {
    pub id: Uuid,
    pub task_id: Uuid,
    pub sync_run_id: Uuid,
    pub sync_run_seq: i64,
    pub media_file_id: Uuid,
    pub expected_row_version: i64,
    pub file_id: String,
    pub file_category: String,
    pub local_root_snapshot: String,
    pub local_rel_path: String,
    pub resolution: String,
    pub resolved_at: Option<OffsetDateTime>,
}

impl PendingDeleteRow {
    /// Parsed resolution.
    pub fn resolution(&self) -> Result<PendingDeleteResolution> {
        parse_enum(&self.resolution)
    }
}

impl From<vane_library::traversal_rules::DirectoryRecord> for CloudDirRecord {
    fn from(row: vane_library::traversal_rules::DirectoryRecord) -> Self {
        Self {
            dir_id: row.dir_id,
            parent_dir_id: row.parent_dir_id,
            remote_rel_path: row.remote_rel_path,
            remote_mtime: row.remote_mtime,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_task_restoration_rejects_invalid_options_and_retired_enablement() {
        let row = SyncTaskRow {
            source_task_id: None,
            retired_at: None,
            id: Uuid::now_v7(),
            name: "fixture-library".into(),
            account_id: Uuid::now_v7(),
            remote_root_id: "0".into(),
            remote_root_path: "/".into(),
            local_root: "/fixture-library".into(),
            local_root_dev: None,
            local_root_ino: None,
            last_run_seq: 8,
            delete_budget_config: serde_json::json!({}),
            soft_delete_scans: 2,
            max_component_bytes: 240,
            fsync_files: false,
            sync_options: serde_json::json!({}),
            enabled: true,
            incremental_watermark: Some(OffsetDateTime::UNIX_EPOCH),
            incremental_cron_expr: None,
        };
        let restored = SyncTask::try_from(row.clone()).unwrap();
        assert_eq!(restored.id().as_uuid(), row.id);
        assert_eq!(restored.local_root().as_str(), row.local_root);
        let mut invalid = row.clone();
        invalid.sync_options = serde_json::json!({"min_video_bytes": 1_099_511_627_777_u64});
        assert!(matches!(
            SyncTask::try_from(invalid),
            Err(DbError::LibraryInvariant(_))
        ));
        let mut invalid = row.clone();
        invalid.retired_at = Some(OffsetDateTime::UNIX_EPOCH);
        assert!(matches!(
            SyncTask::try_from(invalid),
            Err(DbError::LibraryInvariant(_))
        ));
        let mut invalid = row;
        invalid.delete_budget_config =
            serde_json::json!({"video": {"min_count": 51, "max_count": 50}});
        assert!(matches!(
            SyncTask::try_from(invalid),
            Err(DbError::LibraryInvariant(_))
        ));
    }

    #[test]
    fn managed_file_restoration_preserves_intents_and_rejects_invalid_state_paths() {
        let row = MediaFileRow {
            id: Uuid::now_v7(),
            task_id: Uuid::now_v7(),
            account_id: Uuid::now_v7(),
            driver_kind: "115".into(),
            file_id: "2323423573680609857".into(),
            play_key: Some("fixture-key".into()),
            file_category: "VIDEO".into(),
            remote_rel_path: "movie.mkv".into(),
            local_rel_path: Some("movie.strm".into()),
            pending_target_path: Some("renamed.strm".into()),
            size_bytes: 100,
            sha1: None,
            remote_mtime: None,
            status: "MOVING".into(),
            row_version: 7,
            delete_protected: true,
            last_seen_run_seq: 5,
            last_seen_at: OffsetDateTime::UNIX_EPOCH,
        };
        let restored = MediaFile::try_from(row.clone()).unwrap();
        assert_eq!(restored.id().as_uuid(), row.id);
        assert_eq!(restored.status(), vane_library::enums::FileStatus::Moving);
        assert_eq!(restored.row_version(), 7);
        assert_eq!(restored.pending_target_path(), Some("renamed.strm"));
        assert!(restored.delete_protected());
        let mut invalid = row.clone();
        invalid.pending_target_path = None;
        assert!(matches!(
            MediaFile::try_from(invalid),
            Err(DbError::LibraryInvariant(_))
        ));
        let mut invalid = row.clone();
        invalid.status = "ACTIVE".into();
        assert!(matches!(
            MediaFile::try_from(invalid),
            Err(DbError::LibraryInvariant(_))
        ));
        let mut invalid = row;
        invalid.local_rel_path = Some("../foreign.strm".into());
        assert!(MediaFile::try_from(invalid).is_err());
    }

    #[test]
    fn account_restoration_checks_credential_and_quota_versions_through_cloud() {
        let now = OffsetDateTime::now_utc();
        let credentials = Credentials::new(
            SecretString::new("fixture-access"),
            SecretString::new("fixture-refresh"),
            now + time::Duration::hours(1),
            now + time::Duration::days(365),
        )
        .unwrap();
        let account = Account::register(
            "fixture-account",
            vane_core::enums::DriverKind::Open115,
            credentials.clone(),
        )
        .unwrap();
        let key = MasterKey::from_high_entropy([41; 32]);
        let row = AccountRow {
            id: account.id().as_uuid(),
            created_at: now,
            updated_at: now,
            name: account.name().to_owned(),
            driver_kind: account.driver_kind().as_str().to_owned(),
            status: account.status().as_str().to_owned(),
            credentials_enc: seal_credentials(&key, account.id(), &credentials).unwrap(),
            token_version: 3,
            refresh_token_expires_at: credentials.refresh_token_expires_at(),
            ip_scope: account.ip_scope().as_str().to_owned(),
            quota_config: account.limits().to_json().unwrap(),
            quota_revision: 7,
        };
        let restored = row.clone().into_domain(&key).unwrap();
        assert_eq!(restored.quota_revision().get(), 7);
        assert_eq!(restored.credentials(), &credentials);
        let mut bad = row.clone();
        bad.token_version = 0;
        assert!(matches!(
            bad.into_domain(&key),
            Err(DbError::CredentialSnapshot(
                vane_cloud::credentials::CredentialStoreError::InvalidVersion(0)
            ))
        ));
        let mut bad = row.clone();
        bad.quota_revision = 0;
        assert!(bad.into_domain(&key).is_err());
        let mut bad = row;
        bad.quota_config = serde_json::json!({"qpm":0});
        assert!(matches!(
            bad.into_domain(&key),
            Err(DbError::AccountInvariant(_))
        ));
    }

    #[test]
    fn fail_closed_select_matches_database_doc() {
        let a = Uuid::now_v7();
        let b = Uuid::now_v7();
        let t = Uuid::now_v7();
        let hit = |account: Uuid| ResolveHit {
            id: Uuid::now_v7(),
            account_id: account,
            task_id: t,
            file_category: "VIDEO".into(),
            size_bytes: 1,
        };
        assert_eq!(fail_closed_select(vec![]), ResolveOutcome::NotFound);
        let one = hit(a);
        let id = one.id;
        assert_eq!(
            fail_closed_select(vec![one]),
            ResolveOutcome::Single(ResolveHit {
                id,
                account_id: a,
                task_id: t,
                file_category: "VIDEO".into(),
                size_bytes: 1
            })
        );
        // two tasks, same account → still single (same physical file)
        assert!(matches!(
            fail_closed_select(vec![hit(a), hit(a)]),
            ResolveOutcome::Single(_)
        ));
        // two accounts → ambiguous, never ordered/guessed
        let mut owners = vec![b, a];
        owners.sort_unstable();
        assert_eq!(
            fail_closed_select(vec![hit(a), hit(b), hit(a)]),
            ResolveOutcome::Ambiguous { accounts: owners }
        );
    }

    #[test]
    fn enum_parse_errors_carry_the_literal() {
        let err = parse_enum::<SyncRunStatus>("RUNNING!").unwrap_err();
        assert!(err.to_string().contains("RUNNING!"));
        assert!(matches!(err, DbError::Core(CoreError::Enum(_))));
        let err = port_u16("p", 0).unwrap_err();
        assert!(err.to_string().contains("1..=65535"));
    }
}

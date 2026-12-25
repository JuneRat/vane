//! Short PostgreSQL transactions implement media command and managed-video ports.
use crate::{
    repos::{media_files, prewarm, sync_tasks},
    rows::MediaServerRow,
};
use async_trait::async_trait;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;
use vane_cloud::enums::AccountStatus;
use vane_core::{crypto::MasterKey, ids::TaskId, strm::PlayRef};
use vane_library::entity::SyncTask;
use vane_media::{
    prewarm::{
        CommandError, ManagedVideo, ManagedVideoStore, ManualRequest, PrewarmCommandStore,
        PrewarmSnapshot, PrewarmWorkStore, Progress, RunSnapshot, Target, TargetDisposition,
        VideoStoreError, WorkMode, WorkStoreError,
    },
    refresh::BoundLibrary,
};

pub struct PgPrewarmStore {
    pool: PgPool,
    key: Arc<MasterKey>,
}
impl PgPrewarmStore {
    pub fn new(pool: PgPool, key: Arc<MasterKey>) -> Self {
        Self { pool, key }
    }
}

impl prewarm::Record {
    pub fn snapshot(&self) -> Result<PrewarmSnapshot, CommandError> {
        PrewarmSnapshot::new(
            TaskId::from_uuid(self.task_id),
            self.generation,
            self.policy().map_err(|_| CommandError::InvalidState)?,
            self.progress().map_err(|_| CommandError::InvalidState)?,
            self.manual_requested,
            self.auto_next_at,
        )
    }
    fn run_snapshot(&self) -> Result<RunSnapshot, WorkStoreError> {
        Ok(RunSnapshot::new(
            self.snapshot().map_err(|_| WorkStoreError)?,
            self.auto_new,
            self.next_run_at,
        ))
    }
}

// Both polling and per-task selection use the same current eligibility/deadlines.
const ELIGIBLE_WORK: &str = "SELECT p.task_id,p.generation,0 AS mode,GREATEST(p.next_run_at,p.auto_next_at) AS due_at
    FROM task_prewarm p JOIN sync_tasks t ON t.id=p.task_id JOIN accounts a ON a.id=t.account_id
    WHERE (p.enabled OR p.manual_requested) AND t.enabled AND a.status=$3
    AND p.next_run_at<=NOW() AND (p.auto_next_at IS NULL OR p.auto_next_at<=NOW())
    UNION ALL
    SELECT p.task_id,p.generation,1 AS mode,MIN(GREATEST(q.next_attempt_at,q.ready_at,p.auto_next_at)) AS due_at
    FROM task_prewarm p JOIN prewarm_targets q ON q.task_id=p.task_id
    JOIN media_servers s ON s.id=q.media_server_id AND s.enabled
    JOIN sync_tasks t ON t.id=p.task_id JOIN accounts a ON a.id=t.account_id
    WHERE p.auto_new AND t.enabled AND a.status=$3
    AND q.next_attempt_at<=NOW() AND (q.ready_at IS NULL OR q.ready_at<=NOW())
    AND (p.auto_next_at IS NULL OR p.auto_next_at<=NOW()) GROUP BY p.task_id,p.generation";

#[async_trait]
impl PrewarmWorkStore for PgPrewarmStore {
    async fn candidates(
        &self,
        limit: usize,
        excluded: &[TaskId],
    ) -> Result<Vec<TaskId>, WorkStoreError> {
        let ids: Vec<Uuid> = sqlx::query_scalar(&format!("WITH work AS ({ELIGIBLE_WORK}) SELECT task_id FROM work
            WHERE NOT(task_id=ANY($1::uuid[])) GROUP BY task_id ORDER BY MIN(due_at),task_id LIMIT $2"))
            .bind(excluded.iter().map(|id|id.as_uuid()).collect::<Vec<_>>()).bind(limit.min(16) as i64).bind(AccountStatus::Active.as_str())
            .fetch_all(&self.pool).await.map_err(|_|WorkStoreError)?;
        Ok(ids.into_iter().map(TaskId::from_uuid).collect())
    }
    async fn mode(&self, run: &RunSnapshot) -> Result<Option<WorkMode>, WorkStoreError> {
        let mode: Option<i32> = sqlx::query_scalar(&format!(
            "WITH work AS ({ELIGIBLE_WORK}) SELECT mode FROM work
            WHERE task_id=$1 AND generation=$2 ORDER BY due_at,mode LIMIT 1"
        ))
        .bind(run.task().as_uuid())
        .bind(run.generation())
        .bind(AccountStatus::Active.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| WorkStoreError)?;
        match mode {
            Some(0) => Ok(Some(WorkMode::Scheduled)),
            Some(1) => Ok(Some(WorkMode::Automatic)),
            None => Ok(None),
            _ => Err(WorkStoreError),
        }
    }
    async fn load(&self, task: TaskId) -> Result<Option<RunSnapshot>, WorkStoreError> {
        prewarm::get(&self.pool, task)
            .await
            .map_err(|_| WorkStoreError)?
            .map(|row| row.run_snapshot())
            .transpose()
    }
    async fn task(&self, task: TaskId) -> Result<Option<SyncTask>, WorkStoreError> {
        sync_tasks::get(&self.pool, task)
            .await
            .map_err(|_| WorkStoreError)
    }
    async fn binding(
        &self,
        task: TaskId,
        server: vane_core::ids::MediaServerId,
    ) -> Result<Option<BoundLibrary>, WorkStoreError> {
        let row: Option<BindingRow> = sqlx::query_as("SELECT s.*,b.library_id FROM media_servers s JOIN task_media_servers b ON b.media_server_id=s.id WHERE b.task_id=$1 AND s.id=$2")
            .bind(task.as_uuid()).bind(server.as_uuid()).fetch_optional(&self.pool).await.map_err(|_|WorkStoreError)?;
        row.map(|row| {
            BoundLibrary::new(
                row.server
                    .into_domain(&self.key)
                    .map_err(|_| WorkStoreError)?,
                row.library_id,
            )
            .map_err(|_| WorkStoreError)
        })
        .transpose()
    }
    async fn page_targets(
        &self,
        first: &Target,
    ) -> Result<Vec<(Target, vane_library::entity::MediaFile)>, WorkStoreError> {
        #[derive(sqlx::FromRow)]
        struct Row {
            #[sqlx(flatten)]
            file: crate::rows::MediaFileRow,
            attempts: i32,
            source_version: Option<i64>,
        }
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT f.*,q.attempts,q.source_version FROM prewarm_targets q
            JOIN media_files f ON f.id=q.media_file_id AND f.task_id=q.task_id
            WHERE q.task_id=$1 AND q.media_server_id=$2 AND q.discovery_offset=$3
            AND q.ready_at<=NOW() AND q.next_attempt_at<=NOW()
            ORDER BY q.created_at,q.media_file_id LIMIT 100",
        )
        .bind(first.task().as_uuid())
        .bind(first.server().as_uuid())
        .bind(i32::try_from(first.offset()).map_err(|_| WorkStoreError)?)
        .fetch_all(&self.pool)
        .await
        .map_err(|_| WorkStoreError)?;
        rows.into_iter()
            .map(|row| {
                let file = vane_library::entity::MediaFile::try_from(row.file)
                    .map_err(|_| WorkStoreError)?;
                let target = Target::new(
                    first.task(),
                    file.id(),
                    first.server(),
                    first.offset(),
                    u32::try_from(row.attempts).map_err(|_| WorkStoreError)?,
                )?
                .with_source_version(row.source_version)?;
                Ok((target, file))
            })
            .collect()
    }
    async fn skip_complete(
        &self,
        run: &RunSnapshot,
        first: &Target,
        videos: &[ManagedVideo],
    ) -> Result<(), WorkStoreError> {
        let versions = videos
            .iter()
            .map(|v| i64::try_from(v.version()).map_err(|_| WorkStoreError))
            .collect::<Result<Vec<_>, _>>()?;
        // Count only rows removed under the same policy and inventory version.
        sqlx::query("WITH policy AS (
            SELECT task_id FROM task_prewarm WHERE task_id=$1 AND generation=$2 AND auto_new FOR UPDATE
        ), done AS (
            DELETE FROM prewarm_targets q USING policy p,media_files f,unnest($4::uuid[],$5::bigint[]) v(id,version)
            WHERE q.task_id=p.task_id AND q.media_server_id=$3 AND q.media_file_id=v.id
              AND f.id=v.id AND f.task_id=q.task_id AND f.row_version=v.version
              AND q.source_version IS NULL AND q.discovery_offset=$6 AND q.ready_at<=NOW() AND q.next_attempt_at<=NOW()
            RETURNING q.task_id
        ) UPDATE task_prewarm SET state=jsonb_set(state,'{automatic}',
            COALESCE(state->'automatic','{}'::jsonb) || jsonb_build_object('skipped',
            COALESCE((state->'automatic'->>'skipped')::bigint,0)+(SELECT COUNT(*) FROM done)))
            WHERE task_id=$1 AND generation=$2 AND EXISTS(SELECT 1 FROM done)")
            .bind(run.task().as_uuid()).bind(run.generation()).bind(first.server().as_uuid())
            .bind(videos.iter().map(|v|v.id().as_uuid()).collect::<Vec<_>>()).bind(versions)
            .bind(i32::try_from(first.offset()).map_err(|_|WorkStoreError)?)
            .execute(&self.pool).await.map_err(|_|WorkStoreError)?;
        Ok(())
    }
    async fn advance_page(
        &self,
        run: &RunSnapshot,
        first: &Target,
        files: &[vane_core::ids::MediaFileId],
        offset: u32,
    ) -> Result<(), WorkStoreError> {
        sqlx::query("UPDATE prewarm_targets q SET discovery_offset=$5,next_attempt_at=NOW()+interval '2 seconds'
            WHERE q.task_id=$1 AND q.media_server_id=$2 AND q.media_file_id=ANY($3)
            AND q.discovery_offset=$4 AND q.ready_at<=NOW() AND q.next_attempt_at<=NOW()
            AND EXISTS(SELECT 1 FROM task_prewarm p WHERE p.task_id=q.task_id AND p.generation=$6 AND p.auto_new)")
            .bind(run.task().as_uuid()).bind(first.server().as_uuid())
            .bind(files.iter().map(|id|id.as_uuid()).collect::<Vec<_>>())
            .bind(i32::try_from(first.offset()).map_err(|_|WorkStoreError)?)
            .bind(i32::try_from(offset).map_err(|_|WorkStoreError)?)
            .bind(run.generation()).execute(&self.pool).await.map_err(|_|WorkStoreError)?;
        Ok(())
    }
    async fn next_target(&self, task: TaskId) -> Result<Option<Target>, WorkStoreError> {
        prewarm::next_target(&self.pool, task)
            .await
            .map_err(|_| WorkStoreError)?
            .map(|row| {
                Target::new(
                    TaskId::from_uuid(row.task_id),
                    vane_core::ids::MediaFileId::from_uuid(row.media_file_id),
                    vane_core::ids::MediaServerId::from_uuid(row.media_server_id),
                    u32::try_from(row.discovery_offset).map_err(|_| WorkStoreError)?,
                    u32::try_from(row.attempts).map_err(|_| WorkStoreError)?,
                )?
                .with_source_version(row.source_version)
            })
            .transpose()
    }
    async fn save(
        &self,
        run: &RunSnapshot,
        next: time::OffsetDateTime,
        progress: &Progress,
    ) -> Result<bool, WorkStoreError> {
        prewarm::save_fenced(
            &self.pool,
            run.task().as_uuid(),
            run.generation(),
            Some(next),
            progress,
        )
        .await
        .map_err(|_| WorkStoreError)
    }
    async fn pace(
        &self,
        run: &RunSnapshot,
        next: time::OffsetDateTime,
        mode: WorkMode,
    ) -> Result<bool, WorkStoreError> {
        prewarm::pace_fenced(
            &self.pool,
            run.task().as_uuid(),
            run.generation(),
            next,
            mode == WorkMode::Automatic,
        )
        .await
        .map_err(|_| WorkStoreError)
    }
    async fn settle(
        &self,
        run: &RunSnapshot,
        target: &Target,
        disposition: TargetDisposition,
    ) -> Result<bool, WorkStoreError> {
        let row = prewarm::Target {
            task_id: target.task().as_uuid(),
            media_file_id: target.file().as_uuid(),
            media_server_id: target.server().as_uuid(),
            discovery_offset: i32::try_from(target.offset()).map_err(|_| WorkStoreError)?,
            source_version: target.source_version(),
            attempts: i32::try_from(target.attempts()).map_err(|_| WorkStoreError)?,
        };
        match disposition {
            TargetDisposition::AwaitSource => {
                prewarm::await_source(&self.pool, run.task().as_uuid(), run.generation(), &row)
                    .await
            }
            TargetDisposition::Failed => {
                prewarm::fail_target_fenced(
                    &self.pool,
                    run.task().as_uuid(),
                    run.generation(),
                    &row,
                )
                .await
            }
            TargetDisposition::Finish | TargetDisposition::Warmed => {
                prewarm::finish_target_fenced(
                    &self.pool,
                    run.task().as_uuid(),
                    run.generation(),
                    &row,
                    matches!(disposition, TargetDisposition::Warmed),
                )
                .await
            }
            TargetDisposition::Defer { offset, failed } => {
                prewarm::defer_target_fenced(
                    &self.pool,
                    run.task().as_uuid(),
                    run.generation(),
                    &row,
                    i32::try_from(offset).map_err(|_| WorkStoreError)?,
                    failed,
                )
                .await
            }
        }
        .map_err(|_| WorkStoreError)
    }
    async fn defer_refresh(&self, run: &RunSnapshot) -> Result<bool, WorkStoreError> {
        // Park waiting rows until a receipt releases them. Only schedule a
        // fallback when neither a pending nor an already covered POST exists.
        sqlx::query_scalar("WITH waiting AS (
            UPDATE prewarm_targets q SET next_attempt_at=NOW()+interval '5 minutes'
            WHERE q.task_id=$1 AND q.ready_at IS NULL AND q.next_attempt_at<=NOW()
            AND EXISTS(SELECT 1 FROM media_servers s WHERE s.id=q.media_server_id AND s.enabled)
            AND EXISTS(SELECT 1 FROM task_prewarm p WHERE p.task_id=q.task_id AND p.generation=$2 AND p.auto_new)
            RETURNING q.task_id,q.media_server_id,q.created_at)
            SELECT EXISTS(SELECT FROM waiting w LEFT JOIN media_refresh_intents r
              ON r.task_id=w.task_id AND r.media_server_id=w.media_server_id
              WHERE r.id IS NULL OR (r.generation=r.settled_generation AND r.sending_generation IS NULL
              AND (r.covered_before IS NULL OR w.created_at>r.covered_before)))")
            .bind(run.task().as_uuid()).bind(run.generation()).fetch_one(&self.pool).await.map_err(|_|WorkStoreError)
    }
}

#[derive(sqlx::FromRow)]
struct BindingRow {
    #[sqlx(flatten)]
    server: MediaServerRow,
    library_id: Option<String>,
}

#[async_trait]
impl PrewarmCommandStore for PgPrewarmStore {
    async fn snapshot(&self, task: TaskId) -> Result<Option<PrewarmSnapshot>, CommandError> {
        prewarm::get(&self.pool, task)
            .await
            .map_err(|_| CommandError::Storage)?
            .map(|r| r.snapshot())
            .transpose()
    }
    async fn enqueue_manual(&self, request: &ManualRequest) -> Result<(), CommandError> {
        let mut tx = self.pool.begin().await.map_err(|_| CommandError::Storage)?;
        let task = request.task();
        // SHARE conflicts with task/account disable and deletion. The enabled
        // binding and server are also locked until the request commits.
        let context: Option<(Uuid, bool)> =
            sqlx::query_as("SELECT account_id,enabled FROM sync_tasks WHERE id=$1 FOR SHARE")
                .bind(task.as_uuid())
                .fetch_optional(&mut *tx)
                .await
                .map_err(|_| CommandError::Storage)?;
        let Some((account, enabled)) = context else {
            return Err(CommandError::MissingTask);
        };
        if !enabled {
            return Err(CommandError::DisabledTask);
        }
        let status: Option<String> =
            sqlx::query_scalar("SELECT status FROM accounts WHERE id=$1 FOR SHARE")
                .bind(account)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|_| CommandError::Storage)?;
        if status.as_deref() != Some(AccountStatus::Active.as_str()) {
            return Err(CommandError::InactiveAccount);
        }
        let mut after = None::<Uuid>;
        loop {
            let rows: Vec<BindingRow> = sqlx::query_as(
                "SELECT s.*,b.library_id FROM media_servers s JOIN task_media_servers b ON b.media_server_id=s.id
                WHERE b.task_id=$1 AND s.enabled AND ($2::uuid IS NULL OR s.id>$2)
                ORDER BY s.id LIMIT 100 FOR SHARE OF s,b"
            ).bind(task.as_uuid()).bind(after).fetch_all(&mut *tx).await.map_err(|_| CommandError::Storage)?;
            if rows.is_empty() {
                return Err(CommandError::NoBinding);
            }
            after = rows.last().map(|row| row.server.id);
            if rows.into_iter().any(|row| {
                row.server
                    .into_domain(&self.key)
                    .ok()
                    .and_then(|server| BoundLibrary::new(server, row.library_id).ok())
                    .is_some()
            }) {
                break;
            }
        }
        let current: Option<prewarm::Record> = sqlx::query_as(&format!(
            "SELECT {} FROM task_prewarm WHERE task_id=$1 FOR UPDATE",
            prewarm::COLUMNS
        ))
        .bind(task.as_uuid())
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| CommandError::Storage)?;
        let current = current.map(|r| r.snapshot()).transpose()?;
        if current.as_ref() != request.expected() {
            return Err(CommandError::Changed);
        }
        let cursor =
            serde_json::to_value(request.cursor()).map_err(|_| CommandError::InvalidState)?;
        let generation = Uuid::now_v7();
        let changed = sqlx::query(
            "INSERT INTO task_prewarm (task_id,manual_requested,next_run_at,state,generation)
            VALUES ($1,TRUE,GREATEST(clock_timestamp(),$2),$3,$5) ON CONFLICT (task_id) DO UPDATE SET
            manual_requested=TRUE,next_run_at=GREATEST(clock_timestamp(),$2),generation=$5,state=$3::jsonb || jsonb_strip_nulls(jsonb_build_object('automatic',task_prewarm.state->'automatic')),updated_at=NOW()
            WHERE task_prewarm.generation=$4"
        ).bind(task.as_uuid()).bind(request.not_before()).bind(cursor)
            .bind(request.expected().map(PrewarmSnapshot::generation)).bind(generation).execute(&mut *tx).await.map_err(|_| CommandError::Storage)?.rows_affected();
        if changed != 1 {
            return Err(CommandError::Changed);
        }
        tx.commit().await.map_err(|_| CommandError::Storage)?;
        Ok(())
    }
}

#[async_trait]
impl ManagedVideoStore for PgPrewarmStore {
    async fn at_path(
        &self,
        task: &SyncTask,
        path: &str,
    ) -> Result<Vec<ManagedVideo>, VideoStoreError> {
        Ok(media_files::find_by_local_path(&self.pool, task.id(), path)
            .await
            .map_err(|_| VideoStoreError)?
            .iter()
            .filter_map(|file| ManagedVideo::for_task(task, file))
            .collect())
    }
    async fn by_ref(
        &self,
        task: &SyncTask,
        reference: &PlayRef,
    ) -> Result<Vec<ManagedVideo>, VideoStoreError> {
        let uid = crate::repos::account_auth::required_identity(&self.pool, task.account_id())
            .await
            .map_err(|_| VideoStoreError)?;
        if uid != reference.user_id {
            return Ok(Vec::new());
        }
        Ok(
            media_files::find_by_play_key(&self.pool, task.id(), &reference.play_key)
                .await
                .map_err(|_| VideoStoreError)?
                .iter()
                .filter_map(|file| ManagedVideo::for_task(task, file))
                .filter(|video| video.matches_ref(reference))
                .collect(),
        )
    }
    async fn current(
        &self,
        task: &SyncTask,
        video: &ManagedVideo,
    ) -> Result<bool, VideoStoreError> {
        Ok(media_files::get(&self.pool, video.id())
            .await
            .map_err(|_| VideoStoreError)?
            .and_then(|file| ManagedVideo::for_task(task, &file))
            .as_ref()
            == Some(video))
    }
}

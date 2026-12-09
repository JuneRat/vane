//! PostgreSQL and no-follow read adapters for library recovery decisions.
use crate::{SyncEngine, SyncError, fsops};
use rustix::fs::{self, AtFlags};
use std::{fs::File, io::Read};
use vane_core::ids::MediaFileId;
use vane_db::{
    LockDomain,
    repos::{library_intent_recovery as store, media_files},
};
use vane_library::{
    intent_recovery::{
        self as domain, Action, Disposition, Error, Input, LocalFact, Observation, Port, Result,
        RootIdentity, Service,
    },
    materialize::MaterializationPolicy,
};

fn materialization_policy(engine: &SyncEngine) -> MaterializationPolicy {
    let p = engine.policy();
    MaterializationPolicy {
        internal_base: p.internal_base.clone(),
        internal_base_aliases: p.internal_base_aliases.clone(),
    }
}
fn materialization_policy_hash(policy: &MaterializationPolicy) -> String {
    let aliases: Vec<_> = policy
        .internal_base_aliases
        .iter()
        .map(|a| a.as_str())
        .collect();
    domain::digest_bytes(
        serde_json::json!({"base":policy.internal_base.as_str(),"aliases":aliases})
            .to_string()
            .as_bytes(),
    )
}
fn identity(s: &fs::Stat) -> String {
    domain::digest_bytes(
        format!(
            "{}:{}:{}:{}:{}:{}:{}:{}:{}",
            s.st_dev,
            s.st_ino,
            s.st_mode,
            s.st_nlink,
            s.st_size,
            s.st_mtime,
            s.st_mtime_nsec,
            s.st_ctime,
            s.st_ctime_nsec
        )
        .as_bytes(),
    )
}
fn root_identity(root: &fsops::RootDir) -> Result<RootIdentity> {
    let s = fs::fstat(root.file()).map_err(|_| Error::Changed)?;
    Ok(RootIdentity {
        device: s.st_dev.to_string(),
        inode: s.st_ino.to_string(),
    })
}
struct Entry {
    parent: File,
    name: String,
    parents: Vec<(String, String)>,
}
enum Resolved {
    Present(Entry),
    Absent(String),
}
fn entry(root: &fsops::RootDir, rel: &str) -> Result<Resolved> {
    let (dirs, name) = vane_library::names::split_remote(rel).map_err(|_| Error::Changed)?;
    let mut dir = root.file().try_clone().map_err(|_| Error::Changed)?;
    let mut parents = Vec::new();
    for component in dirs {
        match fsops::open_dir_at(&dir, component, false) {
            Ok(next) => {
                let s = fs::fstat(&next).map_err(|_| Error::Changed)?;
                parents.push((s.st_dev.to_string(), s.st_ino.to_string()));
                dir = next;
            }
            Err(error) if fsops::is_not_found(&error) => {
                return Ok(Resolved::Absent(domain::digest_bytes(
                    format!("missing parent:{parents:?}:{component}").as_bytes(),
                )));
            }
            Err(_) => return Err(Error::Changed),
        }
    }
    Ok(Resolved::Present(Entry {
        parent: dir,
        name: name.into(),
        parents,
    }))
}
fn path(root: &fsops::RootDir, rel: &str, max: u64) -> Result<LocalFact> {
    let resolved = entry(root, rel)?;
    if let Resolved::Absent(identity) = resolved {
        if !matches!(entry(root, rel)?, Resolved::Absent(ref current) if current == &identity) {
            return Err(Error::Changed);
        }
        return Ok(LocalFact::Absent { identity });
    }
    let Resolved::Present(Entry {
        parent,
        name,
        parents,
    }) = resolved
    else {
        return Err(Error::Changed);
    };
    let before = match fs::statat(&parent, &name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(s) => s,
        Err(rustix::io::Errno::NOENT) => {
            let Resolved::Present(Entry {
                parent: now,
                name: now_name,
                parents: now_parents,
            }) = entry(root, rel)?
            else {
                return Err(Error::Changed);
            };
            if now_parents != parents
                || !matches!(
                    fs::statat(&now, &now_name, AtFlags::SYMLINK_NOFOLLOW),
                    Err(rustix::io::Errno::NOENT)
                )
            {
                return Err(Error::Changed);
            }
            return Ok(LocalFact::Absent {
                identity: domain::digest_bytes(
                    format!("missing leaf:{parents:?}:{name}").as_bytes(),
                ),
            });
        }
        Err(_) => return Err(Error::Changed),
    };
    let before_hash = identity(&before);
    let observed_identity = domain::digest_bytes(format!("{before_hash}:{parents:?}").as_bytes());
    let fact = match fsops::open_nofollow(&parent, &name).map_err(|_| Error::Changed)? {
        Some(fsops::Existing::Regular(file)) => {
            if identity(&fs::fstat(&file).map_err(|_| Error::Changed)?) != before_hash {
                return Err(Error::Changed);
            }
            let size = u64::try_from(before.st_size).map_err(|_| Error::Changed)?;
            if size > max {
                LocalFact::Occupied {
                    identity: observed_identity.clone(),
                }
            } else {
                let mut bytes =
                    Vec::with_capacity(usize::try_from(size).map_err(|_| Error::Changed)?);
                (&file)
                    .take(max.saturating_add(1))
                    .read_to_end(&mut bytes)
                    .map_err(|_| Error::Changed)?;
                if bytes.len() as u64 > max
                    || identity(&fs::fstat(&file).map_err(|_| Error::Changed)?) != before_hash
                {
                    return Err(Error::Changed);
                }
                LocalFact::Content {
                    bytes,
                    identity: observed_identity.clone(),
                }
            }
        }
        Some(fsops::Existing::NotRegular(_)) => LocalFact::Occupied {
            identity: observed_identity,
        },
        None => return Err(Error::Changed),
    };
    let Resolved::Present(Entry {
        parent: now,
        name: now_name,
        parents: now_parents,
    }) = entry(root, rel)?
    else {
        return Err(Error::Changed);
    };
    if now_parents != parents
        || identity(
            &fs::statat(&now, &now_name, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| Error::Changed)?,
        ) != before_hash
    {
        return Err(Error::Changed);
    }
    Ok(fact)
}
struct Adapter<'a> {
    engine: &'a SyncEngine,
    context: store::Context,
    policy: MaterializationPolicy,
    policy_hash: String,
}
#[async_trait::async_trait]
impl Port for Adapter<'_> {
    async fn load(&self, id: MediaFileId) -> Result<Input> {
        if self.context.file.id() != id {
            return Err(Error::Changed);
        }
        Input::new(
            self.context.epoch,
            self.context.file.clone(),
            &self.context.task,
            self.context.driver,
            self.context.hash(&self.policy_hash)?,
            self.policy.clone(),
        )
    }
    async fn observe(&self, input: &Input) -> Result<Observation> {
        let root = self.context.task.local_root().as_str().to_owned();
        let source = input
            .file()
            .local_rel_path()
            .ok_or(Error::Changed)?
            .to_owned();
        let target = input.file().pending_target_path().map(str::to_owned);
        let max =
            vane_library::materialize::fingerprint_for_row::<Error>(input.policy(), input.file())
                .map_err(|_| Error::Changed)?
                .max_bytes();
        self.engine
            .blocking_fs
            .run(move || {
                let result = (|| {
                    let opened = fsops::RootDir::open(&root).map_err(|_| Error::Changed)?;
                    let identity = root_identity(&opened)?;
                    let source = path(&opened, &source, max)?;
                    let target = target.map(|p| path(&opened, &p, max)).transpose()?;
                    let current = fsops::RootDir::open(&root).map_err(|_| Error::Changed)?;
                    if root_identity(&current)? != identity {
                        return Err(Error::Changed);
                    }
                    Ok(Observation {
                        root: identity,
                        source,
                        target,
                    })
                })();
                Ok(result)
            })
            .await
            .map_err(|_| Error::Changed)?
    }
    async fn replay(
        &self,
        id: MediaFileId,
        epoch: uuid::Uuid,
        hash: &str,
        action: Action,
    ) -> Result<Option<Disposition>> {
        let Some(saved) = store::replay(&self.engine.pool, id, epoch, hash, action).await? else {
            return Ok(None);
        };
        let original = store::replay_context(&self.engine.pool, &saved, &self.policy_hash).await?;
        if original.hash(&self.policy_hash)? != self.context.hash(&self.policy_hash)?
            || Service::new(self).review(id).await?.hash()? != saved.snapshot().review_hash
            || materialization_policy_hash(&materialization_policy(self.engine)) != self.policy_hash
        {
            return Err(Error::Changed);
        }
        store::replay_context(&self.engine.pool, &saved, &self.policy_hash).await?;
        Ok(Some(saved))
    }
    async fn settle(&self, input: &Input, disposition: &Disposition) -> Result<()> {
        if materialization_policy_hash(&materialization_policy(self.engine)) != self.policy_hash
            || input.binding_hash() != self.context.hash(&self.policy_hash)?
        {
            return Err(Error::Changed);
        }
        store::settle(
            &self.engine.pool,
            &self.context,
            &self.policy_hash,
            disposition,
        )
        .await
    }
}
enum Outcome {
    Review(domain::Review),
    Disposition(Disposition),
}
impl SyncEngine {
    async fn local_recovery(
        &self,
        id: MediaFileId,
        confirmation: Option<(uuid::Uuid, &str, Action)>,
    ) -> Result<Outcome> {
        let file = media_files::get(&self.pool, id)
            .await
            .map_err(|_| Error::Unavailable)?
            .ok_or(Error::Missing)?;
        let guard = self
            .locks
            .try_acquire(LockDomain::SyncTask, file.task_id().as_uuid())
            .await
            .map_err(|_| Error::Unavailable)?
            .ok_or(Error::Busy)?;
        let outcome = fsops::with_task_lock(guard, async {
            let result = async {
                let policy = materialization_policy(self);
                let policy_hash = materialization_policy_hash(&policy);
                let replay = match confirmation {
                    Some((epoch, hash, action)) => {
                        store::replay(&self.pool, id, epoch, hash, action).await?
                    }
                    None => None,
                };
                let context = match &replay {
                    Some(saved) => store::replay_context(&self.pool, saved, &policy_hash).await?,
                    None => store::load(&self.pool, id).await?,
                };
                if context.task.id() != file.task_id() {
                    return Err(Error::Changed);
                }
                let adapter = Adapter {
                    engine: self,
                    context,
                    policy,
                    policy_hash,
                };
                let service = Service::new(&adapter);
                match confirmation {
                    Some((epoch, hash, action)) => service
                        .dispose(id, epoch, hash, action)
                        .await
                        .map(Outcome::Disposition),
                    None => service.review(id).await.map(Outcome::Review),
                }
            }
            .await;
            result.map_err(SyncError::IntentRecovery)
        })
        .await;
        match outcome {
            Ok(value) => Ok(value),
            Err(SyncError::IntentRecovery(error)) => Err(error),
            Err(_) => Err(Error::Unavailable),
        }
    }
    pub async fn review_local_intent(&self, id: MediaFileId) -> Result<domain::Review> {
        match self.local_recovery(id, None).await? {
            Outcome::Review(value) => Ok(value),
            _ => Err(Error::Changed),
        }
    }
    pub async fn dispose_local_intent(
        &self,
        id: MediaFileId,
        epoch: uuid::Uuid,
        hash: &str,
        action: Action,
    ) -> Result<Disposition> {
        match self.local_recovery(id, Some((epoch, hash, action))).await? {
            Outcome::Disposition(value) => Ok(value),
            _ => Err(Error::Changed),
        }
    }
}

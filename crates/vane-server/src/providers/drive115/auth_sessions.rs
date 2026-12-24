//! In-memory 115 device-authorization sessions for the Admin API
//! (architecture.md §7.3): `device-code` starts a session and a background
//! long-poll; `poll` only reads the session state and never forwards the
//! long-poll. The account row is created — or an existing one re-authorized —
//! only after the device exchange returned valid tokens; nothing touches the
//! database before that moment.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use time::OffsetDateTime;
use tokio::sync::oneshot;
use uuid::Uuid;
use vane_cloud::{account::Account, credentials::Credentials};
use vane_core::{crypto::MasterKey, ids::AccountId};
use vane_db::{
    DbError,
    repos::{
        account_auth::{self, Expected, Saved, Write},
        accounts,
    },
};
use vane_drivers::{
    DriverError, ErrorKind, Open115Driver, StorageDriver,
    drive115::openapi::{DeviceCode, Pkce, PollStatus},
};

/// Session state visible through `poll`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SessionState {
    /// Waiting for the QR to be scanned.
    Pending,
    /// Scanned, waiting for confirmation on the phone.
    Scanned,
    /// Confirmed, exchanging tokens.
    Confirmed,
    /// Tokens exchanged and persisted.
    Exchanged {
        /// Created or re-authorized account.
        account_id: Uuid,
    },
    /// QR expired or session TTL elapsed.
    Expired,
    /// Terminal failure.
    Failed {
        /// Reason (never contains tokens).
        error: String,
    },
}

#[derive(Clone)]
struct Target {
    account_name: String,
    target_account_id: Option<AccountId>,
    target_version: Option<i64>,
}

struct Session {
    id: String,
    qrcode: String,
    target: Target,
    state: SessionState,
    expires_at: OffsetDateTime,
    // Dropping this sender interrupts an in-flight long poll.
    _cancel: oneshot::Sender<()>,
}

/// Public view of a session.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SessionView {
    /// Session id.
    pub session_id: String,
    /// QR content to render (only while pending).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qrcode_content: Option<String>,
    /// State.
    #[serde(flatten)]
    pub state: SessionState,
    /// Absolute expiry.
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

impl Session {
    fn view(&self) -> SessionView {
        SessionView {
            session_id: self.id.clone(),
            qrcode_content: matches!(self.state, SessionState::Pending | SessionState::Scanned)
                .then(|| self.qrcode.clone()),
            state: self.state.clone(),
            expires_at: self.expires_at,
        }
    }
}

// Release the reservation even when the HTTP handler is dropped mid-request.
struct Reservation<'a> {
    store: &'a AuthSessions,
    pending: Option<&'a str>,
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.pending {
            self.store.cancel(id);
        }
    }
}

/// Session store with a fixed TTL.
pub struct AuthSessions {
    inner: Mutex<HashMap<String, Session>>,
    ttl: Duration,
    poll_interval: Duration,
    max_transport_failures: u32,
}

impl AuthSessions {
    /// New store; sessions older than `ttl` are dropped lazily.
    #[must_use]
    pub fn new(ttl: Duration) -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
            ttl,
            poll_interval: Duration::from_secs(3),
            max_transport_failures: 20,
        }
    }

    /// Poll interval of the background task (tests shorten it).
    pub fn with_poll_interval(mut self, every: Duration) -> Self {
        self.poll_interval = every;
        self
    }

    fn reserve<'a>(
        &'a self,
        id: &'a str,
        target: &Target,
        expires_at: OffsetDateTime,
    ) -> Result<(Reservation<'a>, oneshot::Receiver<()>), StartError> {
        self.prune();
        let (cancel, cancelled) = oneshot::channel();
        {
            let mut sessions = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut active = 0;
            for s in sessions.values().filter(|s| {
                matches!(
                    s.state,
                    SessionState::Pending | SessionState::Scanned | SessionState::Confirmed
                )
            }) {
                if s.target.target_account_id == target.target_account_id
                    && (target.target_account_id.is_some()
                        || s.target.account_name == target.account_name)
                {
                    return Err(StartError::Busy);
                }
                active += 1;
            }
            if active >= 32 {
                return Err(StartError::Full);
            }
            sessions.insert(
                id.to_owned(),
                Session {
                    id: id.to_owned(),
                    qrcode: String::new(),
                    target: target.clone(),
                    state: SessionState::Pending,
                    expires_at,
                    _cancel: cancel,
                },
            );
        }
        Ok((
            Reservation {
                store: self,
                pending: Some(id),
            },
            cancelled,
        ))
    }

    /// Start a session: step 1 of the device flow, then a spawned long-poll.
    pub async fn start(
        self: &Arc<Self>,
        driver: Arc<Open115Driver>,
        pool: sqlx::PgPool,
        key: Arc<MasterKey>,
        app_id: u64,
        account_name: String,
        target_account_id: Option<AccountId>,
    ) -> Result<SessionView, StartError> {
        let target_version = match target_account_id {
            Some(t) => Some(
                accounts::get(&pool, t)
                    .await?
                    .filter(|row| row.driver_kind == driver.kind().as_str())
                    .ok_or(StartError::AccountNotFound(t))?
                    .token_version,
            ),
            None => None,
        };
        // A new account's name must be free before the operator scans: the
        // UNIQUE constraint would otherwise only surface after the QR was
        // confirmed, wasting a 115 authorisation slot.
        if target_account_id.is_none()
            && let Some(existing) = accounts::get_by_name(&pool, account_name.trim()).await?
        {
            return Err(StartError::NameTaken(existing.name));
        }
        let target = Target {
            account_name: account_name.trim().to_owned(),
            target_account_id,
            target_version,
        };
        let id = Uuid::now_v7().simple().to_string();
        let expires_at = OffsetDateTime::now_utc()
            + time::Duration::try_from(self.ttl).unwrap_or(time::Duration::minutes(10));
        let (mut reservation, cancelled) = self.reserve(&id, &target, expires_at)?;
        let (pkce, code) = driver.start_device_auth(app_id).await?;
        let view = {
            let mut sessions = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let session = sessions.get_mut(&id).ok_or(StartError::Expired)?;
            session.qrcode.clone_from(&code.qrcode);
            session.view()
        };
        let remaining = Duration::try_from(expires_at - OffsetDateTime::now_utc())
            .map_err(|_| StartError::Expired)?;
        reservation.pending = None;
        drop(reservation);
        let poller = Poller {
            sessions: Arc::clone(self),
            driver,
            pool,
            key,
            interval: self.poll_interval,
            max_failures: self.max_transport_failures,
        };
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = cancelled => return,
                _ = tokio::time::sleep(remaining) => {
                    poller.sessions.set_state(&id, SessionState::Expired);
                    return;
                }
                confirmed = poller.run(&id, &code) => if !confirmed { return; }
            }
            // Confirmation and cancellation race under the same lock. Never
            // interrupt a token exchange or save once confirmation wins.
            if poller.sessions.confirm(&id) {
                poller.finish(&id, target, &pkce, &code).await;
            }
        });
        Ok(view)
    }

    /// Read a session (if still live).
    #[must_use]
    pub fn get(&self, id: &str) -> Option<SessionView> {
        self.prune();
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .map(Session::view)
    }

    /// Number of live sessions.
    #[must_use]
    pub fn len(&self) -> usize {
        self.prune();
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Whether no session is live.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn prune(&self) {
        let now = OffsetDateTime::now_utc();
        // Terminal states linger until the TTL so the client can read them.
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, s| s.expires_at > now || s.state == SessionState::Confirmed);
    }

    /// Cancel a pending session. A confirmed exchange must run to completion.
    pub fn cancel(&self, id: &str) -> bool {
        let mut sessions = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if sessions
            .get(id)
            .is_some_and(|s| s.state == SessionState::Confirmed)
        {
            return false;
        }
        sessions.remove(id);
        true
    }

    fn confirm(&self, id: &str) -> bool {
        let mut sessions = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = sessions.get_mut(id) else {
            return false;
        };
        if s.expires_at <= OffsetDateTime::now_utc() {
            return false;
        }
        s.state = SessionState::Confirmed;
        true
    }

    fn set_state(&self, id: &str, state: SessionState) {
        if let Some(s) = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(id)
        {
            s.state = state;
        }
    }
}

/// Session start failures.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    /// Another request is already authorizing the target.
    #[error("此账号已有进行中的扫码授权")]
    Busy,
    /// Concurrent session limit.
    #[error("扫码会话已满，请稍后重试")]
    Full,
    /// Device code arrived after the deadline.
    #[error("扫码会话已过期")]
    Expired,
    /// Device flow step 1 failed.
    #[error(transparent)]
    Driver(#[from] DriverError),
    /// Database.
    #[error(transparent)]
    Db(#[from] DbError),
    /// `target_account_id` does not exist.
    #[error("account {0} not found")]
    AccountNotFound(AccountId),
    /// A new account was requested with a name another account already has.
    #[error("account name {0:?} is already taken")]
    NameTaken(String),
}

struct Poller {
    sessions: Arc<AuthSessions>,
    driver: Arc<Open115Driver>,
    pool: sqlx::PgPool,
    key: Arc<MasterKey>,
    interval: Duration,
    max_failures: u32,
}

impl Poller {
    async fn run(&self, id: &str, code: &DeviceCode) -> bool {
        let mut failures: u32 = 0;
        loop {
            match self.driver.poll_device(code).await {
                Ok(PollStatus::Scanned) => {
                    self.sessions.set_state(id, SessionState::Scanned);
                }
                Ok(PollStatus::Pending) => {}
                Ok(PollStatus::Confirmed) => return true,
                Ok(PollStatus::Expired) => {
                    self.sessions.set_state(id, SessionState::Expired);
                    return false;
                }
                Ok(PollStatus::Invalid) => {
                    self.sessions.set_state(
                        id,
                        SessionState::Failed {
                            error: "二维码无效 (state 0)".into(),
                        },
                    );
                    return false;
                }
                Err(e) => {
                    failures += 1;
                    let terminal = matches!(
                        e.kind(),
                        ErrorKind::RateLimited
                            | ErrorKind::ReauthRequired
                            | ErrorKind::AppMisconfigured
                            | ErrorKind::Permanent
                    ) || failures > self.max_failures;
                    if terminal {
                        tracing::warn!(error = %e, "device-code poll failed terminally");
                        self.sessions.set_state(
                            id,
                            SessionState::Failed {
                                error: if e.kind() == ErrorKind::RateLimited {
                                    "扫码接口暂时限流，请稍后重新扫码".into()
                                } else {
                                    "扫码状态查询失败，请稍后重试".into()
                                },
                            },
                        );
                        return false;
                    }
                }
            }
            tokio::time::sleep(self.interval).await;
        }
    }

    async fn finish(&self, id: &str, session: Target, pkce: &Pkce, code: &DeviceCode) {
        let tokens = match self.driver.exchange_device_token(code, pkce).await {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(error = %e, "device-code token exchange failed");
                self.sessions.set_state(
                    id,
                    SessionState::Failed {
                        error: e.to_string(),
                    },
                );
                return;
            }
        };
        let now = OffsetDateTime::now_utc();
        // 115: access token ≈ 2 h; refresh token fixed one year from this first
        // authorization and never extended by refreshes (Wave 0).
        let creds = match Credentials::new(
            tokens.access_token,
            tokens.refresh_token,
            now + time::Duration::seconds(i64::try_from(tokens.expires_in).unwrap_or(7200)),
            now + time::Duration::days(365),
        ) {
            Ok(c) => c,
            Err(e) => {
                self.sessions.set_state(
                    id,
                    SessionState::Failed {
                        error: e.to_string(),
                    },
                );
                return;
            }
        };
        let outcome = self.save_authorization(id, &session, &creds).await;
        self.sessions.set_state(
            id,
            match outcome {
                Ok(account_id) => SessionState::Exchanged {
                    account_id: account_id.as_uuid(),
                },
                Err(error) => SessionState::Failed {
                    error: error.to_owned(),
                },
            },
        );
    }

    async fn save_authorization(
        &self,
        id: &str,
        session: &Target,
        creds: &Credentials,
    ) -> Result<AccountId, &'static str> {
        // Verify the newly issued credentials before opening a transaction.
        let user = self
            .driver
            .probe(creds)
            .await
            .map_err(|_| "无法验证 OpenAPI 身份，请稍后重试")?
            .user_id;
        let sid = Uuid::parse_str(id).map_err(|_| "授权会话无效")?;
        let new;
        let expected;
        let (id, write) = match session.target_account_id {
            Some(id) => {
                expected = Expected {
                    token_version: session.target_version.ok_or("原账号版本不可用")?,
                    event_generation: None,
                };
                (
                    id,
                    Write::Existing {
                        id,
                        credentials: creds,
                        expected: &expected,
                    },
                )
            }
            None => {
                new = Account::register(&session.account_name, self.driver.kind(), creds.clone())
                    .map_err(|_| "账号信息无效")?;
                (new.id(), Write::New(&new))
            }
        };
        // Retry only the idempotent database write after a lost COMMIT reply.
        let save = || account_auth::save(&self.pool, &self.key, write.clone(), &user, None, sid);
        let saved = match save().await {
            Ok(saved) => saved,
            Err(_) => save().await.map_err(|_| "保存 OpenAPI 授权失败")?,
        };
        match saved {
            Saved::Applied => Ok(id),
            Saved::IdentityMismatch => Err("扫码账号与原账号不一致，未保存凭据"),
            Saved::AlreadyRegistered => Err("此 115 账号已添加，请选择原账号更新授权"),
            Saved::Stale => Err("账号已被其他操作修改，请重新授权"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reservations_bound_inflight_starts_and_protect_confirmed_saves() {
        let sessions = AuthSessions::new(Duration::from_secs(60));
        let expires = OffsetDateTime::now_utc() + time::Duration::minutes(1);
        let mut target = Target {
            account_name: "first".into(),
            target_account_id: Some(AccountId::generate()),
            target_version: Some(1),
        };
        let (first, mut cancelled) = sessions.reserve("first", &target, expires).unwrap();
        target.account_name = "renamed".into();
        assert!(matches!(
            sessions.reserve("duplicate", &target, expires),
            Err(StartError::Busy)
        ));
        drop(first);
        assert!(
            cancelled
                .try_recv()
                .is_err_and(|e| e == oneshot::error::TryRecvError::Closed)
        );
        assert!(sessions.is_empty());

        let ids: Vec<_> = (0..32).map(|n| n.to_string()).collect();
        let mut active = Vec::new();
        for id in &ids {
            target.target_account_id = Some(AccountId::generate());
            active.push(sessions.reserve(id, &target, expires).unwrap());
        }
        target.target_account_id = Some(AccountId::generate());
        assert!(matches!(
            sessions.reserve("full", &target, expires),
            Err(StartError::Full)
        ));
        assert!(sessions.confirm("0"));
        assert!(!sessions.cancel("0"));
        assert!(sessions.cancel("1"));
        assert!(!sessions.confirm("1"));
        assert!(sessions.reserve("available", &target, expires).is_ok());
    }
}

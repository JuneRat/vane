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
use uuid::Uuid;
use vane_cloud::{account::Account, credentials::Credentials};
use vane_core::{crypto::MasterKey, enums::DriverKind, ids::AccountId};
use vane_db::{
    DbError,
    repos::accounts::{self, Reauth},
};
use vane_drivers::{
    DriverError, ErrorKind, Open115Driver, StorageDriver,
    open115::{DeviceCode, Pkce, PollStatus},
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

/// One device-code session.
#[derive(Clone)]
struct Session {
    id: String,
    qrcode: String,
    account_name: String,
    target_account_id: Option<AccountId>,
    target_version: Option<i64>,
    state: SessionState,
    expires_at: OffsetDateTime,
    pkce: Pkce,
    code: DeviceCode,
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
        let (pkce, code) = driver.start_device_auth(app_id).await?;
        let session = Session {
            id: Uuid::now_v7().simple().to_string(),
            qrcode: code.qrcode.clone(),
            account_name,
            target_account_id,
            target_version,
            state: SessionState::Pending,
            expires_at: OffsetDateTime::now_utc()
                + time::Duration::try_from(self.ttl).unwrap_or(time::Duration::minutes(10)),
            pkce,
            code,
        };
        let view = session.view();
        self.insert(session);
        let poller = Poller {
            sessions: Arc::clone(self),
            driver,
            pool,
            key,
            interval: self.poll_interval,
            max_failures: self.max_transport_failures,
        };
        let id = view.session_id.clone();
        tokio::spawn(async move { poller.run(id).await });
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
            .retain(|_, s| s.expires_at > now);
    }

    fn insert(&self, s: Session) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(s.id.clone(), s);
    }

    fn snapshot(&self, id: &str) -> Option<(Session, Pkce, DeviceCode)> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .map(|s| (s.clone(), s.pkce.clone(), s.code.clone()))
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
    async fn run(self, id: String) {
        let Some((session, pkce, code)) = self.sessions.snapshot(&id) else {
            return;
        };
        let expires_at = session.expires_at;
        let mut failures: u32 = 0;
        loop {
            if OffsetDateTime::now_utc() >= expires_at {
                self.sessions.set_state(&id, SessionState::Expired);
                return;
            }
            match self.driver.poll_device(&code).await {
                Ok(PollStatus::Scanned) => {
                    self.sessions.set_state(&id, SessionState::Scanned);
                }
                Ok(PollStatus::Pending) => {}
                Ok(PollStatus::Confirmed) => {
                    self.sessions.set_state(&id, SessionState::Confirmed);
                    self.finish(&id, session, &pkce, &code).await;
                    return;
                }
                Ok(PollStatus::Expired) => {
                    self.sessions.set_state(&id, SessionState::Expired);
                    return;
                }
                Ok(PollStatus::Invalid) => {
                    self.sessions.set_state(
                        &id,
                        SessionState::Failed {
                            error: "二维码无效 (state 0)".into(),
                        },
                    );
                    return;
                }
                Err(e) => {
                    failures += 1;
                    let terminal = matches!(
                        e.kind(),
                        ErrorKind::ReauthRequired
                            | ErrorKind::AppMisconfigured
                            | ErrorKind::Permanent
                    ) || failures > self.max_failures;
                    if terminal {
                        tracing::warn!(error = %e, "device-code poll failed terminally");
                        self.sessions.set_state(
                            &id,
                            SessionState::Failed {
                                error: e.to_string(),
                            },
                        );
                        return;
                    }
                }
            }
            tokio::time::sleep(self.interval).await;
        }
    }

    async fn finish(&self, id: &str, session: Session, pkce: &Pkce, code: &DeviceCode) {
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
        let state = match session.target_account_id {
            Some(target) => {
                use vane_db::repos::account_auth::{self, Expected, Saved, Write};
                match account_auth::identity(&self.pool, target).await {
                    Ok(Some(user)) => {
                        let outcome = async {
                            let actual = self
                                .driver
                                .probe(&creds)
                                .await
                                .map_err(|_| "无法验证 OpenAPI 身份，请稍后重试")?;
                            if vane_cloud::account::verify_identity(&user, &actual.user_id).is_err()
                            {
                                return Err("扫码账号与原账号不一致，未保存凭据");
                            }
                            let expected = Expected {
                                token_version: session.target_version.ok_or("原账号版本不可用")?,
                                event_generation: None,
                            };
                            let saved = account_auth::save(
                                &self.pool,
                                &self.key,
                                Write::Existing {
                                    id: target,
                                    credentials: &creds,
                                    expected: &expected,
                                },
                                &user,
                                None,
                                Uuid::parse_str(id).map_err(|_| "授权会话无效")?,
                            )
                            .await
                            .map_err(|_| "保存 OpenAPI 授权失败")?;
                            if saved != Saved::Applied {
                                return Err("账号已被其他操作修改，请重新授权");
                            }
                            Ok(())
                        }
                        .await;
                        self.sessions.set_state(
                            id,
                            match outcome {
                                Ok(()) => SessionState::Exchanged {
                                    account_id: target.as_uuid(),
                                },
                                Err(error) => SessionState::Failed {
                                    error: error.into(),
                                },
                            },
                        );
                        return;
                    }
                    Err(_) => {
                        self.sessions.set_state(
                            id,
                            SessionState::Failed {
                                error: "无法读取账号身份，请稍后重试".into(),
                            },
                        );
                        return;
                    }
                    Ok(None) => {}
                }
                match accounts::reauthorize(&self.pool, target, &creds, &self.key).await {
                    Ok(Reauth::Applied) => SessionState::Exchanged {
                        account_id: target.as_uuid(),
                    },
                    Ok(Reauth::NotFound) => SessionState::Failed {
                        error: format!("account {target} vanished"),
                    },
                    Err(e) => SessionState::Failed {
                        error: e.to_string(),
                    },
                }
            }
            None => {
                let account =
                    match Account::register(&session.account_name, DriverKind::Open115, creds) {
                        Ok(a) => a,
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
                match accounts::insert(&self.pool, &account, &self.key).await {
                    Ok(_) => SessionState::Exchanged {
                        account_id: account.id().as_uuid(),
                    },
                    Err(e) => SessionState::Failed {
                        error: e.to_string(),
                    },
                }
            }
        };
        tracing::info!(account = ?session.target_account_id, name = %session.account_name, "115 authorization complete");
        self.sessions.set_state(id, state);
    }
}

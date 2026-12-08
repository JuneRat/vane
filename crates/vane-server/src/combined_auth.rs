//! One phone scan, two independent credentials. Secrets live only in bounded sessions.
use crate::App;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use time::OffsetDateTime;
use uuid::Uuid;
use vane_cloud::{account::Account, credentials::Credentials};
use vane_core::{crypto::RowAad, enums::DriverKind, ids::AccountId};
use vane_db::{
    LockDomain,
    repos::{
        account_auth::{self, Expected, Saved, Write},
        accounts, events,
    },
};
use vane_drivers::{
    DriverError, ErrorKind, StorageDriver,
    open115::events::{EventCookie, EventError},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Starting,
    Pending,
    Scanned,
    Authorizing,
    Verifying,
    Saving,
    Partial,
    Authorized,
    Failed,
    Cancelled,
    Expired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Failure {
    #[error("server is shutting down")]
    ShuttingDown,
    #[error("扫码会话过多，请稍后重试")]
    Capacity,
    #[error("该账号已有授权正在进行，请先取消原会话")]
    Busy,
    #[error("授权会话已过期或不存在，请重新生成二维码")]
    Missing,
    #[error("已进入保存阶段，请等待授权结果")]
    Saving,
    #[error("当前会话不能重试，请重新生成二维码")]
    Retry,
    #[error("扫码账号与原账号或 OpenAPI 实际身份不一致，未保存凭据")]
    Identity,
    #[error("无法核验原账号身份，请先恢复仅 OpenAPI 授权后重试")]
    UnknownIdentity,
    #[error("账号或事件授权已被其他操作修改，请重新开始")]
    Stale,
    #[error("账号不存在、类型不支持或名称已被使用")]
    Account,
    #[error("事件登录已失效，请重新扫码")]
    Cookie,
    #[error("115 暂时限流，请稍后重试")]
    Limited,
    #[error("115 授权服务暂时不可用，请稍后重试")]
    Upstream,
    #[error(
        "115 App ID 无效、已停用或已过期，也可能是应用未获批或开发者资质失效；请在全局设置中更新 App ID，然后重新生成授权二维码"
    )]
    AppId,
    #[error("OpenAPI 授权未完成，请重试或选择仅 OpenAPI 授权")]
    OpenApi,
    #[error("保存授权失败，已暂存凭据，可在会话到期前重试保存")]
    Persistence,
}
impl From<EventError> for Failure {
    fn from(e: EventError) -> Self {
        match e {
            EventError::Auth | EventError::Cookie => Self::Cookie,
            EventError::RateLimited => Self::Limited,
            EventError::AppMisconfigured => Self::AppId,
            _ => Self::Upstream,
        }
    }
}
impl From<DriverError> for Failure {
    fn from(e: DriverError) -> Self {
        match e.kind() {
            ErrorKind::AppMisconfigured => Self::AppId,
            ErrorKind::RateLimited => Self::Limited,
            _ => Self::OpenApi,
        }
    }
}

#[derive(Clone, serde::Serialize)]
pub struct View {
    pub session_id: Uuid,
    pub app_id: String,
    pub state: State,
    pub qrcode_content: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    pub cookie_ready: bool,
    pub openapi_ready: bool,
    pub can_retry: bool,
    pub error: Option<String>,
    pub error_code: Option<&'static str>,
    pub account_id: Option<Uuid>,
}

struct Session {
    id: Uuid,
    app_id: u64,
    name: String,
    target: Option<AccountId>,
    expected: Option<Expected>,
    expected_user: Option<String>,
    state: State,
    error: Option<Failure>,
    qr: Option<String>,
    cookie: Option<EventCookie>,
    credentials: Option<Credentials>,
    verified: bool,
    new_account: Option<Account>,
    attempts: u8,
    busy: bool,
    expires: Instant,
    expires_at: OffsetDateTime,
    cancel: tokio::sync::watch::Sender<bool>,
    account_id: Option<Uuid>,
}
type Shared = Arc<Mutex<Session>>;
fn lock(session: &Shared) -> MutexGuard<'_, Session> {
    session.lock().unwrap_or_else(|e| e.into_inner())
}
impl Session {
    fn active(&self) -> Result<(), Failure> {
        if *self.cancel.borrow() || self.expires <= Instant::now() {
            return Err(Failure::Missing);
        }
        Ok(())
    }
    fn view(&self) -> View {
        View {
            session_id: self.id,
            app_id: self.app_id.to_string(),
            state: self.state,
            qrcode_content: self.qr.clone(),
            expires_at: self.expires_at,
            cookie_ready: self.cookie.is_some() || self.state == State::Authorized,
            openapi_ready: self.verified || self.state == State::Authorized,
            can_retry: self.state == State::Partial
                && self.attempts < 3
                && self.expires > Instant::now()
                && self.error != Some(Failure::AppId),
            error: self.error.map(|e| e.to_string()),
            error_code: (self.error == Some(Failure::AppId)).then_some("app_id_invalid"),
            account_id: self.account_id,
        }
    }
    fn clear(&mut self) {
        self.qr = None;
        self.cookie = None;
        self.credentials = None;
        self.new_account = None;
        self.verified = false;
    }
    fn stop(&mut self, state: State) {
        self.state = state;
        self.clear();
        self.busy = false;
        self.cancel.send_replace(true);
    }
}

pub struct Sessions {
    entries: Mutex<HashMap<Uuid, Shared>>,
    ttl: Duration,
    poll_interval: Duration,
}
impl Default for Sessions {
    fn default() -> Self {
        Self::with_timing(Duration::from_secs(600), Duration::from_secs(2))
    }
}
impl Sessions {
    pub fn with_timing(ttl: Duration, poll_interval: Duration) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            ttl,
            poll_interval,
        }
    }
    pub fn start(
        &self,
        app: Arc<App>,
        app_id: u64,
        name: String,
        target: Option<AccountId>,
    ) -> Result<View, Failure> {
        let id = Uuid::now_v7();
        let (cancel, _) = tokio::sync::watch::channel(false);
        let session = Arc::new(Mutex::new(Session {
            id,
            app_id,
            name: name.trim().into(),
            target,
            expected: None,
            expected_user: None,
            state: State::Starting,
            error: None,
            qr: None,
            cookie: None,
            credentials: None,
            verified: false,
            new_account: None,
            attempts: 1,
            busy: true,
            expires: Instant::now() + self.ttl,
            expires_at: OffsetDateTime::now_utc()
                + time::Duration::try_from(self.ttl).unwrap_or(time::Duration::minutes(10)),
            cancel,
            account_id: None,
        }));
        {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            entries.retain(|_, s| {
                let s = lock(s);
                s.state == State::Saving || s.expires > Instant::now()
            });
            if entries.len() >= 32 {
                return Err(Failure::Capacity);
            }
            let current = lock(&session);
            if entries.values().any(|other| {
                let s = lock(other);
                (s.busy || s.state == State::Partial)
                    && (target.is_some() && s.target == target
                        || target.is_none() && s.target.is_none() && s.name == current.name)
            }) {
                return Err(Failure::Busy);
            }
            drop(current);
            entries.insert(id, session.clone());
        }
        let view = lock(&session).view();
        let expire = session.clone();
        app.runs.spawn(async move {
            let (deadline, mut cancel) = {
                let s = lock(&expire);
                (s.expires, s.cancel.subscribe())
            };
            if *cancel.borrow() {
                return;
            }
            tokio::select! { _=cancel.changed()=>{}, _=tokio::time::sleep_until(deadline.into())=> {
                let mut s=lock(&expire); if s.state!=State::Saving { s.stop(State::Expired); }
            }}
        });
        if !self.spawn(app, session, true) {
            return Err(Failure::ShuttingDown);
        }
        Ok(view)
    }
    fn find(&self, id: Uuid) -> Result<Shared, Failure> {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let s = entries.get(&id).ok_or(Failure::Missing)?.clone();
        {
            let session = lock(&s);
            if session.expires <= Instant::now() && session.state != State::Saving {
                return Err(Failure::Missing);
            }
        }
        Ok(s)
    }
    pub fn get(&self, id: Uuid) -> Result<View, Failure> {
        Ok(lock(&self.find(id)?).view())
    }
    pub fn cancel(&self, id: Uuid) -> Result<View, Failure> {
        let s = self.find(id)?;
        let mut s = lock(&s);
        if s.state == State::Saving {
            return Err(Failure::Saving);
        }
        if s.state != State::Authorized {
            s.stop(State::Cancelled);
        }
        Ok(s.view())
    }
    pub fn retry(&self, app: Arc<App>, id: Uuid) -> Result<View, Failure> {
        let session = self.find(id)?;
        let view = {
            let mut s = lock(&session);
            if !s.view().can_retry || s.busy {
                return Err(Failure::Retry);
            }
            s.busy = true;
            s.attempts += 1;
            s.state = State::Authorizing;
            s.error = None;
            s.view()
        };
        if !self.spawn(app, session, false) {
            return Err(Failure::ShuttingDown);
        }
        Ok(view)
    }
    pub fn shutdown(&self) {
        for s in self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
        {
            let mut s = lock(s);
            if s.state != State::Saving && s.state != State::Authorized {
                s.stop(State::Cancelled);
            }
        }
    }
    fn spawn(&self, app: Arc<App>, session: Shared, initial: bool) -> bool {
        let interval = self.poll_interval;
        let runs = app.runs.clone();
        let attempt = lock(&session).attempts;
        let guard = WorkerGuard(session.clone(), attempt);
        runs.spawn(async move {
            let _guard = guard;
            run(app, session, initial, interval).await
        })
    }
}
struct WorkerGuard(Shared, u8);
impl Drop for WorkerGuard {
    fn drop(&mut self) {
        let mut s = lock(&self.0);
        if s.busy && s.attempts == self.1 {
            s.stop(State::Cancelled);
        }
    }
}

async fn run(app: Arc<App>, session: Shared, initial: bool, interval: Duration) {
    let (deadline, mut cancel) = {
        let s = lock(&session);
        (s.expires, s.cancel.subscribe())
    };
    if *cancel.borrow() {
        return;
    }
    let work = async {
        if initial {
            tokio::time::timeout_at(
                (deadline.min(Instant::now() + Duration::from_secs(240))).into(),
                async {
                    prepare(&app, &session).await?;
                    receive_cookie(&app, &session, interval).await
                },
            )
            .await
            .map_err(|_| Failure::Missing)??;
        }
        authorize(&app, &session).await
    };
    let result = tokio::select! {
        biased;
        _=cancel.changed()=>return,
        _=tokio::time::sleep_until(deadline.into())=>{lock(&session).stop(State::Expired);return;},
        result=work=>result,
    };
    if let Err(error) = result {
        fail(&session, error);
        return;
    }
    // Cancellation is admitted only before this boundary. Never cancel an
    // in-flight COMMIT and then report that the operation did not happen.
    {
        let mut s = lock(&session);
        if *s.cancel.borrow() {
            return;
        }
        if s.expires <= Instant::now() {
            s.stop(State::Expired);
            return;
        }
        s.state = State::Saving;
    }
    match persist(&app, &session).await {
        Ok(id) => {
            let mut s = lock(&session);
            s.account_id = Some(id);
            s.state = State::Authorized;
            s.expires = s.expires.max(Instant::now() + Duration::from_secs(60));
            s.clear();
            s.busy = false;
            s.cancel.send_replace(true);
        }
        Err(error) => fail(&session, error),
    }
}
fn fail(session: &Shared, error: Failure) {
    let mut s = lock(session);
    if matches!(s.state, State::Cancelled | State::Expired) {
        return;
    }
    s.qr = None;
    s.error = Some(error);
    s.busy = false;
    if s.expires <= Instant::now() || matches!(error, Failure::Missing) {
        s.stop(State::Expired);
    } else if s.cookie.is_some()
        && !matches!(
            error,
            Failure::Identity | Failure::Stale | Failure::Account | Failure::Cookie
        )
    {
        s.state = State::Partial;
    } else {
        s.stop(State::Failed);
    }
}

async fn prepare(app: &App, session: &Shared) -> Result<(), Failure> {
    let (target, name) = {
        let s = lock(session);
        (s.target, s.name.clone())
    };
    let Some(id) = target else {
        if accounts::get_by_name(&app.pool, &name)
            .await
            .map_err(|_| Failure::Account)?
            .is_some()
        {
            return Err(Failure::Account);
        }
        return Ok(());
    };
    let row = accounts::get(&app.pool, id)
        .await
        .map_err(|_| Failure::Account)?
        .ok_or(Failure::Account)?;
    if row.driver_kind != DriverKind::Open115.as_str() {
        return Err(Failure::Account);
    }
    let mut version = row.token_version;
    let user = match account_auth::identity(&app.pool, id)
        .await
        .map_err(|_| Failure::UnknownIdentity)?
    {
        Some(user) => user,
        None => {
            // Legacy accounts with no identity pin require a current, successful
            // OpenAPI probe. An alias or a previously unverified Cookie is not evidence.
            let (credentials, token_version) = app
                .tokens
                .load_stored(id)
                .await
                .map_err(|_| Failure::UnknownIdentity)?;
            version = i64::try_from(token_version).map_err(|_| Failure::UnknownIdentity)?;
            let user = app
                .open115
                .probe(&credentials)
                .await
                .map_err(|_| Failure::UnknownIdentity)?
                .user_id;
            if !account_auth::bind_identity(&app.pool, id, version, &user)
                .await
                .map_err(|_| Failure::UnknownIdentity)?
            {
                return Err(Failure::Stale);
            }
            user
        }
    };
    let generation = events::source(&app.pool, id)
        .await
        .map_err(|_| Failure::Account)?
        .map(|s| s.generation);
    let mut s = lock(session);
    s.active()?;
    s.expected = Some(Expected {
        token_version: version,
        event_generation: generation,
    });
    s.expected_user = Some(user);
    Ok(())
}
async fn receive_cookie(app: &App, session: &Shared, interval: Duration) -> Result<(), Failure> {
    let ticket = app.events.client.qr_start().await?;
    {
        let mut s = lock(session);
        s.active()?;
        s.qr = Some(ticket.content.clone());
        s.state = State::Pending;
    }
    let mut failures = 0;
    loop {
        match app.events.client.qr_poll(&ticket).await {
            Ok(2) => break,
            Ok(1) => {
                let mut s = lock(session);
                s.active()?;
                s.state = State::Scanned;
            }
            Ok(-1 | -2) => return Err(Failure::Missing),
            Ok(0) => {}
            Err(EventError::Transport) => {
                failures += 1;
                if failures >= 3 {
                    return Err(Failure::Upstream);
                }
            }
            Err(e) => return Err(e.into()),
            _ => return Err(Failure::Upstream),
        }
        tokio::time::sleep(interval).await;
    }
    let cookie = app.events.client.qr_finish(&ticket).await?;
    if lock(session)
        .expected_user
        .as_deref()
        .is_some_and(|user| vane_cloud::account::verify_identity(cookie.user_id(), user).is_err())
    {
        return Err(Failure::Identity);
    }
    app.events.client.page(&cookie, 0).await?;
    let mut s = lock(session);
    s.active()?;
    s.qr = None;
    s.cookie = Some(cookie);
    s.state = State::Authorizing;
    Ok(())
}
async fn authorize(app: &App, session: &Shared) -> Result<(), Failure> {
    let (app_id, cookie, credentials, verified) = {
        let s = lock(session);
        (
            s.app_id,
            s.cookie.clone().ok_or(Failure::Cookie)?,
            s.credentials.clone(),
            s.verified,
        )
    };
    if verified {
        return Ok(());
    }
    let credentials = match credentials {
        Some(c) => c,
        None => {
            let (pkce, code) = app.open115.start_device_auth(app_id).await?;
            app.events.client.confirm_openapi(&cookie, &code).await?;
            let tokens = app.open115.exchange_device_token(&code, &pkce).await?;
            let now = OffsetDateTime::now_utc();
            let lifetime = i64::try_from(tokens.expires_in)
                .ok()
                .filter(|v| *v > 0 && *v <= 86400)
                .ok_or(Failure::OpenApi)?;
            let c = Credentials::new(
                tokens.access_token,
                tokens.refresh_token,
                now + time::Duration::seconds(lifetime),
                now + time::Duration::days(365),
            )
            .map_err(|_| Failure::OpenApi)?;
            {
                let mut s = lock(session);
                s.active()?;
                s.credentials = Some(c.clone());
            }
            c
        }
    };
    {
        let mut s = lock(session);
        s.active()?;
        s.state = State::Verifying;
    }
    let user = app.open115.probe(&credentials).await?.user_id;
    let mut s = lock(session);
    if vane_cloud::account::verify_identity(cookie.user_id(), &user).is_err()
        || s.expected_user
            .as_deref()
            .is_some_and(|expected| vane_cloud::account::verify_identity(expected, &user).is_err())
    {
        return Err(Failure::Identity);
    }
    s.active()?;
    s.verified = true;
    if s.target.is_none() && s.new_account.is_none() {
        s.new_account = Some(
            Account::register(&s.name, DriverKind::Open115, credentials)
                .map_err(|_| Failure::Account)?,
        );
    }
    Ok(())
}
async fn persist(app: &App, session: &Shared) -> Result<Uuid, Failure> {
    let (target, expected, account, credentials, cookie, sid) = {
        let s = lock(session);
        (
            s.target,
            s.expected.clone(),
            s.new_account.clone(),
            s.credentials.clone().ok_or(Failure::OpenApi)?,
            s.cookie.clone().ok_or(Failure::Cookie)?,
            s.id,
        )
    };
    let id = target
        .or_else(|| account.as_ref().map(Account::id))
        .ok_or(Failure::Account)?;
    let envelope = app
        .key
        .seal(
            cookie.secret().expose().as_bytes(),
            &RowAad::EventCookie(id),
        )
        .map_err(|_| Failure::Persistence)?;
    let event_lock = app
        .locks
        .try_acquire(LockDomain::AccountEvents, id.as_uuid())
        .await
        .map_err(|_| Failure::Persistence)?
        .ok_or(Failure::Persistence)?;
    let result = async {
        let token_lock = app
            .locks
            .try_acquire(LockDomain::AccountTokenRefresh, id.as_uuid())
            .await
            .map_err(|_| Failure::Persistence)?
            .ok_or(Failure::Persistence)?;
        let write = match target {
            Some(id) => Write::Existing {
                id,
                credentials: &credentials,
                expected: expected.as_ref().ok_or(Failure::Stale)?,
            },
            None => Write::New(account.as_ref().ok_or(Failure::Account)?),
        };
        let saved = account_auth::save(
            &app.pool,
            &app.key,
            write,
            cookie.user_id(),
            Some(&envelope),
            sid,
        )
        .await;
        let _ = token_lock.unlock().await;
        match saved {
            Ok(Saved::Applied) => Ok(id.as_uuid()),
            Ok(Saved::Stale) => Err(Failure::Stale),
            Ok(Saved::IdentityMismatch) => Err(Failure::Identity),
            Err(_) => Err(Failure::Persistence),
        }
    }
    .await;
    let _ = event_lock.unlock().await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_worker_cleanup_cannot_cancel_a_new_retry() {
        let (cancel, _) = tokio::sync::watch::channel(false);
        let session = Arc::new(Mutex::new(Session {
            id: Uuid::now_v7(),
            app_id: 1,
            name: "test".into(),
            target: None,
            expected: None,
            expected_user: None,
            state: State::Authorizing,
            error: None,
            qr: None,
            cookie: None,
            credentials: None,
            verified: false,
            new_account: None,
            attempts: 2,
            busy: true,
            expires: Instant::now() + Duration::from_secs(60),
            expires_at: OffsetDateTime::now_utc() + time::Duration::minutes(1),
            cancel,
            account_id: None,
        }));
        drop(WorkerGuard(session.clone(), 1));
        assert_eq!(lock(&session).state, State::Authorizing);
        assert!(!*lock(&session).cancel.borrow());
        drop(WorkerGuard(session.clone(), 2));
        assert_eq!(lock(&session).state, State::Cancelled);
        assert!(*lock(&session).cancel.borrow());
    }
}

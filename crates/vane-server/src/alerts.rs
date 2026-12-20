//! Periodic delivery of actionable conditions for self-hosted installations.
use std::{borrow::Cow, sync::Mutex, time::Duration};

use reqwest::{Client, StatusCode};
use serde::Serialize;
use sqlx::PgPool;
use time::OffsetDateTime;
use tokio::sync::{mpsc, watch};
use vane_core::{alert::AlertFormat, config::StaticConfig, secret::SecretString};
use vane_db::repos::alerts::{self, AlertKind, Claim};

const POLL: Duration = Duration::from_secs(60);
const POSITIVE_QUEUE_CAPACITY: usize = 64;

#[derive(Clone, PartialEq, Eq)]
struct Destination {
    url: SecretString,
    format: AlertFormat,
    recipient: Option<SecretString>,
}

#[derive(Clone, PartialEq, Eq)]
struct AlertSettings {
    destination: Option<Destination>,
    notify_sync_completed: bool,
    notify_organizer_completed: bool,
}

impl AlertSettings {
    fn from_config(cfg: &StaticConfig) -> Self {
        Self {
            destination: Destination::from_config(cfg),
            notify_sync_completed: cfg.alert_notify_sync_completed,
            notify_organizer_completed: cfg.alert_notify_organizer_completed,
        }
    }
}

/// Summary of one completed sync run eligible for a positive daily notice.
#[derive(Debug, Clone)]
pub(crate) struct SyncCompletedNotice {
    pub task_id: uuid::Uuid,
    pub task_name: String,
    pub run_id: uuid::Uuid,
    pub created: u64,
    pub moved: u64,
    pub updated: u64,
    pub rewritten: u64,
    pub deleted: u64,
    pub errors: u64,
}

impl SyncCompletedNotice {
    fn changed_count(&self) -> u64 {
        self.created
            .saturating_add(self.moved)
            .saturating_add(self.updated)
            .saturating_add(self.rewritten)
            .saturating_add(self.deleted)
    }
}

/// Summary of one completed live organizer execution.
#[derive(Debug, Clone)]
pub(crate) struct OrganizerCompletedNotice {
    pub execution_id: uuid::Uuid,
    pub moved_files: usize,
    pub target_folders: usize,
}

enum PositiveNotice {
    Sync(SyncCompletedNotice),
    Organizer(OrganizerCompletedNotice),
}

#[derive(Serialize)]
pub(crate) struct NotificationTest {
    pub success: bool,
    pub code: &'static str,
    pub message: &'static str,
    pub http_status: Option<u16>,
}

/// One explicit test send, with the same bounded business receipt parser as
/// alerts. It never claims or acknowledges an operational alert and never retries.
pub(crate) async fn test_notification(
    client: &Client,
    policy: &vane_core::operator::NotificationPolicy,
) -> NotificationTest {
    let mut result = NotificationTest {
        success: false,
        code: "disabled",
        message: "通知尚未启用",
        http_status: None,
    };
    let Some(url) = policy.url().filter(|_| policy.enabled()) else {
        return result;
    };
    let destination = Destination {
        url: url.clone(),
        format: policy.format(),
        recipient: policy.recipient().cloned(),
    };
    let message = Message {
        event: "notification_test",
        entity_type: "system",
        entity_id: uuid::Uuid::nil(),
        entity_name: "Vane 通知测试",
        observed_at: OffsetDateTime::now_utc(),
        action: Cow::Borrowed("这是一条手动测试通知，用于确认接收地址和业务回执。"),
        expires_at: None,
        pending_count: None,
        summary: None,
        title: None,
    };
    let Some(payload) = payload(&destination, &message) else {
        return result;
    };
    match client
        .post(url.expose())
        .timeout(Duration::from_secs(5))
        .json(&payload)
        .send()
        .await
    {
        Ok(response) => {
            result.http_status = Some(response.status().as_u16());
            let http_ok = response.status().is_success();
            result.success = response_success(destination.format, response).await;
            (result.code, result.message) = if result.success {
                ("sent", "通知测试发送成功，接收方已确认")
            } else if http_ok {
                (
                    "business_rejected",
                    "接收方未返回有效的成功回执，请检查机器人配置",
                )
            } else {
                (
                    "http_rejected",
                    "接收方拒绝了通知请求，请检查接收地址和权限",
                )
            };
        }
        Err(_) => {
            result.code = "transport_failed";
            result.message = "通知发送超时或连接失败，请检查网络和接收地址";
        }
    }
    result
}
impl Destination {
    fn from_config(cfg: &StaticConfig) -> Option<Self> {
        cfg.alert_webhook_url.clone().map(|url| Self {
            url,
            format: cfg.alert_format,
            recipient: cfg.alert_recipient.clone(),
        })
    }
}

/// Dropping or reconfiguring the source cancels the current polling cycle.
/// Its short database lease makes an interrupted delivery eligible again.
pub(crate) struct AlertWorker {
    settings: watch::Sender<AlertSettings>,
    positive: mpsc::Sender<PositiveNotice>,
    handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl AlertWorker {
    pub fn spawn(pool: PgPool, cfg: &StaticConfig) -> Result<Self, reqwest::Error> {
        let client = Client::builder()
            .timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let (settings, mut changes) = watch::channel(AlertSettings::from_config(cfg));
        let (positive, mut rx) = mpsc::channel::<PositiveNotice>(POSITIVE_QUEUE_CAPACITY);
        let handle = tokio::spawn(async move {
            let mut next_poll = tokio::time::Instant::now();
            loop {
                let current = changes.borrow_and_update().clone();
                if let Some(url) = current.destination.clone() {
                    tokio::select! {
                        biased;
                        changed = changes.changed() => {
                            if changed.is_err() {
                                break;
                            }
                            next_poll = tokio::time::Instant::now();
                        }
                        notice = rx.recv() => {
                            let Some(notice) = notice else { break; };
                            if vane_db::repos::recovery::allowed(&pool).await.unwrap_or(false) {
                                deliver_positive(&client, &current, &url, notice).await;
                            }
                        }
                        () = tokio::time::sleep_until(next_poll) => {
                            if vane_db::repos::recovery::allowed(&pool).await.unwrap_or(false)
                                && let Err(e) = poll(&pool, &client, &url).await
                            {
                                tracing::warn!(error = %e, "operator alert database poll failed");
                            }
                            next_poll = tokio::time::Instant::now() + POLL;
                        }
                    }
                } else {
                    tokio::select! {
                        biased;
                        changed = changes.changed() => {
                            if changed.is_err() {
                                break;
                            }
                            next_poll = tokio::time::Instant::now();
                        }
                        notice = rx.recv() => {
                            if notice.is_none() {
                                break;
                            }
                        }
                    }
                }
            }
        });
        Ok(Self {
            settings,
            positive,
            handle: Mutex::new(Some(handle)),
        })
    }

    pub fn configure(&self, cfg: &StaticConfig) {
        let next = AlertSettings::from_config(cfg);
        self.settings.send_if_modified(|current| {
            if *current == next {
                return false;
            }
            *current = next;
            true
        });
    }

    pub fn notify_sync_completed(&self, notice: SyncCompletedNotice) {
        let current = self.settings.borrow();
        if current.destination.is_none()
            || !current.notify_sync_completed
            || notice.changed_count() == 0
        {
            return;
        }
        drop(current);
        let _ = self.positive.try_send(PositiveNotice::Sync(notice));
    }

    pub fn notify_organizer_completed(&self, notice: OrganizerCompletedNotice) {
        let current = self.settings.borrow();
        if current.destination.is_none() || !current.notify_organizer_completed {
            return;
        }
        drop(current);
        let _ = self.positive.try_send(PositiveNotice::Organizer(notice));
    }

    pub fn stop(&self) {
        if let Some(handle) = self
            .handle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            handle.abort();
        }
    }

    pub async fn join_until(&self, deadline: tokio::time::Instant) {
        let handle = self.handle.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = handle {
            crate::app::join_until(handle, deadline).await;
        }
    }
}

impl Drop for AlertWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn poll(pool: &PgPool, client: &Client, url: &Destination) -> Result<(), vane_db::DbError> {
    // Round robin so a stream of newly frozen tasks cannot starve account alerts.
    for _ in 0..16 {
        let mut found = false;
        for kind in AlertKind::ALL {
            if let Some(claim) = alerts::claim(pool, kind).await? {
                found = true;
                if deliver(client, url, &Message::new(kind, &claim)).await {
                    alerts::acknowledge(pool, kind, &claim).await?;
                }
            }
        }
        if let Some(claim) = alerts::claim_organizer(pool).await? {
            found = true;
            let message = Message::organizer(&claim);
            let delivered = deliver(client, url, &message).await;
            alerts::finish_organizer(pool, &claim, delivered).await?;
        }
        if !found {
            break;
        }
    }
    Ok(())
}

async fn deliver_positive(
    client: &Client,
    settings: &AlertSettings,
    url: &Destination,
    notice: PositiveNotice,
) {
    match notice {
        PositiveNotice::Sync(sync)
            if settings.notify_sync_completed && sync.changed_count() > 0 =>
        {
            let msg = Message::sync_completed(&sync);
            let _ = deliver(client, url, &msg).await;
        }
        PositiveNotice::Organizer(org) if settings.notify_organizer_completed => {
            let msg = Message::organizer_completed(&org);
            let _ = deliver(client, url, &msg).await;
        }
        _ => {}
    }
}

#[derive(Serialize)]
struct Message<'a> {
    event: &'static str,
    entity_type: &'static str,
    entity_id: uuid::Uuid,
    entity_name: &'a str,
    #[serde(with = "time::serde::rfc3339")]
    observed_at: OffsetDateTime,
    action: Cow<'a, str>,
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    expires_at: Option<OffsetDateTime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<serde_json::Value>,
    #[serde(skip)]
    title: Option<&'static str>,
}

impl<'a> Message<'a> {
    fn sync_completed(notice: &'a SyncCompletedNotice) -> Self {
        let mut parts = Vec::new();
        if notice.created > 0 {
            parts.push(format!("新增 {}", notice.created));
        }
        if notice.updated > 0 || notice.rewritten > 0 {
            parts.push(format!(
                "更新 {}",
                notice.updated.saturating_add(notice.rewritten)
            ));
        }
        if notice.moved > 0 {
            parts.push(format!("移动 {}", notice.moved));
        }
        if notice.deleted > 0 {
            parts.push(format!("清理 {}", notice.deleted));
        }
        let mut text = format!("入库完成：{}", parts.join("、"));
        if notice.errors > 0 {
            text.push_str(&format!("（异常 {}）", notice.errors));
        }
        Self {
            event: "sync_completed",
            entity_type: "task",
            entity_id: notice.task_id,
            entity_name: &notice.task_name,
            observed_at: OffsetDateTime::now_utc(),
            action: Cow::Owned(text),
            expires_at: None,
            pending_count: None,
            summary: Some(serde_json::json!({
                "run_id": notice.run_id,
                "created": notice.created,
                "updated": notice.updated.saturating_add(notice.rewritten),
                "moved": notice.moved,
                "deleted": notice.deleted,
                "errors": notice.errors,
            })),
            title: Some("Vane 入库完成"),
        }
    }

    fn organizer_completed(notice: &'a OrganizerCompletedNotice) -> Self {
        let text = format!(
            "整理归档完成：已处理 {} 个文件，归入 {} 个目标目录并已交接入库。",
            notice.moved_files, notice.target_folders
        );
        Self {
            event: "organizer_completed",
            entity_type: "organizer_execution",
            entity_id: notice.execution_id,
            entity_name: "收件箱整理",
            observed_at: OffsetDateTime::now_utc(),
            action: Cow::Owned(text),
            expires_at: None,
            pending_count: None,
            summary: Some(serde_json::json!({
                "moved_files": notice.moved_files,
                "target_folders": notice.target_folders,
            })),
            title: Some("Vane 整理完成"),
        }
    }

    fn organizer(claim: &'a Claim) -> Self {
        Self {
            event: "organizer_needs_review",
            entity_type: "organizer_execution",
            entity_id: claim.id,
            entity_name: &claim.name,
            observed_at: OffsetDateTime::now_utc(),
            action: Cow::Borrowed("整理或后续入库需要核对，请在收件箱查看执行记录和同步状态。"),
            expires_at: None,
            pending_count: None,
            summary: None,
            title: None,
        }
    }

    fn new(kind: AlertKind, claim: &'a Claim) -> Self {
        let (event, entity_type, action) = match kind {
            AlertKind::RefreshExpiring => (
                "refresh_token_expiring",
                "account",
                "在管理台的网盘账号页面重新扫码授权。",
            ),
            AlertKind::ReauthRequired => (
                "reauth_required",
                "account",
                "在管理台重新授权此账号以恢复同步和播放。",
            ),
            AlertKind::PendingDeletes => (
                "pending_deletes",
                "task",
                "在管理台的删除审批页面核对该任务的冻结条目。",
            ),
            AlertKind::EventAuthRequired => (
                "event_auth_required",
                "account",
                "115 事件 Cookie 已失效，事件采集已自动停用；请在账号事件设置中更新 Cookie。",
            ),
            AlertKind::EventCoverageGap => (
                "event_coverage_gap",
                "account",
                "115 事件采集存在超过 24 小时的观察缺口；请恢复采集、手动扫描受影响目录并确认缺口提示。",
            ),
            AlertKind::EventNeedsReview => (
                "event_needs_review",
                "task",
                "115 事件有待核对提示；请在任务事件列表定位目录，手动扫描后重试或移除已核对提示。",
            ),
        };
        Self {
            event,
            entity_type,
            entity_id: claim.id,
            entity_name: &claim.name,
            observed_at: OffsetDateTime::now_utc(),
            action: Cow::Borrowed(action),
            expires_at: claim.expires_at,
            pending_count: claim.pending_count,
            summary: None,
            title: None,
        }
    }
}

/// Retry transient failures only. URL, response body and transport error
/// strings may contain receiver credentials and are never logged.
async fn deliver(client: &Client, destination: &Destination, message: &Message<'_>) -> bool {
    let Some(payload) = payload(destination, message) else {
        return false;
    };
    for attempt in 0..3 {
        let response = client
            .post(destination.url.expose())
            .json(&payload)
            .send()
            .await;
        let status = response.as_ref().ok().map(|r| r.status());
        if let Ok(response) = response
            && response_success(destination.format, response).await
        {
            return true;
        }
        let transient = status.is_none_or(|s| {
            s.is_server_error()
                || matches!(
                    s,
                    StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
                )
        });
        if !transient || attempt == 2 {
            tracing::warn!(event = message.event, entity = %message.entity_id, status = status.map(|s| s.as_u16()), attempts = attempt + 1, "operator alert delivery deferred");
            return false;
        }
        tokio::time::sleep(Duration::from_secs(if attempt == 0 { 1 } else { 4 })).await;
    }
    false
}

fn payload(destination: &Destination, message: &Message<'_>) -> Option<serde_json::Value> {
    use serde_json::json;
    let title = message.title.unwrap_or("Vane 运维提醒");
    let mut text = format!(
        "{title}\n{}：{}\n{}\nID: {}",
        message.entity_type, message.entity_name, message.action, message.entity_id
    );
    if let Some(count) = message.pending_count {
        let label = if message.event == "event_needs_review" {
            "待核对"
        } else {
            "待审批"
        };
        text.push_str(&format!("\n{label}：{count}"));
    }
    if let Some(expires) = message.expires_at {
        text.push_str(&format!("\n凭据到期：{expires}"));
    }
    // The smallest supported text limit is WeCom's 2048-byte text body.
    if text.len() > 1800 {
        let mut end = 1800;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    Some(match destination.format {
        AlertFormat::Webhook => serde_json::to_value(message).ok()?,
        AlertFormat::Telegram => {
            json!({"chat_id":destination.recipient.as_ref()?.expose(),"text":text,"disable_web_page_preview":true})
        }
        AlertFormat::Feishu => json!({"msg_type":"text","content":{"text":text}}),
        AlertFormat::Wecom | AlertFormat::Dingtalk => {
            json!({"msgtype":"text","text":{"content":text}})
        }
        AlertFormat::Bark => {
            let mut value = json!({"title":title,"body":text,"group":"Vane"});
            if let Some(key) = &destination.recipient {
                value["device_key"] = json!(key.expose());
            }
            value
        }
        AlertFormat::Gotify => json!({"title":title,"message":text,"priority":5}),
    })
}

async fn response_success(format: AlertFormat, mut response: reqwest::Response) -> bool {
    if !response.status().is_success() {
        return false;
    }
    if format == AlertFormat::Webhook {
        return true;
    }
    let mut bytes = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if bytes.len() + chunk.len() <= 64 * 1024 => {
                bytes.extend_from_slice(&chunk)
            }
            Ok(None) => break,
            _ => return false,
        }
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    match format {
        AlertFormat::Webhook => true,
        AlertFormat::Telegram => value["ok"].as_bool() == Some(true),
        AlertFormat::Feishu => {
            value
                .get("code")
                .or_else(|| value.get("StatusCode"))
                .and_then(serde_json::Value::as_i64)
                == Some(0)
        }
        AlertFormat::Wecom | AlertFormat::Dingtalk => value["errcode"].as_i64() == Some(0),
        AlertFormat::Bark => value["code"].as_i64() == Some(200),
        AlertFormat::Gotify => value["id"].as_u64().is_some_and(|id| id > 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wiremock::{
        Mock, MockServer, Request, ResponseTemplate,
        matchers::{method, path},
    };

    #[tokio::test]
    async fn manual_notification_reports_failures_once_and_never_returns_receiver_data() {
        let server = MockServer::start().await;
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        for (endpoint, response, expected) in [
            (
                "/ok",
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"ok":true})),
                "sent",
            ),
            (
                "/business",
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"ok":false,"description":"PRIVATE"})),
                "business_rejected",
            ),
            (
                "/large",
                ResponseTemplate::new(200).set_body_string("PRIVATE".repeat(10000)),
                "business_rejected",
            ),
            (
                "/http",
                ResponseTemplate::new(503).set_body_string("PRIVATE"),
                "http_rejected",
            ),
            (
                "/redirect",
                ResponseTemplate::new(307)
                    .insert_header("Location", format!("{}/ok", server.uri())),
                "http_rejected",
            ),
            (
                "/timeout",
                ResponseTemplate::new(200).set_delay(Duration::from_secs(6)),
                "transport_failed",
            ),
        ] {
            Mock::given(method("POST"))
                .and(path(endpoint))
                .respond_with(response)
                .expect(1)
                .mount(&server)
                .await;
            let policy = vane_core::operator::NotificationPolicy::new(
                true,
                AlertFormat::Telegram,
                Some(SecretString::new(format!("{}{endpoint}", server.uri()))),
                Some(SecretString::new("PRIVATE-chat")),
            )
            .unwrap();
            let result = test_notification(&client, &policy).await;
            assert_eq!(result.code, expected);
            assert_eq!(result.success, expected == "sent");
            let result = serde_json::to_string(&result).unwrap();
            assert!(!result.contains("PRIVATE") && !result.contains(&server.uri()));
        }
        let disabled =
            vane_core::operator::NotificationPolicy::new(false, AlertFormat::Webhook, None, None)
                .unwrap();
        assert_eq!(test_notification(&client, &disabled).await.code, "disabled");
        server.verify().await;
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 6);
    }

    #[tokio::test]
    async fn event_alerts_send_actionable_payloads_without_credentials() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(204))
            .expect(3)
            .mount(&server)
            .await;
        let client = Client::new();
        let claim = Claim {
            id: uuid::Uuid::now_v7(),
            name: "事件测试".into(),
            expires_at: None,
            pending_count: Some(7),
            claimed_until: OffsetDateTime::now_utc(),
        };
        let destination = Destination {
            url: SecretString::new(server.uri()),
            format: AlertFormat::Webhook,
            recipient: None,
        };
        for (kind, event, entity) in [
            (
                AlertKind::EventAuthRequired,
                "event_auth_required",
                "account",
            ),
            (AlertKind::EventCoverageGap, "event_coverage_gap", "account"),
            (AlertKind::EventNeedsReview, "event_needs_review", "task"),
        ] {
            let message = Message::new(kind, &claim);
            assert_eq!(message.event, event);
            assert_eq!(message.entity_type, entity);
            assert!(deliver(&client, &destination, &message).await);
        }
        let messages = server.received_requests().await.unwrap();
        for request in messages {
            let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
            assert_eq!(body["entity_id"], claim.id.to_string());
            assert!(body["action"].as_str().unwrap().contains("115"));
            assert!(body.get("cookie").is_none());
            assert!(body.get("expires_at").is_none());
        }
        let text = payload(
            &Destination {
                format: AlertFormat::Gotify,
                ..destination
            },
            &Message::new(AlertKind::EventNeedsReview, &claim),
        )
        .unwrap();
        assert!(text["message"].as_str().unwrap().contains("待核对：7"));
        assert!(!text["message"].as_str().unwrap().contains("待审批"));
    }

    #[tokio::test]
    async fn formatted_receivers_require_business_acknowledgements_and_send_native_payloads() {
        use serde_json::json;
        let claim = Claim {
            id: uuid::Uuid::now_v7(),
            name: "媒体任务".into(),
            expires_at: None,
            pending_count: Some(5),
            claimed_until: OffsetDateTime::now_utc(),
        };
        let message = Message::new(AlertKind::PendingDeletes, &claim);
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        for (format, success, failure, field) in [
            (
                AlertFormat::Telegram,
                json!({"ok":true}),
                json!({"ok":false}),
                "/text",
            ),
            (
                AlertFormat::Feishu,
                json!({"code":0}),
                json!({"code":1}),
                "/content/text",
            ),
            (
                AlertFormat::Wecom,
                json!({"errcode":0}),
                json!({"errcode":40001}),
                "/text/content",
            ),
            (
                AlertFormat::Dingtalk,
                json!({"errcode":0}),
                json!({"errcode":310000}),
                "/text/content",
            ),
            (
                AlertFormat::Bark,
                json!({"code":200}),
                json!({"code":400}),
                "/body",
            ),
            (
                AlertFormat::Gotify,
                json!({"id":1}),
                json!({"error":"invalid token"}),
                "/message",
            ),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/receiver"))
                .respond_with(ResponseTemplate::new(200).set_body_json(success))
                .expect(1)
                .mount(&server)
                .await;
            let destination = Destination {
                url: SecretString::new(format!("{}/receiver", server.uri())),
                format,
                recipient: Some(SecretString::new("receiver-marker")),
            };
            assert!(deliver(&client, &destination, &message).await, "{format:?}");
            let requests = server.received_requests().await.unwrap();
            let sent: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
            let text = sent
                .pointer(field)
                .and_then(serde_json::Value::as_str)
                .unwrap();
            assert!(text.contains("Vane") && text.contains("媒体任务") && text.contains("5"));
            if format == AlertFormat::Telegram {
                assert_eq!(sent["chat_id"], "receiver-marker");
            }
            if format == AlertFormat::Bark {
                assert_eq!(sent["device_key"], "receiver-marker");
            }
            Mock::given(method("POST"))
                .and(path("/failure"))
                .respond_with(ResponseTemplate::new(200).set_body_json(failure))
                .expect(1)
                .mount(&server)
                .await;
            let destination = Destination {
                url: SecretString::new(format!("{}/failure", server.uri())),
                ..destination
            };
            assert!(
                !deliver(&client, &destination, &message).await,
                "{format:?}"
            );
        }
    }

    #[tokio::test]
    async fn webhook_retries_transient_failures_and_keeps_a_stable_json_payload() {
        let receiver = MockServer::start().await;
        let count = AtomicUsize::new(0);
        Mock::given(method("POST"))
            .and(path("/secret-receiver"))
            .respond_with(move |_: &Request| {
                let first = count.fetch_add(1, Ordering::SeqCst) == 0;
                ResponseTemplate::new(if first { 503 } else { 204 })
            })
            .expect(2)
            .mount(&receiver)
            .await;
        let claim = Claim {
            id: uuid::Uuid::now_v7(),
            name: "movies".into(),
            expires_at: None,
            pending_count: Some(32),
            claimed_until: OffsetDateTime::now_utc(),
        };
        let msg = Message::new(AlertKind::PendingDeletes, &claim);
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let endpoint = Destination {
            url: SecretString::new(format!("{}/secret-receiver", receiver.uri())),
            format: AlertFormat::Webhook,
            recipient: None,
        };
        assert!(deliver(&client, &endpoint, &msg).await);
        let requests = receiver.received_requests().await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(requests[0].body, requests[1].body);
        assert_eq!(body["event"], "pending_deletes");
        assert_eq!(body["entity_id"], claim.id.to_string());
        assert_eq!(body["pending_count"], 32);
        assert!(body.get("expires_at").is_none());
        assert!(!body.to_string().contains("secret-receiver"));
        assert!(
            OffsetDateTime::parse(
                body["observed_at"].as_str().unwrap(),
                &time::format_description::well_known::Rfc3339
            )
            .is_ok()
        );
        Mock::given(path("/redirect"))
            .respond_with(
                ResponseTemplate::new(307)
                    .insert_header("Location", format!("{}/secret-receiver", receiver.uri())),
            )
            .expect(1)
            .mount(&receiver)
            .await;
        assert!(
            !deliver(
                &client,
                &Destination {
                    url: SecretString::new(format!("{}/redirect", receiver.uri())),
                    format: AlertFormat::Webhook,
                    recipient: None
                },
                &msg
            )
            .await
        );
    }

    #[tokio::test]
    async fn positive_completion_notices_deliver_structured_summaries_and_skip_empty_runs() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/hook"))
            .respond_with(ResponseTemplate::new(204))
            .expect(2)
            .mount(&server)
            .await;
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let dest = Destination {
            url: SecretString::new(format!("{}/hook", server.uri())),
            format: AlertFormat::Webhook,
            recipient: None,
        };
        let settings = AlertSettings {
            destination: Some(dest.clone()),
            notify_sync_completed: true,
            notify_organizer_completed: true,
        };
        // Zero-change sync run produces no notification.
        deliver_positive(
            &client,
            &settings,
            &dest,
            PositiveNotice::Sync(SyncCompletedNotice {
                task_id: uuid::Uuid::now_v7(),
                task_name: "剧集库".into(),
                run_id: uuid::Uuid::now_v7(),
                created: 0,
                moved: 0,
                updated: 0,
                rewritten: 0,
                deleted: 0,
                errors: 0,
            }),
        )
        .await;
        // Non-empty sync run delivers structured counts.
        let task_id = uuid::Uuid::now_v7();
        let run_id = uuid::Uuid::now_v7();
        deliver_positive(
            &client,
            &settings,
            &dest,
            PositiveNotice::Sync(SyncCompletedNotice {
                task_id,
                task_name: "剧集库".into(),
                run_id,
                created: 4,
                moved: 1,
                updated: 2,
                rewritten: 0,
                deleted: 0,
                errors: 0,
            }),
        )
        .await;
        // Organizer completion delivers counts without leaking filenames or rule names.
        let exec_id = uuid::Uuid::now_v7();
        deliver_positive(
            &client,
            &settings,
            &dest,
            PositiveNotice::Organizer(OrganizerCompletedNotice {
                execution_id: exec_id,
                moved_files: 6,
                target_folders: 2,
            }),
        )
        .await;
        // Disabled switches suppress delivery completely.
        let disabled = AlertSettings {
            destination: Some(dest.clone()),
            notify_sync_completed: false,
            notify_organizer_completed: false,
        };
        deliver_positive(
            &client,
            &disabled,
            &dest,
            PositiveNotice::Organizer(OrganizerCompletedNotice {
                execution_id: exec_id,
                moved_files: 3,
                target_folders: 1,
            }),
        )
        .await;
        server.verify().await;
        let requests = server.received_requests().await.unwrap();
        let sync_body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(sync_body["event"], "sync_completed");
        assert_eq!(sync_body["entity_id"], task_id.to_string());
        assert_eq!(sync_body["summary"]["created"], 4);
        assert_eq!(sync_body["summary"]["updated"], 2);
        assert_eq!(sync_body["summary"]["moved"], 1);
        assert!(sync_body["action"].as_str().unwrap().contains("新增 4"));
        let org_body: serde_json::Value = serde_json::from_slice(&requests[1].body).unwrap();
        assert_eq!(org_body["event"], "organizer_completed");
        assert_eq!(org_body["entity_id"], exec_id.to_string());
        assert_eq!(org_body["entity_name"], "收件箱整理");
        assert_eq!(org_body["summary"]["moved_files"], 6);
        assert_eq!(org_body["summary"]["target_folders"], 2);
        // Native text channels get positive titles.
        let tg = payload(
            &Destination {
                format: AlertFormat::Telegram,
                recipient: Some(SecretString::new("-100123")),
                ..dest
            },
            &Message::organizer_completed(&OrganizerCompletedNotice {
                execution_id: exec_id,
                moved_files: 6,
                target_folders: 2,
            }),
        )
        .unwrap();
        assert!(tg["text"].as_str().unwrap().starts_with("Vane 整理完成\n"));
    }
}

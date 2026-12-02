//! Periodic delivery of actionable conditions for self-hosted installations.
use std::time::Duration;

use reqwest::{Client, StatusCode};
use serde::Serialize;
use sqlx::PgPool;
use time::OffsetDateTime;
use tokio::sync::watch;
use vane_core::secret::SecretString;
use vane_db::repos::alerts::{self, AlertKind, Claim};

const POLL: Duration = Duration::from_secs(60);

/// Dropping or reconfiguring the source cancels the current polling cycle.
/// Its short database lease makes an interrupted delivery eligible again.
pub(crate) struct AlertWorker {
    endpoint: watch::Sender<Option<SecretString>>,
    handle: tokio::task::JoinHandle<()>,
}

impl AlertWorker {
    pub fn spawn(pool: PgPool, endpoint: Option<SecretString>) -> Result<Self, reqwest::Error> {
        let client = Client::builder()
            .timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let (endpoint, mut changes) = watch::channel(endpoint);
        let handle = tokio::spawn(async move {
            loop {
                let current = changes.borrow_and_update().clone();
                tokio::select! {
                    biased;
                    changed = changes.changed() => if changed.is_err() { break; },
                    () = async {
                        if let Some(url) = current {
                            if let Err(e) = poll(&pool, &client, &url).await {
                                tracing::warn!(error = %e, "operator alert database poll failed");
                            }
                            tokio::time::sleep(POLL).await;
                        } else {
                            std::future::pending().await
                        }
                    } => {}
                }
            }
        });
        Ok(Self { endpoint, handle })
    }

    pub fn configure(&self, url: Option<SecretString>) {
        self.endpoint.send_if_modified(|current| {
            if *current == url {
                return false;
            }
            *current = url;
            true
        });
    }

    pub fn stop(&self) {
        self.handle.abort();
    }
}

impl Drop for AlertWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn poll(pool: &PgPool, client: &Client, url: &SecretString) -> Result<(), vane_db::DbError> {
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
        if !found {
            break;
        }
    }
    Ok(())
}

#[derive(Serialize)]
struct Message<'a> {
    event: &'static str,
    entity_type: &'static str,
    entity_id: uuid::Uuid,
    entity_name: &'a str,
    #[serde(with = "time::serde::rfc3339")]
    observed_at: OffsetDateTime,
    action: &'static str,
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    expires_at: Option<OffsetDateTime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_count: Option<i64>,
}

impl<'a> Message<'a> {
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
        };
        Self {
            event,
            entity_type,
            entity_id: claim.id,
            entity_name: &claim.name,
            observed_at: OffsetDateTime::now_utc(),
            action,
            expires_at: claim.expires_at,
            pending_count: claim.pending_count,
        }
    }
}

/// Retry transient failures only. URL, response body and transport error
/// strings may contain receiver credentials and are never logged.
async fn deliver(client: &Client, url: &SecretString, message: &Message<'_>) -> bool {
    for attempt in 0..3 {
        let response = client.post(url.expose()).json(message).send().await;
        let status = response.as_ref().ok().map(|r| r.status());
        if status.is_some_and(|s| s.is_success()) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wiremock::{
        Mock, MockServer, Request, ResponseTemplate,
        matchers::{method, path},
    };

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
        let endpoint = SecretString::new(format!("{}/secret-receiver", receiver.uri()));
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
                &SecretString::new(format!("{}/redirect", receiver.uri())),
                &msg
            )
            .await
        );
    }
}

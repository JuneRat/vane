//! Base URLs and the shared HTTP client for the 115 Open Platform.

use std::time::Duration;

use reqwest::{Client, RequestBuilder, StatusCode, header::HeaderMap};
use vane_core::secret::SecretString;

use crate::DriverError;

/// Base URLs per API family (architecture.md §5.1, verified in Wave 0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Open115Bases {
    /// `https://passportapi.115.com` — device-code start/exchange, refresh.
    pub auth: String,
    /// `https://qrcodeapi.115.com` — QR status long-poll.
    pub poll: String,
    /// `https://proapi.115.com` — `/open/ufile/*`, `/open/user/info`.
    pub api: String,
}

impl Open115Bases {
    /// Official hosts.
    #[must_use]
    pub fn production() -> Self {
        Self {
            auth: "https://passportapi.115.com".into(),
            poll: "https://qrcodeapi.115.com".into(),
            api: "https://proapi.115.com".into(),
        }
    }

    /// Every family pointed at one base (wiremock).
    #[must_use]
    pub fn all(base: &str) -> Self {
        let b = base.trim_end_matches('/').to_owned();
        Self {
            auth: b.clone(),
            poll: b.clone(),
            api: b,
        }
    }
}

/// Client with redirects disabled and rustls only (architecture.md §1.2).
pub struct HttpClient {
    client: Client,
    pub traffic: crate::traffic::Gate,
    pub bases: Open115Bases,
}

impl std::fmt::Debug for HttpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpClient")
            .field("bases", &self.bases)
            .finish_non_exhaustive()
    }
}

/// Total request timeout for ordinary calls.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

impl HttpClient {
    /// Build the client. `redirect::Policy::none()` is mandatory: 302s must be
    /// inspected, not followed — so a failed build is an error, never a silent
    /// fallback to a default client that would follow redirects.
    pub fn new(bases: Open115Bases) -> Result<Self, DriverError> {
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(CALL_TIMEOUT)
            .build()
            .map_err(|e| DriverError::Transport(format!("building HTTP client: {e}")))?;
        Ok(Self {
            client,
            bases,
            traffic: Default::default(),
        })
    }

    /// Authorised GET against the API family.
    pub fn api_get(&self, access_token: &SecretString, path: &str) -> RequestBuilder {
        self.client
            .get(format!("{}{path}", self.bases.api))
            .bearer_auth(access_token.expose())
    }

    /// Authorised POST (form) against the API family.
    pub fn api_post_form(&self, access_token: &SecretString, path: &str) -> RequestBuilder {
        self.client
            .post(format!("{}{path}", self.bases.api))
            .bearer_auth(access_token.expose())
    }

    /// Unauthenticated POST (form) against the auth family.
    pub fn auth_post_form(&self, path: &str) -> RequestBuilder {
        self.client.post(format!("{}{path}", self.bases.auth))
    }

    /// Unauthenticated GET against the poll family with a long-poll timeout.
    pub fn poll_get(&self, path: &str) -> RequestBuilder {
        self.client
            .get(format!("{}{path}", self.bases.poll))
            .timeout(Duration::from_secs(60))
    }

    /// Execute, mapping transport failures to [`DriverError::Transport`].
    pub async fn send(
        &self,
        rb: RequestBuilder,
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), DriverError> {
        let request = rb
            .build()
            .map_err(|_| DriverError::Transport("invalid cloud request".into()))?;
        let _permit = self
            .traffic
            .acquire(request_lane(&request))
            .await
            .map_err(|_| DriverError::AdmissionDenied)?;
        let resp = self
            .client
            .execute(request)
            .await
            .map_err(|e| DriverError::Transport(e.to_string()))?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = resp
            .bytes()
            .await
            .map_err(|e| DriverError::Transport(e.to_string()))?
            .to_vec();
        Ok((status, headers, body))
    }

    /// Small authorization/identity responses must remain bounded even without Content-Length.
    pub async fn send_auth(
        &self,
        rb: RequestBuilder,
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), DriverError> {
        self.send_auth_checked(rb, || async { Ok(()) }).await
    }
    pub async fn send_auth_checked<F, Fut>(
        &self,
        rb: RequestBuilder,
        check: F,
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), DriverError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<(), DriverError>>,
    {
        let request = rb
            .build()
            .map_err(|_| DriverError::Transport("invalid cloud request".into()))?;
        let _permit = self
            .traffic
            .acquire(request_lane(&request))
            .await
            .map_err(|_| DriverError::AdmissionDenied)?;
        check().await?;
        let mut response = self
            .client
            .execute(request)
            .await
            .map_err(|_| DriverError::Transport("authorization request failed".into()))?;
        let status = response.status();
        let headers = response.headers().clone();
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| DriverError::Transport("authorization response failed".into()))?
        {
            if body.len() + chunk.len() > 2 * 1024 * 1024 {
                return Err(DriverError::Protocol(
                    "authorization response exceeds limit".into(),
                ));
            }
            body.extend_from_slice(&chunk);
        }
        Ok((status, headers, body))
    }
}

fn request_lane(request: &reqwest::Request) -> crate::traffic::Lane {
    use crate::traffic::Lane;
    let path = request.url().path();
    if path == "/open/ufile/downurl" {
        Lane::Downurl
    } else if path.starts_with("/open/auth")
        || path.contains("Token")
        || path.starts_with("/get/status")
    {
        Lane::Auth
    } else if request.method() == reqwest::Method::GET {
        Lane::Read
    } else {
        Lane::Write
    }
}

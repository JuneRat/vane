use axum::{extract::Request, http::header};
use std::sync::Arc;
use vane_core::secret::SecretString;
pub type TokenSource = Arc<dyn Fn() -> Option<SecretString> + Send + Sync>;
pub fn bearer_matches(req: &Request, expected: &SecretString) -> bool {
    let headers = req.headers().get_all(header::AUTHORIZATION);
    if headers.iter().count() != 1 {
        return false;
    }
    let Some(raw) = headers
        .iter()
        .next()
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
    else {
        return false;
    };
    let (a, b) = (raw.trim().as_bytes(), expected.expose().as_bytes());
    !a.is_empty()
        && a.len() == b.len()
        && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

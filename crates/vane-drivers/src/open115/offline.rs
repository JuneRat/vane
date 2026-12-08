//! Read-only cloud download allowances; independent of event Cookies.

use serde::{Deserialize, Deserializer};

use vane_cloud::credentials::Credentials;

use super::{error, http::HttpClient, model::opt_u64};
use crate::DriverError;

/// Cloud download task allowance, distinct from storage or request limits.
#[derive(Clone, Debug, Deserialize)]
pub struct OfflineQuota {
    /// Total allowance, when reported.
    #[serde(default, deserialize_with = "opt_u64")]
    pub count: Option<u64>,
    /// Consumed allowance, when reported.
    #[serde(default, deserialize_with = "opt_u64")]
    pub used: Option<u64>,
    /// Remaining allowance, when reported.
    #[serde(default, deserialize_with = "opt_u64")]
    pub surplus: Option<u64>,
    /// Allowance types reported by 115.
    #[serde(default)]
    pub package: Vec<QuotaPackage>,
}

/// One allowance type; only documented fields are retained.
#[derive(Clone, Debug, Deserialize)]
pub struct QuotaPackage {
    /// Upstream display name, if present.
    #[serde(default)]
    pub name: Option<String>,
    /// Total allowance.
    #[serde(default, deserialize_with = "opt_u64")]
    pub count: Option<u64>,
    /// Consumed allowance.
    #[serde(default, deserialize_with = "opt_u64")]
    pub used: Option<u64>,
    /// Remaining allowance.
    #[serde(default, deserialize_with = "opt_u64")]
    pub surplus: Option<u64>,
    /// Remaining allowances grouped by expiry; 115 returns null for empty lists.
    #[serde(default, deserialize_with = "expiry_list")]
    pub expire_info: Vec<QuotaExpiry>,
}

/// One expiry detail; a missing/zero timestamp is not inferred as permanent.
#[derive(Clone, Debug, Deserialize)]
pub struct QuotaExpiry {
    /// Remaining allowance in this detail.
    #[serde(default, deserialize_with = "opt_u64")]
    pub surplus: Option<u64>,
    /// Upstream expiry timestamp in Unix seconds.
    #[serde(default, deserialize_with = "opt_u64")]
    pub expire_time: Option<u64>,
}

fn expiry_list<'de, D>(deserializer: D) -> Result<Vec<QuotaExpiry>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<Vec<QuotaExpiry>>::deserialize(deserializer)?.unwrap_or_default())
}

pub(super) async fn quota(
    http: &HttpClient,
    creds: &Credentials,
) -> Result<OfflineQuota, DriverError> {
    let (status, _, body) = http
        .send(http.api_get(creds.access_token(), "/open/offline/get_quota_info"))
        .await?;
    error::check(status, &body)?;
    // Never include upstream values (including unexpected credential fields)
    // in a decoding error.
    let invalid = || DriverError::Protocol("invalid offline quota response".into());
    let mut envelope: serde_json::Value = serde_json::from_slice(&body).map_err(|_| invalid())?;
    let data = envelope
        .get_mut("data")
        .filter(|v| v.is_object())
        .ok_or_else(invalid)?
        .take();
    // Serde structs also accept positional arrays; the documented API only
    // accepts objects, including empty/partially reported detail objects.
    if data
        .get("package")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|packages| {
            packages.iter().any(|p| {
                !p.is_object()
                    || p.get("expire_info")
                        .and_then(serde_json::Value::as_array)
                        .is_some_and(|details| details.iter().any(|e| !e.is_object()))
            })
        })
    {
        return Err(invalid());
    }
    let quota: OfflineQuota = serde_json::from_value(data).map_err(|_| invalid())?;
    if quota.package.len() > 128
        || quota
            .package
            .iter()
            .map(|p| p.expire_info.len())
            .sum::<usize>()
            > 1024
        || quota
            .package
            .iter()
            .any(|p| p.name.as_ref().is_some_and(|n| n.len() > 256))
    {
        return Err(DriverError::Protocol(
            "offline quota response exceeds limits".into(),
        ));
    }
    Ok(quota)
}

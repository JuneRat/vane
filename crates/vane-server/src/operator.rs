//! Validated DB overrides. The startup config remains the explicit fallback.
use std::sync::{Arc, Mutex};

use arc_swap::ArcSwap;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vane_core::{
    alert::AlertFormat,
    config::StaticConfig,
    crypto::{MasterKey, RowAad},
    operator::{NotificationPolicy, PolicyKind, RunRetention},
    playback_policy::{DirectLinkRewrite, DirectLinkRewrites, PlaybackPolicy, PlaybackRule},
    secret::SecretString,
};
use vane_db::repos::settings::PolicyRow;

use crate::ServerError;

#[derive(Clone)]
pub enum PolicyValue {
    Notifications(NotificationPolicy),
    PlaybackRules(PlaybackPolicy),
    DirectLinkRewrites(DirectLinkRewrites),
    Retention(RunRetention),
    Resources(vane_core::resources::ResourcePolicy),
}

#[derive(Clone)]
pub struct PolicyEntry {
    pub id: Uuid,
    pub kind: PolicyKind,
    pub value: PolicyValue,
}

#[derive(Clone, Default)]
pub struct Overrides {
    entries: Vec<PolicyEntry>,
    pub(crate) nas: Option<NasAddress>,
}

#[derive(Clone)]
pub(crate) struct NasAddress {
    pub version: Uuid,
    pub ip: std::net::Ipv4Addr,
    pub resolver_port: std::num::NonZeroU16,
    pub base: vane_core::strm::InternalBase,
    pub history: Vec<vane_core::strm::InternalBase>,
}

pub(crate) const DEFAULT_NAS_PORT: std::num::NonZeroU16 = match std::num::NonZeroU16::new(19798) {
    Some(port) => port,
    None => unreachable!(),
};

#[derive(Deserialize)]
struct StoredAddress(
    std::net::Ipv4Addr,
    Vec<String>,
    #[serde(default)] Option<std::num::NonZeroU16>,
);

impl NasAddress {
    pub fn decode((version, raw): (Uuid, String)) -> Result<Self, ServerError> {
        let invalid = || ServerError::Inconsistent("invalid stored NAS address".into());
        let StoredAddress(ip, history, port) = serde_json::from_str(&raw).map_err(|_| invalid())?;
        let resolver_port = port.unwrap_or(DEFAULT_NAS_PORT);
        if !ip.is_private() || history.len() > 32 {
            return Err(invalid());
        }
        let parse = |s: &str| vane_core::strm::InternalBase::new(s).map_err(|_| invalid());
        Ok(Self {
            version,
            ip,
            resolver_port,
            base: parse(&format!("http://{ip}:{resolver_port}"))?,
            history: history.iter().map(|s| parse(s)).collect::<Result<_, _>>()?,
        })
    }
}

impl Overrides {
    pub fn entry(&self, kind: PolicyKind) -> Option<&PolicyEntry> {
        self.entries.iter().find(|entry| entry.kind == kind)
    }

    pub fn decode(rows: Vec<PolicyRow>, key: &MasterKey) -> Result<Self, ServerError> {
        rows.into_iter()
            .map(|row| {
                let invalid =
                    || ServerError::Inconsistent("stored operator policy is invalid".into());
                let value = match row.kind {
                    PolicyKind::Notifications => PolicyValue::Notifications(
                        decode_notification(row.id, &row.value, key).map_err(|_| invalid())?,
                    ),
                    PolicyKind::PlaybackRules => {
                        let rules = serde_json::from_str::<Vec<PlaybackRule>>(&row.value)
                            .map_err(|_| invalid())?;
                        PolicyValue::PlaybackRules(
                            PlaybackPolicy::new(rules).map_err(|_| invalid())?,
                        )
                    }
                    PolicyKind::DirectLinkRewrites => {
                        let rules = serde_json::from_str::<Vec<DirectLinkRewrite>>(&row.value)
                            .map_err(|_| invalid())?;
                        PolicyValue::DirectLinkRewrites(
                            DirectLinkRewrites::new(rules).map_err(|_| invalid())?,
                        )
                    }
                    PolicyKind::Resources => PolicyValue::Resources(
                        serde_json::from_str(&row.value).map_err(|_| invalid())?,
                    ),
                    PolicyKind::Retention => {
                        let raw = serde_json::from_str::<RetentionInput>(&row.value)
                            .map_err(|_| invalid())?;
                        PolicyValue::Retention(
                            RunRetention::new(raw.days, raw.count).map_err(|_| invalid())?,
                        )
                    }
                };
                Ok(PolicyEntry {
                    id: row.id,
                    kind: row.kind,
                    value,
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|entries| Self { entries, nas: None })
    }

    pub fn effective(&self, startup: &StaticConfig) -> StaticConfig {
        let mut cfg = startup.clone();
        if let Some(nas) = &self.nas {
            cfg.internal_base = nas.base.clone();
            for base in std::iter::once(&startup.internal_base).chain(&nas.history) {
                if base != &nas.base && !cfg.internal_base_aliases.contains(base) {
                    cfg.internal_base_aliases.push(base.clone());
                }
            }
        }
        for entry in &self.entries {
            match &entry.value {
                PolicyValue::Notifications(value) => value.apply(&mut cfg),
                PolicyValue::PlaybackRules(value) => cfg.playback_rules = value.clone(),
                PolicyValue::DirectLinkRewrites(value) => cfg.direct_link_rewrites = value.clone(),
                PolicyValue::Retention(value) => value.apply(&mut cfg),
                PolicyValue::Resources(value) => cfg.resources = *value,
            }
        }
        cfg
    }

    pub fn notifications(&self, startup: &StaticConfig) -> Result<NotificationPolicy, ServerError> {
        match self
            .entry(PolicyKind::Notifications)
            .map(|entry| &entry.value)
        {
            Some(PolicyValue::Notifications(value)) => Ok(value.clone()),
            _ => NotificationPolicy::from_config(startup).map_err(|_| {
                ServerError::Inconsistent("startup notification policy is invalid".into())
            }),
        }
    }
}

/// The mutex serializes only in-memory publication, never DB or network work.
pub struct Runtime {
    pub gate: Mutex<()>,
    pub startup: ArcSwap<StaticConfig>,
    pub overrides: ArcSwap<Overrides>,
    pub notification_test: tokio::sync::Semaphore,
    pub next_notification_test: Mutex<Option<tokio::time::Instant>>,
    pub ai_test: tokio::sync::Semaphore,
    pub next_ai_test: Mutex<Option<tokio::time::Instant>>,
}

impl Runtime {
    pub fn new(cfg: StaticConfig) -> Self {
        Self {
            gate: Mutex::new(()),
            startup: ArcSwap::from_pointee(cfg),
            overrides: ArcSwap::from_pointee(Overrides::default()),
            notification_test: tokio::sync::Semaphore::new(1),
            next_notification_test: Mutex::new(None),
            ai_test: tokio::sync::Semaphore::new(1),
            next_ai_test: Mutex::new(None),
        }
    }

    pub fn startup(&self) -> Arc<StaticConfig> {
        self.startup.load_full()
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RetentionInput {
    pub days: u32,
    pub count: u32,
}

// This is an explicit plaintext boundary used only for sealing/opening. It has
// no Debug implementation and never enters API responses, logs or inventories.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct NotificationPlaintext {
    enabled: bool,
    format: AlertFormat,
    url: Option<String>,
    recipient: Option<String>,
    #[serde(default)]
    notify_sync_completed: bool,
    #[serde(default)]
    notify_organizer_completed: bool,
}

pub fn encode_notification(
    id: Uuid,
    value: &NotificationPolicy,
    key: &MasterKey,
) -> Result<String, &'static str> {
    let raw = serde_json::to_vec(&NotificationPlaintext {
        enabled: value.enabled(),
        format: value.format(),
        url: value.url().map(|s| s.expose().to_owned()),
        recipient: value.recipient().map(|s| s.expose().to_owned()),
        notify_sync_completed: value.notify_sync_completed(),
        notify_organizer_completed: value.notify_organizer_completed(),
    })
    .map_err(|_| "cannot encode notification policy")?;
    let bytes = key
        .seal(&raw, &RowAad::NotificationSetting(id))
        .map_err(|_| "cannot encrypt notification policy")?;
    let mut encoded = String::from("sealed:1:");
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(encoded, "{byte:02x}");
    }
    Ok(encoded)
}

pub fn decode_notification(
    id: Uuid,
    value: &str,
    key: &MasterKey,
) -> Result<NotificationPolicy, &'static str> {
    let invalid = "stored notification policy is invalid";
    let hex = value.strip_prefix("sealed:1:").ok_or(invalid)?;
    if hex.len() > 64 * 1024 || hex.len() % 2 != 0 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid);
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| invalid))
        .collect::<Result<Vec<_>, _>>()?;
    let raw = key
        .open(&bytes, &RowAad::NotificationSetting(id))
        .map_err(|_| invalid)?;
    let raw = serde_json::from_slice::<NotificationPlaintext>(&raw).map_err(|_| invalid)?;
    Ok(NotificationPolicy::new(
        raw.enabled,
        raw.format,
        raw.url.map(SecretString::new),
        raw.recipient.map(SecretString::new),
    )
    .map_err(|_| invalid)?
    .with_events(raw.notify_sync_completed, raw.notify_organizer_completed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_resolver_port_defaults_only_for_existing_addresses() {
        let decode = |raw: &str| NasAddress::decode((Uuid::nil(), raw.to_owned()));
        assert_eq!(
            decode(r#"["10.0.0.1",[]]"#).unwrap().base.as_str(),
            "http://10.0.0.1:19798"
        );
        assert_eq!(
            decode(r#"["10.0.0.1",[],39798]"#).unwrap().base.as_str(),
            "http://10.0.0.1:39798"
        );
        assert!(decode(r#"["10.0.0.1",[],0]"#).is_err());
    }

    #[test]
    fn notification_envelopes_validate_key_row_and_shape() {
        let key = MasterKey::from_high_entropy([42; 32]);
        let id = Uuid::now_v7();
        let policy = NotificationPolicy::new(
            true,
            AlertFormat::Webhook,
            Some(SecretString::new("https://example.test/SECRET")),
            None,
        )
        .unwrap();
        let value = encode_notification(id, &policy, &key).unwrap();
        assert!(!value.contains("SECRET"));
        assert_eq!(decode_notification(id, &value, &key).unwrap(), policy);
        assert!(decode_notification(Uuid::now_v7(), &value, &key).is_err());
        assert!(decode_notification(id, &value, &MasterKey::from_high_entropy([43; 32])).is_err());
        for invalid in ["SECRET", "sealed:1:x", "sealed:1:00", "sealed:2:00"] {
            assert!(decode_notification(id, invalid, &key).is_err());
        }
        let raw = key
            .seal(b"{\"enabled\":true}", &RowAad::NotificationSetting(id))
            .unwrap();
        let encoded = format!(
            "sealed:1:{}",
            raw.iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
        assert!(decode_notification(id, &encoded, &key).is_err());
    }
}

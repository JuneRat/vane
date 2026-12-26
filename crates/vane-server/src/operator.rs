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
    pub(crate) api_keys: Vec<crate::admin::api_keys::StoredApiKey>,
}

#[derive(Clone)]
pub(crate) struct NasAddress {
    pub mode: vane_core::isolation::ResolverMode,
    pub version: Uuid,
    pub host: String,
    pub sources: Vec<vane_core::isolation::ResolverCidr>,
    pub resolver_port: std::num::NonZeroU16,
    pub base: vane_core::strm::InternalBase,
    pub history: Vec<vane_core::strm::InternalBase>,
}

pub(crate) const DEFAULT_NAS_PORT: std::num::NonZeroU16 = match std::num::NonZeroU16::new(19798) {
    Some(port) => port,
    None => unreachable!(),
};

/// Validate a NAS internal resolver host: private IPv4, Tailscale/CGNAT IPv4
/// (`100.64.0.0/10`), IPv6 Unique Local Address (`fc00::/7`), or an internal
/// RFC 1123 hostname / Docker service name (excluding `localhost` and numeric
/// IP spoofing forms). Public IPs and loopback addresses are rejected.
pub(crate) fn validate_nas_host(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 253
        || !trimmed.is_ascii()
        || trimmed
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '@' | '?' | '#'))
    {
        return Err("请输入合法的局域网 IP、Tailscale IP、IPv6 ULA 或内网主机名（不含协议和端口）");
    }

    if let Ok(v4) = trimmed.parse::<std::net::Ipv4Addr>() {
        let [a, b, _, _] = v4.octets();
        let is_cgnat = a == 100 && (b & 0b1100_0000) == 64;
        if v4.is_private() || is_cgnat {
            return Ok(v4.to_string());
        }
        return Err(
            "仅允许私有局域网 IPv4、Tailscale（100.64.0.0/10）或内网主机名，不允许回环或公网 IP",
        );
    }

    let bare_v6 = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if bare_v6.contains(':') {
        if let Ok(v6) = bare_v6.parse::<std::net::Ipv6Addr>() {
            let is_ula = (v6.segments()[0] & 0xfe00) == 0xfc00;
            if is_ula {
                return Ok(v6.to_string());
            }
            return Err("IPv6 仅允许内网 ULA（fc00::/7），不允许回环或公网 IPv6");
        }
        return Err("主机名不能包含端口号，请在下方单独填写 STRM 解析端口");
    }

    if trimmed.contains('[') || trimmed.contains(']') {
        return Err("主机名格式无效");
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return Err("不允许使用 localhost（容器内指向自身），请填写局域网 IP 或 Docker 服务名");
    }

    let labels: Vec<&str> = lower.split('.').collect();
    if labels.is_empty()
        || labels.len() > 64
        || labels.iter().any(|label| {
            label.is_empty()
                || label.len() > 63
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                || label.starts_with('-')
                || label.ends_with('-')
        })
    {
        return Err("内网主机名格式无效（仅允许字母、数字、连字符和点分隔）");
    }
    if !lower.bytes().any(|b| b.is_ascii_alphabetic()) {
        return Err("纯数字地址必须是合法的私有 IPv4");
    }
    Ok(lower)
}

pub(crate) fn format_nas_base(host: &str, port: std::num::NonZeroU16) -> String {
    if host.contains(':') {
        format!("http://[{host}]:{port}")
    } else {
        format!("http://{host}:{port}")
    }
}

#[derive(Deserialize)]
struct StoredAddress(
    String,
    Vec<String>,
    #[serde(default)] Option<std::num::NonZeroU16>,
    #[serde(default)] Vec<vane_core::isolation::ResolverCidr>,
    #[serde(default)] Option<vane_core::isolation::ResolverMode>,
);

impl NasAddress {
    pub fn decode((version, raw): (Uuid, String)) -> Result<Self, ServerError> {
        let invalid = || ServerError::Inconsistent("invalid stored NAS address".into());
        let StoredAddress(raw_host, history, port, sources, mode) =
            serde_json::from_str(&raw).map_err(|_| invalid())?;
        let resolver_port = port.unwrap_or(DEFAULT_NAS_PORT);
        let host = validate_nas_host(&raw_host).map_err(|_| invalid())?;
        let mode =
            mode.unwrap_or_else(|| vane_core::isolation::ResolverMode::from_legacy(&sources));
        if history.len() > 32 || !mode.valid_sources(&sources) {
            return Err(invalid());
        }
        let parse = |s: &str| vane_core::strm::InternalBase::new(s).map_err(|_| invalid());
        Ok(Self {
            version,
            base: parse(&format_nas_base(&host, resolver_port))?,
            host,
            mode,
            sources,
            resolver_port,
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
            .map(|entries| Self {
                entries,
                nas: None,
                api_keys: Vec::new(),
            })
    }

    pub fn effective(&self, startup: &StaticConfig) -> StaticConfig {
        let mut cfg = startup.clone();
        if let Some(nas) = &self.nas {
            cfg.resolver_mode = nas.mode;
            cfg.resolver_sources.clone_from(&nas.sources);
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
        assert_eq!(
            decode(r#"["vane",[],20001]"#).unwrap().base.as_str(),
            "http://vane:20001"
        );
        assert_eq!(
            decode(r#"["fd00::1",[],20001]"#).unwrap().base.as_str(),
            "http://[fd00::1]:20001"
        );
        assert!(decode(r#"["10.0.0.1",[],0]"#).is_err());
    }

    #[test]
    fn legacy_resolver_permissions_are_not_widened() {
        use vane_core::isolation::ResolverMode;
        let decode = |raw: &str| NasAddress::decode((Uuid::nil(), raw.to_owned()));
        for old in [r#"["vane",[]]"#, r#"["vane",[],10032,[]]"#] {
            assert_eq!(decode(old).unwrap().mode, ResolverMode::Loopback);
        }
        let list = decode(r#"["vane",[],10032,["172.18.0.3/32"]]"#).unwrap();
        assert_eq!(list.mode, ResolverMode::Allowlist);
        assert_eq!(list.sources[0].to_string(), "172.18.0.3/32");
        assert!(decode(r#"["vane",[],10032,[],"allowlist"]"#).is_err());
        assert!(decode(r#"["vane",[],10032,["172.18.0.3/32"],"lan"]"#).is_err());
        assert!(decode(r#"["vane",[],10032,[],"invalid"]"#).is_err());
    }

    #[test]
    fn validate_nas_host_accepts_internal_targets_and_rejects_loopback_or_public() {
        for (raw, expected) in [
            ("192.168.1.20", "192.168.1.20"),
            ("10.0.0.5", "10.0.0.5"),
            ("172.16.0.10", "172.16.0.10"),
            ("100.64.1.2", "100.64.1.2"),
            ("fd00::1", "fd00::1"),
            ("[fd12:3456::1]", "fd12:3456::1"),
            ("vane", "vane"),
            ("NAS.Local", "nas.local"),
            ("vane-core.home.arpa", "vane-core.home.arpa"),
        ] {
            assert_eq!(validate_nas_host(raw).unwrap(), expected, "{raw}");
        }
        for bad in [
            "",
            "127.0.0.1",
            "0.0.0.0",
            "8.8.8.8",
            "169.254.1.1",
            "::1",
            "fe80::1",
            "2001:4860:4860::8888",
            "localhost",
            "sub.localhost",
            "http://vane",
            "vane:20001",
            "vane/p",
            "0177.0.0.1",
            "2130706433",
            "-bad",
            "bad-",
            "a..b",
        ] {
            assert!(validate_nas_host(bad).is_err(), "{bad} should be rejected");
        }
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

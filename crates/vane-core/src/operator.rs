//! Validated operator policies shared by startup configuration and persisted settings.
use crate::{
    alert::AlertFormat, config::StaticConfig, entity::InvariantError, secret::SecretString,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyKind {
    Notifications,
    PlaybackRules,
    DirectLinkRewrites,
    Retention,
    Resources,
}

impl PolicyKind {
    pub const ALL: [Self; 5] = [
        Self::Notifications,
        Self::PlaybackRules,
        Self::DirectLinkRewrites,
        Self::Retention,
        Self::Resources,
    ];
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Notifications => "notifications",
            Self::PlaybackRules => "playback_rules",
            Self::DirectLinkRewrites => "direct_link_rewrites",
            Self::Retention => "retention",
            Self::Resources => "resources",
        }
    }
}

/// Receiver credentials deliberately have no generic serialization path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationPolicy {
    enabled: bool,
    format: AlertFormat,
    url: Option<SecretString>,
    recipient: Option<SecretString>,
    notify_sync_completed: bool,
    notify_organizer_completed: bool,
}

impl NotificationPolicy {
    pub fn new(
        enabled: bool,
        format: AlertFormat,
        url: Option<SecretString>,
        recipient: Option<SecretString>,
    ) -> Result<Self, InvariantError> {
        let invalid = || {
            InvariantError("notification URL must be an HTTP(S) URL without user credentials or fragment; recipient must be at most 1024 bytes without control characters".into())
        };
        if let Some(value) = &url {
            let parsed = url::Url::parse(value.expose()).map_err(|_| invalid())?;
            if value.len() > 8192
                || value.expose().chars().any(char::is_control)
                || !matches!(parsed.scheme(), "http" | "https")
                || !parsed.has_host()
                || !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.fragment().is_some()
            {
                return Err(invalid());
            }
        }
        if recipient.as_ref().is_some_and(|s| {
            s.expose().trim().is_empty()
                || s.len() > 1024
                || s.expose().chars().any(char::is_control)
        }) {
            return Err(invalid());
        }
        if enabled && (url.is_none() || (format == AlertFormat::Telegram && recipient.is_none())) {
            return Err(InvariantError(
                "enabled notifications require a receiver URL; Telegram also requires a chat ID"
                    .into(),
            ));
        }
        Ok(Self {
            enabled,
            format,
            url,
            recipient,
            notify_sync_completed: false,
            notify_organizer_completed: false,
        })
    }

    #[must_use]
    pub fn with_events(
        mut self,
        notify_sync_completed: bool,
        notify_organizer_completed: bool,
    ) -> Self {
        self.notify_sync_completed = notify_sync_completed;
        self.notify_organizer_completed = notify_organizer_completed;
        self
    }

    pub fn from_config(cfg: &StaticConfig) -> Result<Self, InvariantError> {
        Ok(Self::new(
            cfg.alert_webhook_url.is_some(),
            cfg.alert_format,
            cfg.alert_webhook_url.clone(),
            cfg.alert_recipient.clone(),
        )?
        .with_events(
            cfg.alert_notify_sync_completed,
            cfg.alert_notify_organizer_completed,
        ))
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn format(&self) -> AlertFormat {
        self.format
    }
    pub fn url(&self) -> Option<&SecretString> {
        self.url.as_ref()
    }
    pub fn recipient(&self) -> Option<&SecretString> {
        self.recipient.as_ref()
    }
    pub fn notify_sync_completed(&self) -> bool {
        self.notify_sync_completed
    }
    pub fn notify_organizer_completed(&self) -> bool {
        self.notify_organizer_completed
    }

    pub fn apply(&self, cfg: &mut StaticConfig) {
        cfg.alert_webhook_url = if self.enabled { self.url.clone() } else { None };
        cfg.alert_format = self.format;
        cfg.alert_recipient = self.recipient.clone();
        cfg.alert_notify_sync_completed = self.notify_sync_completed;
        cfg.alert_notify_organizer_completed = self.notify_organizer_completed;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct RunRetention {
    days: u32,
    count: u32,
}

impl RunRetention {
    pub fn new(days: u32, count: u32) -> Result<Self, InvariantError> {
        if days > 36500 || count > 10_000_000 {
            return Err(InvariantError(
                "retention days must be 0..36500 and count 0..10000000".into(),
            ));
        }
        Ok(Self { days, count })
    }
    pub fn days(self) -> u32 {
        self.days
    }
    pub fn count(self) -> u32 {
        self.count
    }
    pub fn apply(self, cfg: &mut StaticConfig) {
        cfg.sync_runs_retention_days = self.days;
        cfg.sync_runs_retention_count = self.count;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_validation_is_bounded_and_redacted() {
        let policy = NotificationPolicy::new(
            true,
            AlertFormat::Telegram,
            Some(SecretString::new(
                "https://example.test/bot/SECRET?token=PRIVATE",
            )),
            Some(SecretString::new("private-recipient")),
        )
        .unwrap();
        let debug = format!("{policy:?}");
        assert!(
            !debug.contains("SECRET")
                && !debug.contains("PRIVATE")
                && !debug.contains("private-recipient")
        );
        for url in [
            "file:///etc/passwd",
            "https://user:password@example.test/",
            "https://example.test/#secret",
            "not-a-url",
        ] {
            assert!(
                NotificationPolicy::new(
                    true,
                    AlertFormat::Webhook,
                    Some(SecretString::new(url)),
                    None
                )
                .is_err()
            );
        }
        assert!(
            NotificationPolicy::new(
                true,
                AlertFormat::Telegram,
                Some(SecretString::new("https://example.test/")),
                None
            )
            .is_err()
        );
        assert!(NotificationPolicy::new(false, AlertFormat::Telegram, None, None).is_ok());
        assert!(RunRetention::new(36500, 10_000_000).is_ok());
        assert!(RunRetention::new(36501, 0).is_err());
        assert!(RunRetention::new(0, 10_000_001).is_err());
    }
}

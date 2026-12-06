//! Validated playback routing rules; identity must come from an authenticated upstream.
use crate::{entity::InvariantError, isolation::ResolverCidr};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackAction {
    #[default]
    Redirect,
    Origin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaybackRule {
    pub action: PlaybackAction,
    #[serde(default)]
    pub clients: Vec<String>,
    #[serde(default)]
    pub user_agents: Vec<String>,
    #[serde(default)]
    pub user_ids: Vec<String>,
    #[serde(default)]
    pub source_cidrs: Vec<ResolverCidr>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlaybackPolicy(Vec<PlaybackRule>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PlaybackDecision {
    pub action: PlaybackAction,
    /// Zero-based position in the submitted rules; None means default redirect.
    pub matched_rule_index: Option<usize>,
}

impl PlaybackPolicy {
    pub fn new(rules: Vec<PlaybackRule>) -> Result<Self, InvariantError> {
        if rules.len() > 64 {
            return Err(InvariantError(
                "playback_rules must contain at most 64 rules".into(),
            ));
        }
        for rule in &rules {
            for list in [&rule.clients, &rule.user_agents, &rule.user_ids] {
                if list.len() > 64
                    || list.iter().any(|s| {
                        s.trim().is_empty() || s.len() > 256 || s.chars().any(char::is_control)
                    })
                {
                    return Err(InvariantError("playback rule selectors must be nonempty strings of at most 256 bytes, with at most 64 entries".into()));
                }
            }
            if rule.source_cidrs.len() > 64 {
                return Err(InvariantError(
                    "playback rules must contain at most 64 CIDRs".into(),
                ));
            }
        }
        Ok(Self(rules))
    }

    pub fn rules(&self) -> &[PlaybackRule] {
        &self.0
    }

    pub fn needs_user(&self) -> bool {
        self.0.iter().any(|rule| !rule.user_ids.is_empty())
    }

    /// First match wins. Selectors of different kinds are ANDed; lists are ORed.
    /// UA is a case-insensitive substring; client and authenticated user IDs are exact.
    pub fn action(
        &self,
        client: &str,
        ua: &str,
        user: Option<&str>,
        ip: Option<IpAddr>,
    ) -> PlaybackAction {
        self.evaluate(client, ua, user, ip).action
    }

    pub fn evaluate(
        &self,
        client: &str,
        ua: &str,
        user: Option<&str>,
        ip: Option<IpAddr>,
    ) -> PlaybackDecision {
        let ua = ua.to_ascii_lowercase();
        let matched = self.0.iter().enumerate().find(|(_, rule)| {
            (rule.clients.is_empty() || rule.clients.iter().any(|c| c.eq_ignore_ascii_case(client)))
                && (rule.user_agents.is_empty()
                    || rule
                        .user_agents
                        .iter()
                        .any(|pattern| ua.contains(&pattern.to_ascii_lowercase())))
                && (rule.user_ids.is_empty()
                    || user.is_some_and(|id| rule.user_ids.iter().any(|u| u == id)))
                && (rule.source_cidrs.is_empty()
                    || ip.is_some_and(|ip| rule.source_cidrs.iter().any(|cidr| cidr.contains(ip))))
        });
        PlaybackDecision {
            action: matched.map_or(PlaybackAction::Redirect, |(_, rule)| rule.action),
            matched_rule_index: matched.map(|(index, _)| index),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectLinkRewrite {
    pub from_host: String,
    /// Trusted HTTP(S) CDN origin or reverse proxy base, optionally with a path prefix.
    pub to_base: String,
}
impl std::fmt::Debug for DirectLinkRewrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectLinkRewrite")
            .field("from_host", &self.from_host)
            .field("to_base", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DirectLinkRewrites(Vec<DirectLinkRewrite>);

impl DirectLinkRewrites {
    pub fn new(mut rules: Vec<DirectLinkRewrite>) -> Result<Self, InvariantError> {
        let invalid = || {
            InvariantError("direct_link_rewrites requires exact source hosts and HTTP(S) bases without credentials, query or fragment".into())
        };
        if rules.len() > 32 {
            return Err(invalid());
        }
        let mut seen = std::collections::HashSet::new();
        for rule in &mut rules {
            let host = url::Host::parse(&rule.from_host).map_err(|_| invalid())?;
            rule.from_host = host.to_string().to_ascii_lowercase();
            let base = url::Url::parse(&rule.to_base).map_err(|_| invalid())?;
            if !matches!(base.scheme(), "http" | "https")
                || !base.has_host()
                || !base.username().is_empty()
                || base.password().is_some()
                || base.query().is_some()
                || base.fragment().is_some()
                || !seen.insert(rule.from_host.clone())
            {
                return Err(invalid());
            }
            rule.to_base = base.as_str().trim_end_matches('/').to_owned();
        }
        Ok(Self(rules))
    }

    pub fn rules(&self) -> &[DirectLinkRewrite] {
        &self.0
    }

    /// Keep the signed path/query and UA untouched. This does not change provider IP checks.
    pub fn rewrite(&self, original: &str) -> Result<String, InvariantError> {
        let invalid = || InvariantError("invalid direct link".into());
        let url = url::Url::parse(original).map_err(|_| invalid())?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(invalid());
        }
        let host = url.host_str().ok_or_else(invalid)?;
        let Some(rule) = self
            .0
            .iter()
            .find(|r| r.from_host.eq_ignore_ascii_case(host))
        else {
            return Ok(original.to_owned());
        };
        let authority = original.find("://").ok_or_else(invalid)? + 3;
        let start = original[authority..]
            .find(['/', '?'])
            .map(|i| authority + i);
        let suffix = start.map_or("/", |i| &original[i..]);
        Ok(format!(
            "{}{}{}",
            rule.to_base,
            if suffix.starts_with('?') { "/" } else { "" },
            suffix
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explanations_identify_first_match_default_and_missing_selectors() {
        let policy = PlaybackPolicy::new(serde_json::from_value(serde_json::json!([
            {"action":"origin","clients":["Other","Infuse"],"user_agents":["old","infuse"],"user_ids":["alice","9007199254740993"],"source_cidrs":["192.168.1.0/24","2001:db8::/32"]},
            {"action":"redirect","user_agents":["infuse"]}
        ])).unwrap()).unwrap();
        for ip in ["192.168.1.9", "2001:db8::1"] {
            let decision = policy.evaluate(
                "INFUSE",
                "Infuse/8",
                Some("9007199254740993"),
                Some(ip.parse().unwrap()),
            );
            assert_eq!(
                decision,
                PlaybackDecision {
                    action: PlaybackAction::Origin,
                    matched_rule_index: Some(0)
                }
            );
            assert_eq!(
                decision.action,
                policy.action(
                    "INFUSE",
                    "Infuse/8",
                    Some("9007199254740993"),
                    Some(ip.parse().unwrap())
                )
            );
        }
        for (client, user, ip) in [
            ("Infuse", None, Some("192.168.1.9")),
            ("Infuse", Some("Alice"), Some("192.168.1.9")),
            ("Infuse", Some("alice"), None),
            ("Infuse", Some("alice"), Some("192.168.2.9")),
            ("Infuse mobile", Some("alice"), Some("192.168.1.9")),
        ] {
            let ip = ip.map(|ip| ip.parse().unwrap());
            let decision = policy.evaluate(client, "Infuse/8", user, ip);
            assert_eq!(
                decision,
                PlaybackDecision {
                    action: PlaybackAction::Redirect,
                    matched_rule_index: Some(1)
                }
            );
            assert_eq!(decision.action, policy.action(client, "Infuse/8", user, ip));
        }
        assert_eq!(
            policy.evaluate("", "", None, None),
            PlaybackDecision {
                action: PlaybackAction::Redirect,
                matched_rule_index: None
            }
        );
        let catch_all = PlaybackPolicy::new(
            serde_json::from_value(serde_json::json!([
                {"action":"origin"}, {"action":"redirect"}
            ]))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            catch_all.evaluate("", "", None, None).matched_rule_index,
            Some(0)
        );
    }

    #[test]
    fn first_matching_rule_requires_all_selectors_and_handles_missing_identity() {
        let rules: Vec<PlaybackRule> = serde_json::from_value(serde_json::json!([
            {"action":"origin","clients":["Infuse"],"user_agents":["Infuse"],"user_ids":["alice"],"source_cidrs":["192.168.1.0/24"]},
            {"action":"redirect","user_agents":["Infuse"]},
            {"action":"origin","user_agents":["legacy"]}
        ])).unwrap();
        let policy = PlaybackPolicy::new(rules).unwrap();
        assert!(policy.needs_user());
        assert_eq!(
            policy.action(
                "infuse",
                "INFUSE/8",
                Some("alice"),
                Some("192.168.1.2".parse().unwrap())
            ),
            PlaybackAction::Origin
        );
        for (user, ip) in [
            (None, Some("192.168.1.2".parse().unwrap())),
            (Some("alice"), None),
            (Some("bob"), Some("192.168.1.2".parse().unwrap())),
        ] {
            assert_eq!(
                policy.action("Infuse", "Infuse/8", user, ip),
                PlaybackAction::Redirect
            );
        }
        assert_eq!(
            policy.action("", "legacy/1", None, None),
            PlaybackAction::Origin
        );
        assert_eq!(
            PlaybackPolicy::default().action("", "", None, None),
            PlaybackAction::Redirect
        );
    }

    #[test]
    fn link_rewrites_match_exact_hosts_preserve_signed_bytes_and_reject_unsafe_bases() {
        let rewrites = DirectLinkRewrites::new(vec![DirectLinkRewrite {
            from_host: "CDN.test".into(),
            to_base: "https://relay.test/prefix/".into(),
        }])
        .unwrap();
        assert_eq!(
            rewrites
                .rewrite("https://cdn.test/file%2Fname?t=1&sign=a%2Bb")
                .unwrap(),
            "https://relay.test/prefix/file%2Fname?t=1&sign=a%2Bb"
        );
        let foreign = "https://cdn.test.evil/file?t=1";
        assert_eq!(rewrites.rewrite(foreign).unwrap(), foreign);
        for bad in [
            "file:///tmp",
            "https://user:secret@relay.test",
            "https://relay.test/?token=x",
            "https://relay.test/#x",
        ] {
            assert!(
                DirectLinkRewrites::new(vec![DirectLinkRewrite {
                    from_host: "cdn.test".into(),
                    to_base: bad.into()
                }])
                .is_err()
            );
        }
        assert!(
            rewrites
                .rewrite("https://user:secret@cdn.test/file")
                .is_err()
        );
    }
}

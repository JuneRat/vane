//! Validated resolver isolation policy and IP networks, with no HTTP coupling.

use crate::entity::InvariantError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{fmt, net::IpAddr, str::FromStr};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ResolverIsolationMode {
    #[default]
    Shared,
    Strict,
}

impl FromStr for ResolverIsolationMode {
    type Err = InvariantError;
    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "shared" => Ok(Self::Shared),
            "strict" => Ok(Self::Strict),
            _ => Err(InvariantError(
                "resolver_isolation_mode must be shared or strict".into(),
            )),
        }
    }
}

/// A canonical IPv4/IPv6 CIDR. Mapped IPv6 networks must have prefix >= 96
/// and are represented as IPv4; client addresses follow the same normalization.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResolverCidr {
    network: IpAddr,
    prefix: u8,
}

impl ResolverCidr {
    pub fn new(raw: &str) -> Result<Self, InvariantError> {
        let invalid =
            || InvariantError("resolver_allow_cidrs must contain valid IPv4/IPv6 CIDRs".into());
        let (addr, prefix) = raw.split_once('/').ok_or_else(invalid)?;
        let mut addr: IpAddr = addr.parse().map_err(|_| invalid())?;
        let mut prefix: u8 = prefix.parse().map_err(|_| invalid())?;
        if let IpAddr::V6(ip) = addr
            && let Some(mapped) = ip.to_ipv4_mapped()
        {
            prefix = prefix.checked_sub(96).ok_or_else(invalid)?;
            addr = IpAddr::V4(mapped);
        }
        let network = match addr {
            IpAddr::V4(ip) if prefix <= 32 => IpAddr::V4((u32::from(ip) & mask4(prefix)).into()),
            IpAddr::V6(ip) if prefix <= 128 => IpAddr::V6((u128::from(ip) & mask6(prefix)).into()),
            _ => return Err(invalid()),
        };
        Ok(Self { network, prefix })
    }

    #[must_use]
    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
            _ => ip,
        };
        match (self.network, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                u32::from(ip) & mask4(self.prefix) == u32::from(net)
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                u128::from(ip) & mask6(self.prefix) == u128::from(net)
            }
            _ => false,
        }
    }
}

fn mask4(prefix: u8) -> u32 {
    u32::MAX.checked_shl(u32::from(32 - prefix)).unwrap_or(0)
}
fn mask6(prefix: u8) -> u128 {
    u128::MAX.checked_shl(u32::from(128 - prefix)).unwrap_or(0)
}

impl fmt::Display for ResolverCidr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.network, self.prefix)
    }
}
impl Serialize for ResolverCidr {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}
impl<'de> Deserialize<'de> for ResolverCidr {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::new(&String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

/// Store a host without a port; request port removal belongs to HTTP routing.
pub fn resolver_host(raw: Option<&str>) -> Result<Option<String>, InvariantError> {
    let Some(host) = raw.map(str::trim).filter(|h| !h.is_empty()) else {
        return Ok(None);
    };
    let domain = host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'));
    let ipv6 = host.starts_with('[') && host.ends_with(']');
    if host.len() > 255 || !(domain || ipv6) || url::Host::parse(host).is_err() {
        return Err(InvariantError(
            "resolver_host must be a host without a port".into(),
        ));
    }
    Ok(Some(host.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn networks_validate_canonicalize_and_match_both_ip_families() {
        for (raw, canonical, yes, no) in [
            (
                "172.20.0.10/24",
                "172.20.0.0/24",
                "172.20.0.255",
                "172.20.1.0",
            ),
            (
                "2001:db8::42/64",
                "2001:db8::/64",
                "2001:db8::9",
                "2001:db8:1::9",
            ),
            (
                "::ffff:172.20.0.10/120",
                "172.20.0.0/24",
                "::ffff:172.20.0.4",
                "::ffff:172.20.1.0",
            ),
            (
                "172.20.0.10/32",
                "172.20.0.10/32",
                "::ffff:172.20.0.10",
                "172.20.0.11",
            ),
            ("0.0.0.0/0", "0.0.0.0/0", "203.0.113.1", "2001:db8::1"),
            ("::/0", "::/0", "2001:db8::1", "203.0.113.1"),
            (
                "2001:db8::1/128",
                "2001:db8::1/128",
                "2001:db8::1",
                "2001:db8::2",
            ),
        ] {
            let cidr = ResolverCidr::new(raw).unwrap();
            assert_eq!(cidr.to_string(), canonical);
            assert!(cidr.contains(yes.parse().unwrap()));
            assert!(!cidr.contains(no.parse().unwrap()));
            assert_eq!(
                serde_json::from_str::<ResolverCidr>(&serde_json::to_string(&cidr).unwrap())
                    .unwrap(),
                cidr
            );
        }
        for bad in [
            "host/24",
            "127.0.0.1",
            "1.2.3.4/33",
            "::/129",
            "::ffff:1.2.3.4/95",
            "::ffff:1.2.3.4/129",
            "1.2.3.4/-1",
            "1.2.3.4/24/3",
        ] {
            assert!(ResolverCidr::new(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn hosts_are_normalized_and_ports_or_urls_refused() {
        assert_eq!(
            resolver_host(Some(" Internal.Media ")).unwrap().as_deref(),
            Some("internal.media")
        );
        assert_eq!(resolver_host(Some(" ")).unwrap(), None);
        assert!(resolver_host(Some("[2001:db8::1]")).is_ok());
        for bad in [
            "internal:19798",
            "http://internal",
            "[::1]:19798",
            "a@b",
            "x y",
            "中文",
            "[invalid]",
        ] {
            assert!(resolver_host(Some(bad)).is_err());
        }
    }
}

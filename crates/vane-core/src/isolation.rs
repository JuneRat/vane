//! Validated resolver isolation policy and IP networks, with no HTTP coupling.

use crate::entity::InvariantError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{fmt, net::IpAddr};

/// Internal STRM access is independent of the client playback proxy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolverMode {
    #[default]
    Lan,
    Allowlist,
    Loopback,
}

impl ResolverMode {
    /// Old settings and clients used an explicit empty list to restrict to loopback.
    pub fn from_legacy(sources: &[ResolverCidr]) -> Self {
        if sources.is_empty() {
            Self::Loopback
        } else {
            Self::Allowlist
        }
    }

    pub fn valid_sources(self, sources: &[ResolverCidr]) -> bool {
        match self {
            Self::Allowlist => (1..=64).contains(&sources.len()),
            Self::Lan | Self::Loopback => sources.is_empty(),
        }
    }

    pub fn allows(self, sources: &[ResolverCidr], peer: IpAddr) -> bool {
        let ip = peer.to_canonical();
        if ip.is_loopback() {
            return true;
        }
        let private = match ip {
            IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
            IpAddr::V6(v6) => v6.is_unique_local() || v6.is_unicast_link_local(),
        };
        private
            && match self {
                Self::Lan => sources.is_empty(),
                Self::Allowlist => sources.iter().any(|cidr| cidr.contains(ip)),
                Self::Loopback => false,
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
            || InvariantError("resolver_sources must contain valid IPv4/IPv6 CIDRs".into());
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
}

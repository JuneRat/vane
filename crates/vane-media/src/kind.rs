//! Supported media dialects, with one canonical wire spelling each.
use std::{fmt, str::FromStr};
use vane_core::error::EnumParseError;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ServerKind {
    Emby,
    Jellyfin,
}
impl ServerKind {
    pub const ALL: &'static [Self] = &[Self::Emby, Self::Jellyfin];
    pub const EXPECTED: &'static [&'static str] = &["EMBY", "JELLYFIN"];
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Emby => "EMBY",
            Self::Jellyfin => "JELLYFIN",
        }
    }
    pub fn parse(value: &str) -> Result<Self, EnumParseError> {
        value.parse()
    }
}
impl fmt::Display for ServerKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
impl FromStr for ServerKind {
    type Err = EnumParseError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "EMBY" => Ok(Self::Emby),
            "JELLYFIN" => Ok(Self::Jellyfin),
            other => Err(EnumParseError {
                type_name: core::any::type_name::<Self>(),
                input: other.to_owned(),
                expected: Self::EXPECTED,
            }),
        }
    }
}
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    #[test]
    fn dialect_wire_values_are_exact() {
        for kind in ServerKind::ALL {
            assert_eq!(ServerKind::parse(kind.as_str()).unwrap(), *kind);
        }
        for wrong in ["emby", "JELLYFIN ", "PLEX", ""] {
            assert!(ServerKind::parse(wrong).is_err());
        }
    }
}

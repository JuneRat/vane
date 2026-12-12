//! Single source of truth for every status / type string (AGENTS.md §3).
//!
//! Each enum carries its wire spelling in one place; SQL literals in
//! migrations and partial indexes must be verified against `as_str()` by the
//! `vane-db` test-suite (docs/database.md §1).

/// Generate an enum with `as_str()` / `FromStr` / `Display` / `ALL` / `EXPECTED`
/// from a single `Variant => "wire"` table.
#[macro_export]
macro_rules! str_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident => $wire:literal ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        $vis enum $name {
            $( $(#[$vmeta])* $variant, )+
        }

        impl $name {
            /// Every variant, in declaration order.
            pub const ALL: &'static [$name] = &[ $( $name::$variant, )+ ];

            /// Accepted wire values, for error messages.
            pub const EXPECTED: &'static [&'static str] = &[ $( $wire, )+ ];

            /// Canonical wire spelling. Use this instead of string literals.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $( $name::$variant => $wire, )+
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl std::str::FromStr for $name {
            type Err = $crate::error::EnumParseError;
            fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
                match s {
                    $( $wire => Ok($name::$variant), )+
                    other => Err($crate::error::EnumParseError {
                        type_name: core::any::type_name::<$name>(),
                        input: other.to_owned(),
                        expected: Self::EXPECTED,
                    }),
                }
            }
        }

        impl $name {
            /// Parse a wire value, same as `FromStr` but callable in const-free
            /// expression positions where `str::parse` reads poorly.
            pub fn parse(s: &str) -> std::result::Result<Self, $crate::error::EnumParseError> {
                s.parse()
            }
        }
    };
}

str_enum! {
    /// Netdisk driver family. The wire value is the `{driver}` segment of `/p/`
    /// URLs and `driver_kind` columns. Code identifiers use `open115`, the wire
    /// uses `115` (architecture.md §1.3 naming rule).
    pub enum DriverKind {
        /// 115 开放平台 (Phase 1 launch driver).
        Open115 => "115",
    }
}

str_enum! {
    /// Request class of the three-channel quota (architecture.md §5.3).
    /// `vane-proxy` picks the class for playback lookups and carries it as a
    /// hint in `ResolveRequest`; `vane-library-adapter`'s quota governor enforces it.
    pub enum QuotaClass {
        /// P0 — playback and active transcodes: hard reserve, 3 s queue, then 503.
        Playback => "P0_PLAYBACK",
        /// P1 — incremental sync, webhook targets, metadata downloads: non-reserved pool only.
        Incremental => "P1_INCREMENTAL",
        /// P2 — full BFS and inactive background probes: only while P0 is idle
        /// and the hour window is below the utilisation threshold.
        Background => "P2_BACKGROUND",
    }
}

str_enum! {
    /// `VANE_LOG_LEVEL` / `log_level` (static configuration, architecture.md §7.1).
    #[derive(Default)]
    pub enum LogLevel {
        /// Most verbose.
        Trace => "trace",
        /// Debug.
        Debug => "debug",
        /// Default.
        #[default]
        Info => "info",
        /// Warnings only.
        Warn => "warn",
        /// Errors only.
        Error => "error",
    }
}

impl<'de> serde::Deserialize<'de> for LogLevel {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[test]
    fn driver_kind_wire_value_is_115() {
        assert_eq!(DriverKind::Open115.as_str(), "115");
        assert_eq!("115".parse::<DriverKind>().unwrap(), DriverKind::Open115);
        assert!("open115".parse::<DriverKind>().is_err());
        assert!("P115".parse::<DriverKind>().is_err());
        assert_eq!(DriverKind::ALL, &[DriverKind::Open115]);
    }

    #[test]
    fn every_enum_roundtrips_and_lists_all_variants() {
        macro_rules! check {
            ($ty:ty) => {
                for v in <$ty>::ALL {
                    assert_eq!(<$ty>::from_str(v.as_str()).unwrap(), *v);
                    assert_eq!(v.to_string(), v.as_str());
                }
                let err = "nope".parse::<$ty>().unwrap_err();
                assert!(err.to_string().contains("nope"));
                assert!(err.to_string().contains(<$ty>::ALL[0].as_str()));
            };
        }
        check!(DriverKind);
        check!(QuotaClass);
        check!(LogLevel);
        assert_eq!(LogLevel::default(), LogLevel::Info);
    }
}

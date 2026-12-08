//! Static configuration model (architecture.md §7.1): TOML file + `VANE_*`
//! environment variables + CLI overrides, applied as
//! `CLI > env > TOML > built-in defaults`.
//!
//! Only the *static bootstrap/policy layer* lives here. Business entities
//! (accounts, media servers, sync tasks) are PostgreSQL-owned and are never
//! written back into a config file.

use std::{
    fmt, fs,
    net::SocketAddr,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Deserializer};
use thiserror::Error;

use crate::{enums::LogLevel, ids::Ext, secret::SecretString, strm::InternalBase};

pub use crate::isolation::ResolverIsolationMode;
use crate::node::{NodeId, NodeRole};

/// Environment variable names recognised by the loader.
pub const ENV_CONFIG: &str = "VANE_CONFIG";
pub const ENV_DATABASE_URL: &str = "VANE_DATABASE_URL";
pub const ENV_DATA_DIR: &str = "VANE_DATA_DIR";
pub const ENV_ADMIN_TOKEN: &str = "VANE_ADMIN_TOKEN";
pub const ENV_MASTER_KEY: &str = "VANE_MASTER_KEY";
pub const ENV_LOG_LEVEL: &str = "VANE_LOG_LEVEL";
pub const ENV_PROXY_LISTEN: &str = "VANE_PROXY_LISTEN";
pub const ENV_RESOLVER_LISTEN: &str = "VANE_RESOLVER_LISTEN";
pub const ENV_ADMIN_LISTEN: &str = "VANE_ADMIN_LISTEN";
pub const ENV_RESOLVER_ISOLATION_MODE: &str = "VANE_RESOLVER_ISOLATION_MODE";
pub const ENV_TRUSTED_PROXY_HOPS: &str = "VANE_TRUSTED_PROXY_HOPS";
pub const ENV_INTERNAL_BASE: &str = "VANE_INTERNAL_BASE";
pub const ENV_INTERNAL_BASE_ALIASES: &str = "VANE_INTERNAL_BASE_ALIASES";
pub const ENV_VIDEO_EXTENSIONS: &str = "VANE_VIDEO_EXTENSIONS";
pub const ENV_SUBTITLE_EXTENSIONS: &str = "VANE_SUBTITLE_EXTENSIONS";
pub const ENV_IMAGE_EXTENSIONS: &str = "VANE_IMAGE_EXTENSIONS";
pub const ENV_NFO_EXTENSION: &str = "VANE_NFO_EXTENSION";
/// Legacy shared secret, parsed for old configurations. The trigger endpoint
/// is retired; task-scoped library credentials are stored in PostgreSQL.
pub const ENV_WEBHOOK_SECRET: &str = "VANE_WEBHOOK_SECRET";
/// `VANE_METRICS_UNAUTHENTICATED` — serve `GET /metrics` without the bearer
/// token (`true` / `false`, default `false`). Only ever enable behind a
/// trusted reverse proxy that enforces access itself.
pub const ENV_METRICS_UNAUTHENTICATED: &str = "VANE_METRICS_UNAUTHENTICATED";
/// Explicit permission to dispatch organizer KEEP writes; false by default.
pub const ENV_ORGANIZER_WRITE_ENABLED: &str = "VANE_ORGANIZER_WRITE_ENABLED";

/// Optional outbound JSON alert receiver. The entire URL is a secret.
pub const ENV_ALERT_WEBHOOK_URL: &str = "VANE_ALERT_WEBHOOK_URL";

/// Default probe order when no explicit path is given.
pub const DEFAULT_CONFIG_PATHS: &[&str] = &["./config.toml", "/etc/vane/config.toml"];

/// PostgreSQL connection string. Carries the database password, so `Debug`
/// is redacted; the clear value is only available through [`DatabaseUrl::expose`].
#[derive(Clone, PartialEq, Eq)]
pub struct DatabaseUrl(SecretString);

impl DatabaseUrl {
    /// Wrap a raw `postgres://user:password@host/db` URL.
    #[must_use]
    pub fn new(raw: impl Into<String>) -> Self {
        Self(SecretString::new(raw))
    }

    /// The clear connection string — only for building the `sqlx` pool.
    #[must_use]
    pub fn expose(&self) -> &str {
        self.0.expose()
    }

    /// Whether the URL is empty or whitespace.
    #[must_use]
    pub fn is_blank(&self) -> bool {
        self.0.expose().trim().is_empty()
    }
}

impl fmt::Debug for DatabaseUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DatabaseUrl([REDACTED])")
    }
}

impl<'de> Deserialize<'de> for DatabaseUrl {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(Self::new)
    }
}

/// Configuration loading / validation failures.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// Explicitly requested config file cannot be read.
    #[error("cannot read config file {0}: {1}")]
    ReadConfig(PathBuf, #[source] std::io::Error),
    /// TOML syntax or schema error.
    #[error("invalid TOML configuration in {path} at line {line}")]
    Parse {
        /// File that failed to parse.
        path: PathBuf,
        /// Line of the syntax or schema error (the TOML may contain secrets).
        line: usize,
    },
    /// An environment variable could not be parsed.
    #[error("invalid value for {key}: {reason}")]
    EnvVar {
        /// Variable name.
        key: &'static str,
        /// Human-readable reason.
        reason: String,
    },
    /// A required bootstrap value is missing after merging every layer.
    #[error(
        "missing required configuration `{0}` (set it in the TOML file, a VANE_* variable or via CLI)"
    )]
    Missing(&'static str),
    /// A merged value failed validation.
    #[error("invalid configuration `{field}`: {reason}")]
    Invalid {
        /// Field name.
        field: &'static str,
        /// Reason.
        reason: String,
    },
}

/// Abstracts the process environment so loading is unit-testable.
pub trait EnvSource {
    /// Value of `key`, if set and non-empty.
    fn get(&self, key: &str) -> Option<String>;
}

/// The real process environment.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemEnv;

impl EnvSource for SystemEnv {
    fn get(&self, key: &str) -> Option<String> {
        std::env::var_os(key)
            .map(|v| v.to_string_lossy().into_owned())
            .filter(|v| !v.is_empty())
    }
}

/// A sparse set of overrides. Every field is optional; `None` means "no opinion",
/// so layers can be stacked without clobbering lower-priority values.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConfigLayer {
    /// Explicit config file path (`--config` / `VANE_CONFIG`).
    #[serde(skip)]
    pub config_path: Option<PathBuf>,
    /// Controlled node identity.
    pub node_id: Option<String>,
    /// Proxy operations listener (default loopback :19800).
    pub metrics_listen: Option<SocketAddr>,
    /// Enable the proxy operations listener (default true).
    pub metrics_enabled: Option<bool>,
    /// Independent proxy metrics bearer token.
    #[serde(deserialize_with = "de_secret")]
    pub metrics_token: Option<SecretString>,
    /// Dedicated core/proxy protocol token; never the Admin token.
    #[serde(deserialize_with = "de_secret")]
    pub sidecar_token: Option<SecretString>,
    /// Core control-plane HTTP(S) base for a stateless proxy.
    pub core_url: Option<String>,
    /// Snapshot poll interval (1–60 seconds).
    pub sidecar_poll_secs: Option<u64>,
    /// Whether to bind the internal /p/ listener.
    pub resolver_enabled: Option<bool>,
    /// `VANE_DATABASE_URL` (redacted in `Debug`).
    pub database_url: Option<DatabaseUrl>,
    /// Persistent data directory (master key / salt live here).
    pub data_dir: Option<PathBuf>,
    /// Admin API bearer token.
    #[serde(rename = "admin_token", deserialize_with = "de_secret")]
    pub admin_token: Option<SecretString>,
    /// Raw `VANE_MASTER_KEY` specification; resolved by [`crate::crypto`].
    #[serde(rename = "master_key", deserialize_with = "de_secret")]
    pub master_key: Option<SecretString>,
    /// `trace|debug|info|warn|error`.
    pub log_level: Option<LogLevel>,
    /// `:8097` Emby/Jellyfin reverse-proxy listener.
    pub proxy_listen: Option<SocketAddr>,
    /// `:19798` `/p/` resolver listener (bind loopback/LAN only).
    pub resolver_listen: Option<SocketAddr>,
    /// `:19799` Admin API listener (bind loopback by default).
    pub admin_listen: Option<SocketAddr>,
    /// Reverse-proxy hops in front of `:8097` whose `X-Forwarded-For` is trusted.
    pub trusted_proxy_hops: Option<u32>,
    /// Fail-closed instance-scoped internal resolver; shared requires explicit opt-in.
    pub resolver_isolation_mode: Option<ResolverIsolationMode>,
    /// Canonical base written into every `.strm`.
    pub internal_base: Option<String>,
    /// Historical bases still recognised when matching `PlaybackInfo` paths.
    pub internal_base_aliases: Option<Vec<String>>,
    /// Video extension whitelist (lowercase, no dot).
    pub video_extensions: Option<Vec<String>>,
    /// Subtitle extension whitelist.
    pub subtitle_extensions: Option<Vec<String>>,
    /// Image extension whitelist.
    pub image_extensions: Option<Vec<String>>,
    /// NFO extension (single).
    pub nfo_extension: Option<String>,
    /// Legacy webhook value; parsed but no longer grants HTTP access.
    #[serde(rename = "webhook_secret", deserialize_with = "de_secret")]
    pub webhook_secret: Option<SecretString>,
    /// Outbound operator alerts. URLs may contain a secret in their path or query.
    #[serde(deserialize_with = "de_secret")]
    pub alert_webhook_url: Option<SecretString>,
    pub alert_format: Option<crate::alert::AlertFormat>,
    #[serde(deserialize_with = "de_secret")]
    pub alert_recipient: Option<SecretString>,
    /// Ordered direct-play routing selectors; applies after client authorization.
    pub playback_rules: Option<Vec<crate::playback_policy::PlaybackRule>>,
    pub direct_link_rewrites: Option<Vec<crate::playback_policy::DirectLinkRewrite>>,
    pub sync_runs_retention_days: Option<u32>,
    pub sync_runs_retention_count: Option<u32>,
    pub resources: Option<crate::resources::ResourcePolicy>,
    /// `VANE_METRICS_UNAUTHENTICATED` (`true` / `false`).
    pub metrics_unauthenticated: Option<bool>,
    pub organizer_write_enabled: Option<bool>,
}

impl ConfigLayer {
    /// Merge file, environment and CLI without requiring any role's credentials.
    pub fn load_merged(
        cli: &Self,
        env: &dyn EnvSource,
        default_paths: &[&str],
    ) -> Result<(Self, Option<PathBuf>), ConfigError> {
        let env_layer = ConfigLayer::from_env(env)?;
        let explicit = cli
            .config_path
            .clone()
            .or_else(|| env_layer.config_path.clone());
        let (toml_layer, config_file) = match explicit {
            Some(path) => {
                let layer = ConfigLayer::from_toml_file(&path)?;
                (layer, Some(path))
            }
            None => match default_paths.iter().map(Path::new).find(|p| p.is_file()) {
                Some(path) => {
                    let layer = ConfigLayer::from_toml_file(path)?;
                    (layer, Some(path.to_path_buf()))
                }
                None => (ConfigLayer::default(), None),
            },
        };
        let merged = toml_layer.overridden_by(&env_layer).overridden_by(cli);
        Ok((merged, config_file))
    }

    /// Read every recognised `VANE_*` variable. Empty strings count as unset.
    pub fn from_env(env: &dyn EnvSource) -> Result<Self, ConfigError> {
        let invalid = |key: &'static str, v: &str| ConfigError::EnvVar {
            key,
            reason: format!("{v:?} is not a valid value"),
        };
        let opt = |key: &'static str| env.get(key);
        // Booleans are strict: only `true` / `false` (any ASCII case) count, so
        // a typo can never silently read as `false`.
        let boolean = |key: &'static str| -> Result<Option<bool>, ConfigError> {
            opt(key)
                .map(|v| parse_bool(&v).ok_or_else(|| invalid(key, &v)))
                .transpose()
        };
        let list = |key: &'static str| -> Result<Option<Vec<String>>, ConfigError> {
            Ok(opt(key).map(|v| {
                v.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            }))
        };
        Ok(Self {
            node_id: opt("VANE_NODE_ID"),
            metrics_listen: opt("VANE_METRICS_LISTEN")
                .map(|v| v.parse().map_err(|_| invalid("VANE_METRICS_LISTEN", &v)))
                .transpose()?,
            metrics_enabled: boolean("VANE_METRICS_ENABLED")?,
            metrics_token: opt("VANE_METRICS_TOKEN").map(SecretString::new),
            sidecar_token: opt("VANE_SIDECAR_TOKEN").map(SecretString::new),
            core_url: opt("VANE_CORE_URL"),
            sidecar_poll_secs: opt("VANE_SIDECAR_POLL_SECS")
                .map(|v| v.parse().map_err(|_| invalid("VANE_SIDECAR_POLL_SECS", &v)))
                .transpose()?,
            resolver_enabled: boolean("VANE_RESOLVER_ENABLED")?,
            config_path: opt(ENV_CONFIG).map(PathBuf::from),
            database_url: opt(ENV_DATABASE_URL).map(DatabaseUrl::new),
            data_dir: opt(ENV_DATA_DIR).map(PathBuf::from),
            admin_token: opt(ENV_ADMIN_TOKEN).map(SecretString::new),
            master_key: opt(ENV_MASTER_KEY).map(SecretString::new),
            log_level: opt(ENV_LOG_LEVEL)
                .map(|v| LogLevel::parse(&v).map_err(|_| invalid(ENV_LOG_LEVEL, &v)))
                .transpose()?,
            proxy_listen: opt(ENV_PROXY_LISTEN)
                .map(|v| {
                    v.parse::<SocketAddr>()
                        .map_err(|_| invalid(ENV_PROXY_LISTEN, &v))
                })
                .transpose()?,
            resolver_listen: opt(ENV_RESOLVER_LISTEN)
                .map(|v| {
                    v.parse::<SocketAddr>()
                        .map_err(|_| invalid(ENV_RESOLVER_LISTEN, &v))
                })
                .transpose()?,
            admin_listen: opt(ENV_ADMIN_LISTEN)
                .map(|v| {
                    v.parse::<SocketAddr>()
                        .map_err(|_| invalid(ENV_ADMIN_LISTEN, &v))
                })
                .transpose()?,
            trusted_proxy_hops: opt(ENV_TRUSTED_PROXY_HOPS)
                .map(|v| {
                    v.parse::<u32>()
                        .map_err(|_| invalid(ENV_TRUSTED_PROXY_HOPS, &v))
                })
                .transpose()?,
            resolver_isolation_mode: opt(ENV_RESOLVER_ISOLATION_MODE)
                .map(|v| {
                    v.parse()
                        .map_err(|_| invalid(ENV_RESOLVER_ISOLATION_MODE, &v))
                })
                .transpose()?,
            internal_base: opt(ENV_INTERNAL_BASE),
            internal_base_aliases: list(ENV_INTERNAL_BASE_ALIASES)?,
            video_extensions: list(ENV_VIDEO_EXTENSIONS)?,
            subtitle_extensions: list(ENV_SUBTITLE_EXTENSIONS)?,
            image_extensions: list(ENV_IMAGE_EXTENSIONS)?,
            nfo_extension: opt(ENV_NFO_EXTENSION),
            alert_webhook_url: opt(ENV_ALERT_WEBHOOK_URL).map(SecretString::new),
            alert_format: opt("VANE_ALERT_FORMAT")
                .map(|v| {
                    v.parse().map_err(|_| ConfigError::EnvVar {
                        key: "VANE_ALERT_FORMAT",
                        reason: "unknown notification format".into(),
                    })
                })
                .transpose()?,
            alert_recipient: opt("VANE_ALERT_RECIPIENT").map(SecretString::new),
            sync_runs_retention_days: opt("VANE_SYNC_RUNS_RETENTION_DAYS")
                .map(|v| {
                    v.parse()
                        .map_err(|_| invalid("VANE_SYNC_RUNS_RETENTION_DAYS", &v))
                })
                .transpose()?,
            sync_runs_retention_count: opt("VANE_SYNC_RUNS_RETENTION_COUNT")
                .map(|v| {
                    v.parse()
                        .map_err(|_| invalid("VANE_SYNC_RUNS_RETENTION_COUNT", &v))
                })
                .transpose()?,
            playback_rules: opt("VANE_PLAYBACK_RULES")
                .map(|v| {
                    serde_json::from_str(&v).map_err(|_| ConfigError::EnvVar {
                        key: "VANE_PLAYBACK_RULES",
                        reason: "expected a JSON rule array".into(),
                    })
                })
                .transpose()?,
            direct_link_rewrites: opt("VANE_DIRECT_LINK_REWRITES")
                .map(|v| {
                    serde_json::from_str(&v).map_err(|_| ConfigError::EnvVar {
                        key: "VANE_DIRECT_LINK_REWRITES",
                        reason: "expected a JSON rewrite array".into(),
                    })
                })
                .transpose()?,
            resources: opt("VANE_RESOURCES")
                .map(|v| {
                    serde_json::from_str(&v).map_err(|_| ConfigError::EnvVar {
                        key: "VANE_RESOURCES",
                        reason: "expected validated resource policy JSON".into(),
                    })
                })
                .transpose()?,
            webhook_secret: opt(ENV_WEBHOOK_SECRET).map(SecretString::new),
            metrics_unauthenticated: boolean(ENV_METRICS_UNAUTHENTICATED)?,
            organizer_write_enabled: boolean(ENV_ORGANIZER_WRITE_ENABLED)?,
        })
    }

    /// Apply `over` on top of `self` field by field (`over` wins where set).
    #[must_use]
    pub fn overridden_by(mut self, over: &Self) -> Self {
        macro_rules! take {
            ($($f:ident),+ $(,)?) => { $( if over.$f.is_some() { self.$f = over.$f.clone(); } )+ };
        }
        take!(
            node_id,
            metrics_listen,
            metrics_enabled,
            metrics_token,
            sidecar_token,
            core_url,
            sidecar_poll_secs,
            resolver_enabled,
            config_path,
            database_url,
            data_dir,
            admin_token,
            master_key,
            log_level,
            proxy_listen,
            resolver_listen,
            admin_listen,
            trusted_proxy_hops,
            resolver_isolation_mode,
            internal_base,
            internal_base_aliases,
            video_extensions,
            subtitle_extensions,
            image_extensions,
            nfo_extension,
            webhook_secret,
            alert_webhook_url,
            alert_format,
            alert_recipient,
            playback_rules,
            direct_link_rewrites,
            sync_runs_retention_days,
            sync_runs_retention_count,
            resources,
            metrics_unauthenticated,
            organizer_write_enabled
        );
        self
    }

    /// Read a TOML config file into a layer (`deny_unknown_fields`).
    pub fn from_toml_file(path: &Path) -> Result<Self, ConfigError> {
        let text =
            fs::read_to_string(path).map_err(|e| ConfigError::ReadConfig(path.to_path_buf(), e))?;
        toml::from_str(&text).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            line: source.span().map_or(1, |span| {
                1 + text.as_bytes()[..span.start]
                    .iter()
                    .filter(|b| **b == b'\n')
                    .count()
            }),
        })
    }
}

fn de_secret<'de, D: Deserializer<'de>>(d: D) -> Result<Option<SecretString>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.map(SecretString::new))
}

fn resolve_alert_url(raw: Option<SecretString>) -> Result<Option<SecretString>, ConfigError> {
    let Some(raw) = raw.filter(|v| !v.expose().trim().is_empty()) else {
        return Ok(None);
    };
    crate::operator::NotificationPolicy::new(
        false, crate::alert::AlertFormat::Webhook, Some(raw.clone()), None,
    ).map_err(|_| ConfigError::Invalid {
        field: "alert_webhook_url",
        reason: "expected an HTTP(S) URL of at most 8192 bytes without userinfo, fragment or control characters".into(),
    })?;
    let url = url::Url::parse(raw.expose())
        .ok()
        .filter(|url| {
            matches!(url.scheme(), "https" | "http")
                && url.has_host()
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
        })
        .ok_or_else(|| ConfigError::Invalid {
            field: "alert_webhook_url",
            reason: "expected an HTTP(S) URL with a host and without userinfo or fragment".into(),
        })?;
    Ok(Some(SecretString::new(url.to_string())))
}

/// Strict boolean spelling shared by every `VANE_*` switch.
fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Fully resolved, validated static configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticConfig {
    pub node_id: NodeId,
    pub role: NodeRole,
    /// Dedicated core/proxy token; absence disables internal endpoints.
    pub sidecar_token: Option<SecretString>,
    /// Bind the internal resolver (default true for all/core).
    pub resolver_enabled: bool,
    /// Config file that contributed TOML values, if any.
    pub config_file: Option<PathBuf>,
    /// PostgreSQL connection string (redacted in `Debug`).
    pub database_url: DatabaseUrl,
    /// Persistent data directory (absolute).
    pub data_dir: PathBuf,
    /// Admin API bearer token.
    pub admin_token: SecretString,
    /// Raw master key spec (`hex:` / `base64:` / passphrase) if supplied; otherwise
    /// the key file in `data_dir` is used.
    pub master_key: Option<SecretString>,
    /// Log level.
    pub log_level: LogLevel,
    /// `:8097` reverse-proxy listener.
    pub proxy_listen: SocketAddr,
    /// `:19798` resolver listener.
    pub resolver_listen: SocketAddr,
    /// `:19799` Admin API listener.
    pub admin_listen: SocketAddr,
    /// Trusted reverse-proxy hop count.
    pub trusted_proxy_hops: u32,
    /// Internal resolver isolation, live-reloaded by SIGHUP.
    pub resolver_isolation_mode: ResolverIsolationMode,
    /// Canonical `.strm` base.
    pub internal_base: InternalBase,
    /// Historical bases still matched.
    pub internal_base_aliases: Vec<InternalBase>,
    /// Video extension whitelist.
    pub video_extensions: Vec<Ext>,
    /// Subtitle extension whitelist.
    pub subtitle_extensions: Vec<Ext>,
    /// Image extension whitelist.
    pub image_extensions: Vec<Ext>,
    /// NFO extension.
    pub nfo_extension: Ext,
    /// Shared secret for the `[Phase 2]` path-trigger webhook; `None` keeps
    /// the endpoint disabled. Redacted in `Debug` / `Display`.
    pub webhook_secret: Option<SecretString>,
    /// Outbound alert receiver, redacted in diagnostics.
    pub alert_webhook_url: Option<SecretString>,
    pub alert_format: crate::alert::AlertFormat,
    pub alert_recipient: Option<SecretString>,
    pub playback_rules: crate::playback_policy::PlaybackPolicy,
    pub direct_link_rewrites: crate::playback_policy::DirectLinkRewrites,
    pub sync_runs_retention_days: u32,
    pub sync_runs_retention_count: u32,
    pub resources: crate::resources::ResourcePolicy,
    /// Serve `GET /metrics` without the bearer token (default `false`).
    pub metrics_unauthenticated: bool,
    /// Reloadable gate, checked again at every organizer write admission.
    pub organizer_write_enabled: bool,
}

impl fmt::Display for StaticConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Diagnostics-friendly summary; secrets are redacted by `SecretString`.
        f.debug_struct("StaticConfig")
            .field("config_file", &self.config_file)
            .field("data_dir", &self.data_dir)
            .field("admin_token", &self.admin_token)
            .field("master_key", &self.master_key)
            .field("log_level", &self.log_level)
            .field("proxy_listen", &self.proxy_listen)
            .field("resolver_listen", &self.resolver_listen)
            .field("admin_listen", &self.admin_listen)
            .field("resolver_isolation_mode", &self.resolver_isolation_mode)
            .field("internal_base", &self.internal_base)
            .field("alert_webhook_url", &self.alert_webhook_url)
            .field("webhook_secret", &self.webhook_secret)
            .field("metrics_unauthenticated", &self.metrics_unauthenticated)
            .field("organizer_write_enabled", &self.organizer_write_enabled)
            .finish_non_exhaustive()
    }
}

impl StaticConfig {
    /// Load from the process environment: `CLI > VANE_* env > TOML > defaults`.
    pub fn load(cli: &ConfigLayer, env: &dyn EnvSource) -> Result<Self, ConfigError> {
        Self::load_with(cli, env, DEFAULT_CONFIG_PATHS)
    }

    /// [`StaticConfig::load`] with an injectable default-path probe list (tests
    /// pass an empty slice so a developer's local `config.toml` cannot leak in).
    pub fn load_with(
        cli: &ConfigLayer,
        env: &dyn EnvSource,
        default_paths: &[&str],
    ) -> Result<Self, ConfigError> {
        let (merged, config_file) = ConfigLayer::load_merged(cli, env, default_paths)?;
        StaticConfig::resolve(merged, config_file)
    }

    /// Apply defaults and validate a fully merged layer.
    pub fn resolve(layer: ConfigLayer, config_file: Option<PathBuf>) -> Result<Self, ConfigError> {
        Self::resolve_for_role(layer, config_file, NodeRole::All)
    }
    pub fn load_with_for_role(
        cli: &ConfigLayer,
        env: &dyn EnvSource,
        paths: &[&str],
        role: NodeRole,
    ) -> Result<Self, ConfigError> {
        let (layer, file) = ConfigLayer::load_merged(cli, env, paths)?;
        Self::resolve_for_role(layer, file, role)
    }
    pub fn resolve_for_role(
        layer: ConfigLayer,
        config_file: Option<PathBuf>,
        role: NodeRole,
    ) -> Result<Self, ConfigError> {
        let invalid = |field: &'static str, reason: &str| ConfigError::Invalid {
            field,
            reason: reason.to_owned(),
        };
        let database_url = layer
            .database_url
            .filter(|u| !u.is_blank())
            .ok_or(ConfigError::Missing("database_url"))?;
        let data_dir = layer.data_dir.ok_or(ConfigError::Missing("data_dir"))?;
        if !data_dir.is_absolute() {
            return Err(invalid("data_dir", "must be an absolute path"));
        }
        let admin_token = layer
            .admin_token
            .filter(|t| !t.expose().trim().is_empty())
            .ok_or(ConfigError::Missing("admin_token"))?;
        let internal_base = InternalBase::new(
            &layer
                .internal_base
                .ok_or(ConfigError::Missing("internal_base"))?,
        )
        .map_err(|_| {
            invalid(
                "internal_base",
                "must be http(s)://host[:port][/prefix] without trailing slash",
            )
        })?;
        let internal_base_aliases = layer
            .internal_base_aliases
            .unwrap_or_default()
            .iter()
            .map(|a| {
                InternalBase::new(a).map_err(|_| {
                    invalid(
                        "internal_base_aliases",
                        &format!("{a:?} is not a valid base"),
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let exts = |field: &'static str,
                    v: Option<Vec<String>>,
                    dflt: &[&str]|
         -> Result<Vec<Ext>, ConfigError> {
            let raw = v.unwrap_or_else(|| dflt.iter().map(|s| (*s).to_owned()).collect());
            raw.iter()
                .map(|e| {
                    Ext::new(&e.to_ascii_lowercase())
                        .map_err(|_| invalid(field, &format!("{e:?} must match ^[a-z0-9]{{1,8}}$")))
                })
                .collect()
        };
        let nfo_extension = Ext::new(
            &layer
                .nfo_extension
                .unwrap_or_else(|| "nfo".to_owned())
                .to_ascii_lowercase(),
        )
        .map_err(|_| invalid("nfo_extension", "must match ^[a-z0-9]{1,8}$"))?;
        let sidecar_token = layer
            .sidecar_token
            .filter(|s| !s.expose().trim().is_empty());
        if sidecar_token.as_ref().is_some_and(|s| s == &admin_token) {
            return Err(invalid("sidecar_token", "must differ from admin_token"));
        }
        let alert_format = layer.alert_format.unwrap_or_default();
        let sync_runs_retention_days = layer.sync_runs_retention_days.unwrap_or(0);
        let sync_runs_retention_count = layer.sync_runs_retention_count.unwrap_or(0);
        if crate::operator::RunRetention::new(sync_runs_retention_days, sync_runs_retention_count)
            .is_err()
        {
            return Err(ConfigError::Invalid {
                field: "sync_runs_retention",
                reason: "days must be 0..36500 and count 0..10000000".into(),
            });
        }
        let alert_recipient = layer
            .alert_recipient
            .filter(|v| !v.expose().trim().is_empty());
        if alert_recipient
            .as_ref()
            .is_some_and(|v| v.expose().len() > 1024 || v.expose().chars().any(char::is_control))
        {
            return Err(invalid(
                "alert_recipient",
                "must be at most 1024 bytes without control characters",
            ));
        }
        if alert_format == crate::alert::AlertFormat::Telegram
            && layer
                .alert_webhook_url
                .as_ref()
                .is_some_and(|v| !v.expose().trim().is_empty())
            && alert_recipient.is_none()
        {
            return Err(invalid(
                "alert_recipient",
                "Telegram requires a chat ID or channel username",
            ));
        }
        Ok(Self {
            node_id: resolve_node_id(layer.node_id, role)?,
            role,
            sidecar_token,
            resolver_enabled: layer.resolver_enabled.unwrap_or(true),
            config_file,
            database_url,
            data_dir,
            admin_token,
            master_key: layer.master_key.filter(|k| !k.is_empty()),
            log_level: layer.log_level.unwrap_or_default(),
            proxy_listen: layer
                .proxy_listen
                .unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], 8097))),
            resolver_listen: layer
                .resolver_listen
                .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 19798))),
            admin_listen: layer
                .admin_listen
                .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 19799))),
            trusted_proxy_hops: layer.trusted_proxy_hops.unwrap_or(0),
            resolver_isolation_mode: layer
                .resolver_isolation_mode
                .unwrap_or(ResolverIsolationMode::Strict),
            internal_base,
            internal_base_aliases,
            video_extensions: exts(
                "video_extensions",
                layer.video_extensions,
                DEFAULT_VIDEO_EXTS,
            )?,
            subtitle_extensions: exts(
                "subtitle_extensions",
                layer.subtitle_extensions,
                DEFAULT_SUBTITLE_EXTS,
            )?,
            image_extensions: exts(
                "image_extensions",
                layer.image_extensions,
                DEFAULT_IMAGE_EXTS,
            )?,
            nfo_extension,
            // A blank secret is the same as no secret: the endpoint stays off.
            webhook_secret: layer
                .webhook_secret
                .filter(|s| !s.expose().trim().is_empty()),
            alert_webhook_url: resolve_alert_url(layer.alert_webhook_url)?,
            alert_format,
            sync_runs_retention_days,
            sync_runs_retention_count,
            resources: layer.resources.unwrap_or_default(),
            alert_recipient,
            playback_rules: crate::playback_policy::PlaybackPolicy::new(
                layer.playback_rules.unwrap_or_default(),
            )
            .map_err(|e| ConfigError::Invalid {
                field: "playback_rules",
                reason: e.to_string(),
            })?,
            direct_link_rewrites: crate::playback_policy::DirectLinkRewrites::new(
                layer.direct_link_rewrites.unwrap_or_default(),
            )
            .map_err(|e| ConfigError::Invalid {
                field: "direct_link_rewrites",
                reason: e.to_string(),
            })?,
            metrics_unauthenticated: layer.metrics_unauthenticated.unwrap_or(false),
            organizer_write_enabled: layer.organizer_write_enabled.unwrap_or(false),
        })
    }

    /// All bases (canonical first) recognised as Vane-managed in upstream URLs.
    #[must_use]
    pub fn all_internal_bases(&self) -> Vec<&InternalBase> {
        std::iter::once(&self.internal_base)
            .chain(self.internal_base_aliases.iter())
            .collect()
    }
}

/// Minimal bootstrap for the stateless proxy role; no database or netdisk keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyBootstrapConfig {
    pub node_id: NodeId,
    pub metrics_listen: Option<SocketAddr>,
    pub metrics_token: Option<SecretString>,
    pub metrics_unauthenticated: bool,
    pub core_url: crate::entity::UpstreamUrl,
    pub sidecar_token: SecretString,
    pub proxy_listen: SocketAddr,
    pub resolver_listen: Option<SocketAddr>,
    pub sidecar_poll_secs: u64,
    pub log_level: LogLevel,
}
impl ProxyBootstrapConfig {
    pub fn load(cli: &ConfigLayer, env: &dyn EnvSource) -> Result<Self, ConfigError> {
        Self::load_with(cli, env, DEFAULT_CONFIG_PATHS)
    }
    pub fn load_with(
        cli: &ConfigLayer,
        env: &dyn EnvSource,
        paths: &[&str],
    ) -> Result<Self, ConfigError> {
        Self::resolve(ConfigLayer::load_merged(cli, env, paths)?.0)
    }
    pub fn resolve(layer: ConfigLayer) -> Result<Self, ConfigError> {
        let core_url = crate::entity::UpstreamUrl::new(
            &layer.core_url.ok_or(ConfigError::Missing("core_url"))?,
        )
        .map_err(|_| ConfigError::Invalid {
            field: "core_url",
            reason: "expected an HTTP(S) base without credentials, query or fragment".into(),
        })?;
        let sidecar_token = layer
            .sidecar_token
            .filter(|s| !s.expose().trim().is_empty())
            .ok_or(ConfigError::Missing("sidecar_token"))?;
        if layer
            .admin_token
            .as_ref()
            .is_some_and(|s| s == &sidecar_token)
        {
            return Err(ConfigError::Invalid {
                field: "sidecar_token",
                reason: "must differ from admin_token".into(),
            });
        }
        let sidecar_poll_secs = layer.sidecar_poll_secs.unwrap_or(5);
        if !(1..=60).contains(&sidecar_poll_secs) {
            return Err(ConfigError::Invalid {
                field: "sidecar_poll_secs",
                reason: "must be 1–60".into(),
            });
        }
        let metrics_token = layer
            .metrics_token
            .or(layer.admin_token)
            .filter(|s| !s.expose().trim().is_empty());
        if metrics_token.as_ref().is_some_and(|s| s == &sidecar_token) {
            return Err(ConfigError::Invalid {
                field: "metrics_token",
                reason: "must differ from sidecar_token".into(),
            });
        }
        let enabled = layer
            .resolver_enabled
            .unwrap_or(layer.resolver_listen.is_some());
        Ok(Self {
            node_id: resolve_node_id(layer.node_id, NodeRole::Proxy)?,
            metrics_listen: layer.metrics_enabled.unwrap_or(true).then(|| {
                layer
                    .metrics_listen
                    .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 19800)))
            }),
            metrics_token,
            metrics_unauthenticated: layer.metrics_unauthenticated.unwrap_or(false),
            core_url,
            sidecar_token,
            proxy_listen: layer
                .proxy_listen
                .unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], 8097))),
            resolver_listen: enabled.then(|| {
                layer
                    .resolver_listen
                    .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 19798)))
            }),
            sidecar_poll_secs,
            log_level: layer.log_level.unwrap_or_default(),
        })
    }
}

fn resolve_node_id(raw: Option<String>, role: NodeRole) -> Result<NodeId, ConfigError> {
    raw.map(|s| {
        NodeId::new(&s).map_err(|_| ConfigError::Invalid {
            field: "node_id",
            reason: "must match ^[A-Za-z0-9._-]{1,64}$".into(),
        })
    })
    .transpose()
    .map(|id| id.unwrap_or_else(|| NodeId::for_role(role)))
}

/// Default video extension whitelist.
pub const DEFAULT_VIDEO_EXTS: &[&str] = &[
    "mkv", "mp4", "iso", "m2ts", "ts", "avi", "mov", "wmv", "flv", "webm", "mpg", "mpeg", "m4v",
    "rmvb", "vob", "3gp", "tp", "trp",
];
/// Default subtitle extension whitelist.
pub const DEFAULT_SUBTITLE_EXTS: &[&str] = &["srt", "ass", "ssa", "sub", "vtt", "idx", "sup"];
/// Default image extension whitelist.
pub const DEFAULT_IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp", "tbn", "bmp"];

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resource_policy_loads_toml_and_environment_as_validated_groups() {
        let file: ConfigLayer =
            toml::from_str("[resources]\nauth_qps = 0.25\norganizer_waiting = 0").unwrap();
        assert_eq!(file.resources.unwrap().params().auth_qps, 0.25);
        assert_eq!(file.resources.unwrap().params().organizer_waiting, 0);
        let mut env = required_env();
        env.push(("VANE_RESOURCES", r#"{"cloud_qps":3,"sync_running":1}"#));
        let cfg = StaticConfig::resolve(
            file.overridden_by(&ConfigLayer::from_env(&map(&env)).unwrap()),
            None,
        )
        .unwrap();
        assert_eq!(cfg.resources.params().cloud_qps, 3.0);
        assert_eq!(cfg.resources.params().sync_running, 1);
        assert_eq!(
            cfg.resources.params().auth_qps,
            2.0,
            "an environment group replaces the file group"
        );
        for raw in [
            r#"{"cloud_qps":0}"#,
            r#"{"organizer_waiting":65}"#,
            r#"{"unknown":1}"#,
        ] {
            assert!(ConfigLayer::from_env(&map(&[("VANE_RESOURCES", raw)])).is_err());
        }
        assert!(toml::from_str::<ConfigLayer>("[resources]\nauth_qps = nan").is_err());
    }

    #[test]
    fn retention_defaults_merge_and_bounds_are_validated() {
        let mut env = required_env();
        let default = StaticConfig::load_with(&ConfigLayer::default(), &map(&env), &[]).unwrap();
        assert_eq!(
            (
                default.sync_runs_retention_days,
                default.sync_runs_retention_count
            ),
            (0, 0)
        );
        env.extend([
            ("VANE_SYNC_RUNS_RETENTION_DAYS", "30"),
            ("VANE_SYNC_RUNS_RETENTION_COUNT", "1000"),
        ]);
        let cli = ConfigLayer {
            sync_runs_retention_days: Some(7),
            ..Default::default()
        };
        let cfg = StaticConfig::load_with(&cli, &map(&env), &[]).unwrap();
        assert_eq!(
            (cfg.sync_runs_retention_days, cfg.sync_runs_retention_count),
            (7, 1000)
        );
        for invalid in [
            ConfigLayer {
                sync_runs_retention_days: Some(36501),
                ..cli.clone()
            },
            ConfigLayer {
                sync_runs_retention_count: Some(10_000_001),
                ..cli.clone()
            },
        ] {
            assert!(StaticConfig::load_with(&invalid, &map(&env), &[]).is_err());
        }
    }
    #[test]
    fn native_alert_and_playback_config_validate_merge_and_redact() {
        let mut env = required_env();
        env.extend([
            ("VANE_ALERT_FORMAT", "telegram"),
            ("VANE_ALERT_RECIPIENT", "recipient-secret"),
            (
                ENV_ALERT_WEBHOOK_URL,
                "https://api.telegram.org/botSECRET/sendMessage",
            ),
            (
                "VANE_PLAYBACK_RULES",
                r#"[{"action":"origin","user_agents":["legacy"]}]"#,
            ),
            (
                "VANE_DIRECT_LINK_REWRITES",
                r#"[{"from_host":"cdn.example","to_base":"https://relay.example/private-prefix"}]"#,
            ),
        ]);
        let cfg = StaticConfig::load_with(&ConfigLayer::default(), &map(&env), &[]).unwrap();
        assert_eq!(cfg.alert_format, crate::alert::AlertFormat::Telegram);
        assert_eq!(cfg.playback_rules.rules().len(), 1);
        assert_eq!(cfg.direct_link_rewrites.rules().len(), 1);
        let debug = format!("{cfg:?} {cfg}");
        for secret in ["SECRET", "recipient-secret", "private-prefix"] {
            assert!(!debug.contains(secret));
        }
        env.retain(|(key, _)| *key != "VANE_ALERT_RECIPIENT");
        assert!(StaticConfig::load_with(&ConfigLayer::default(), &map(&env), &[]).is_err());
        for key in ["VANE_PLAYBACK_RULES", "VANE_DIRECT_LINK_REWRITES"] {
            let err = ConfigLayer::from_env(&map(&[(key, "invalid-secret")])).unwrap_err();
            assert!(!format!("{err:?} {err}").contains("invalid-secret"));
        }
    }
    #[test]
    fn nodes_follow_role_defaults_and_metrics_never_reuse_sidecar_credentials() {
        for role in [NodeRole::All, NodeRole::Core] {
            let cfg = StaticConfig::load_with_for_role(
                &ConfigLayer::default(),
                &map(&required_env()),
                &[],
                role,
            )
            .unwrap();
            assert_eq!(cfg.node_id, NodeId::for_role(role));
            assert_eq!(cfg.role, role);
        }
        let env = map(&[
            ("VANE_CORE_URL", "http://core"),
            ("VANE_SIDECAR_TOKEN", "sidecar"),
            ("VANE_NODE_ID", "env-node"),
            ("VANE_METRICS_TOKEN", "metrics"),
        ]);
        let cfg = ProxyBootstrapConfig::load_with(
            &ConfigLayer {
                node_id: Some("cli-node".into()),
                ..Default::default()
            },
            &env,
            &[],
        )
        .unwrap();
        assert_eq!(cfg.node_id.as_str(), "cli-node");
        assert_eq!(
            cfg.metrics_listen.unwrap(),
            SocketAddr::from(([127, 0, 0, 1], 19800))
        );
        let mut layer = ConfigLayer::from_env(&env).unwrap();
        layer.metrics_token = layer.sidecar_token.clone();
        assert!(ProxyBootstrapConfig::resolve(layer).is_err());
        let mut layer = ConfigLayer::from_env(&env).unwrap();
        layer.node_id = Some("bad/node".into());
        assert!(ProxyBootstrapConfig::resolve(layer).is_err());
    }

    #[test]
    fn proxy_bootstrap_requires_only_dedicated_core_configuration() {
        let cfg = ProxyBootstrapConfig::load_with(
            &ConfigLayer::default(),
            &map(&[
                ("VANE_CORE_URL", "https://core.lan:19799"),
                ("VANE_SIDECAR_TOKEN", "edge-secret"),
            ]),
            &[],
        )
        .unwrap();
        assert_eq!(cfg.sidecar_poll_secs, 5);
        assert_eq!(cfg.resolver_listen, None);
        assert_eq!(cfg.proxy_listen.port(), 8097);
        assert!(!format!("{cfg:?}").contains("edge-secret"));
        for layer in [
            ConfigLayer::default(),
            ConfigLayer {
                core_url: Some("http://core".into()),
                ..Default::default()
            },
            ConfigLayer {
                core_url: Some("http://user:secret@core".into()),
                sidecar_token: Some(SecretString::new("edge")),
                ..Default::default()
            },
            ConfigLayer {
                core_url: Some("http://core".into()),
                sidecar_token: Some(SecretString::new("edge")),
                sidecar_poll_secs: Some(0),
                ..Default::default()
            },
            ConfigLayer {
                core_url: Some("http://core".into()),
                sidecar_token: Some(SecretString::new("edge")),
                admin_token: Some(SecretString::new("edge")),
                ..Default::default()
            },
        ] {
            let e = ProxyBootstrapConfig::resolve(layer).unwrap_err();
            assert!(!e.to_string().contains("user:secret"));
        }
        let cfg = ProxyBootstrapConfig::resolve(ConfigLayer {
            core_url: Some("http://core".into()),
            sidecar_token: Some(SecretString::new("edge")),
            resolver_enabled: Some(true),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(cfg.resolver_listen.unwrap().port(), 19798);
        let mut layer = ConfigLayer::from_env(&map(&required_env())).unwrap();
        layer.sidecar_token = layer.admin_token.clone();
        assert!(StaticConfig::resolve(layer, None).is_err());
    }

    fn map(pairs: &[(&'static str, &str)]) -> impl EnvSource {
        struct M(std::collections::HashMap<String, String>);
        impl EnvSource for M {
            fn get(&self, key: &str) -> Option<String> {
                self.0.get(key).cloned()
            }
        }
        M(pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect())
    }

    fn required_env() -> Vec<(&'static str, &'static str)> {
        vec![
            (ENV_DATABASE_URL, "postgres://vane:pw@postgres:5432/vane"),
            (ENV_DATA_DIR, "/var/lib/vane"),
            (ENV_ADMIN_TOKEN, "admin-token"),
            (ENV_INTERNAL_BASE, "http://vane.lan:19798"),
        ]
    }

    #[test]
    fn resolver_isolation_defaults_and_strict_precedence_refuse_invalid_values() {
        let mut values = required_env();
        let cfg = StaticConfig::load_with(&ConfigLayer::default(), &map(&values), &[]).unwrap();
        assert_eq!(cfg.resolver_isolation_mode, ResolverIsolationMode::Strict);
        values.push((ENV_RESOLVER_ISOLATION_MODE, "strict"));
        assert_eq!(
            StaticConfig::load_with(&ConfigLayer::default(), &map(&values), &[])
                .unwrap()
                .resolver_isolation_mode,
            ResolverIsolationMode::Strict
        );
        let cli = ConfigLayer {
            resolver_isolation_mode: Some(ResolverIsolationMode::Shared),
            ..Default::default()
        };
        assert_eq!(
            StaticConfig::load_with(&cli, &map(&values), &[])
                .unwrap()
                .resolver_isolation_mode,
            ResolverIsolationMode::Shared
        );
        assert!(ConfigLayer::from_env(&map(&[(ENV_RESOLVER_ISOLATION_MODE, "strcit")])).is_err());
        assert!(toml::from_str::<ConfigLayer>("resolver_isolation_mode = 'strcit'").is_err());
        assert_eq!(
            toml::from_str::<ConfigLayer>("resolver_isolation_mode = 'strict'")
                .unwrap()
                .resolver_isolation_mode,
            Some(ResolverIsolationMode::Strict)
        );
    }

    #[test]
    fn defaults_apply_when_nothing_is_configured() {
        let env_layer = ConfigLayer::from_env(&map(&[])).unwrap();
        assert_eq!(env_layer, ConfigLayer::default());
    }

    #[test]
    fn open115_app_id_is_not_bootstrap_configuration() {
        for value in ["100197369", "not-a-number"] {
            let values = [("VANE_OPEN115_APP_ID", value)];
            let env = map(&values);
            assert_eq!(ConfigLayer::from_env(&env).unwrap(), ConfigLayer::default());
        }
        assert!(toml::from_str::<ConfigLayer>("open115_app_id = 100197369").is_err());
    }

    #[test]
    fn precedence_is_cli_over_env_over_toml_over_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let toml_path = dir.path().join("config.toml");
        fs::write(
            &toml_path,
            r#"
database_url = "postgres://from-toml/vane"
data_dir = "/data"
admin_token = "toml-token"
log_level = "debug"
proxy_listen = "0.0.0.0:9000"
internal_base = "http://toml:19798"
trusted_proxy_hops = 2
"#,
        )
        .unwrap();
        let env = map(&[
            (ENV_DATABASE_URL, "postgres://from-env/vane"),
            (ENV_LOG_LEVEL, "warn"),
            (ENV_INTERNAL_BASE, "http://env:19798"),
        ]);
        let cli = ConfigLayer {
            config_path: Some(toml_path.clone()),
            log_level: Some(LogLevel::Error),
            ..Default::default()
        };
        let cfg = StaticConfig::load_with(&cli, &env, &[]).unwrap();
        assert_eq!(cfg.config_file, Some(toml_path));
        assert_eq!(cfg.database_url.expose(), "postgres://from-env/vane"); // env beats toml
        assert_eq!(cfg.log_level, LogLevel::Error); // cli beats env
        assert_eq!(cfg.internal_base.as_str(), "http://env:19798");
        assert_eq!(cfg.admin_token.expose(), "toml-token"); // only in toml
        assert_eq!(cfg.proxy_listen, "0.0.0.0:9000".parse().unwrap());
        assert_eq!(cfg.trusted_proxy_hops, 2);
        assert_eq!(cfg.resolver_listen, "127.0.0.1:19798".parse().unwrap()); // default
        assert!(cfg.master_key.is_none());
    }

    #[test]
    fn no_file_is_fine_when_env_supplies_every_bootstrap_item() {
        let required = required_env();
        let env = map(&required);
        let cfg = StaticConfig::load_with(&ConfigLayer::default(), &env, &[]).unwrap();
        assert_eq!(cfg.config_file, None);
        assert_eq!(cfg.admin_listen, "127.0.0.1:19799".parse().unwrap());
        assert_eq!(cfg.video_extensions[0].as_str(), "mkv");
        assert_eq!(cfg.nfo_extension.as_str(), "nfo");
        assert_eq!(cfg.all_internal_bases().len(), 1);
    }

    #[test]
    fn missing_required_fields_are_named() {
        let cfg = StaticConfig::load_with(&ConfigLayer::default(), &map(&[]), &[]).unwrap_err();
        assert!(matches!(cfg, ConfigError::Missing("database_url")));
        let required = required_env();
        let env = map(&required[1..]);
        let cfg = StaticConfig::load_with(&ConfigLayer::default(), &env, &[]).unwrap_err();
        assert!(matches!(cfg, ConfigError::Missing("database_url")));
    }

    #[test]
    fn explicit_missing_path_is_an_error_but_default_paths_are_optional() {
        let cwd = std::env::current_dir().unwrap();
        assert!(matches!(
            StaticConfig::load(
                &ConfigLayer {
                    config_path: Some(cwd.join("nope.toml")),
                    ..Default::default()
                },
                &map(&required_env())
            ),
            Err(ConfigError::ReadConfig(_, _))
        ));
        // No default config.toml in the workspace → load succeeds purely from env.
        let cfg =
            StaticConfig::load_with(&ConfigLayer::default(), &map(&required_env()), &[]).unwrap();
        assert_eq!(cfg.config_file, None);
    }

    #[test]
    fn operator_receiver_is_optional_validated_and_redacted() {
        assert_eq!(
            resolve_alert_url(Some(SecretString::new("  "))).unwrap(),
            None
        );
        let mut vars = required_env();
        vars.push((
            ENV_ALERT_WEBHOOK_URL,
            "https://example.test/private?key=secret-marker",
        ));
        let config = StaticConfig::load_with(&ConfigLayer::default(), &map(&vars), &[]).unwrap();
        assert!(
            config
                .alert_webhook_url
                .as_ref()
                .unwrap()
                .expose()
                .contains("secret-marker")
        );
        assert!(!format!("{config:?} {config}").contains("secret-marker"));
        for raw in [
            "file:///secret-marker",
            "http://user:secret-marker@example.test",
            "http://example.test/#secret-marker",
        ] {
            let err = resolve_alert_url(Some(SecretString::new(raw))).unwrap_err();
            assert!(!format!("{err:?} {err}").contains("secret-marker"));
        }
    }

    #[test]
    fn bad_toml_and_unknown_keys_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.toml");
        fs::write(&p, "admin_tokn = \"typo\"").unwrap();
        assert!(matches!(
            ConfigLayer::from_toml_file(&p),
            Err(ConfigError::Parse { .. })
        ));
        fs::write(
            &p,
            "alert_webhook_url = \"https://example.test/secret-marker",
        )
        .unwrap();
        let err = ConfigLayer::from_toml_file(&p).unwrap_err();
        assert!(!format!("{err} {err:?}").contains("secret-marker"));
        fs::write(&p, "log_level = ").unwrap();
        assert!(matches!(
            ConfigLayer::from_toml_file(&p),
            Err(ConfigError::Parse { .. })
        ));
    }

    #[test]
    fn env_parse_errors_name_the_variable() {
        let err = ConfigLayer::from_env(&map(&[(ENV_PROXY_LISTEN, "999.0.0.1:1")])).unwrap_err();
        assert!(matches!(
            err,
            ConfigError::EnvVar {
                key: ENV_PROXY_LISTEN,
                ..
            }
        ));
        let err = ConfigLayer::from_env(&map(&[(ENV_LOG_LEVEL, "loud")])).unwrap_err();
        assert!(matches!(
            err,
            ConfigError::EnvVar {
                key: ENV_LOG_LEVEL,
                ..
            }
        ));
    }

    #[test]
    fn validation_rejects_bad_values() {
        let base = || ConfigLayer {
            database_url: Some(DatabaseUrl::new("x")),
            data_dir: Some(PathBuf::from("/data")),
            admin_token: Some(SecretString::new("t")),
            internal_base: Some("http://vane:19798".into()),
            ..Default::default()
        };
        assert!(matches!(
            StaticConfig::resolve(
                ConfigLayer {
                    data_dir: Some(PathBuf::from("relative")),
                    ..base()
                },
                None
            ),
            Err(ConfigError::Invalid {
                field: "data_dir",
                ..
            })
        ));
        assert!(matches!(
            StaticConfig::resolve(
                ConfigLayer {
                    internal_base: Some("vane:19798".into()),
                    ..base()
                },
                None
            ),
            Err(ConfigError::Invalid {
                field: "internal_base",
                ..
            })
        ));
        assert!(matches!(
            StaticConfig::resolve(
                ConfigLayer {
                    internal_base_aliases: Some(vec!["bad".into()]),
                    ..base()
                },
                None
            ),
            Err(ConfigError::Invalid {
                field: "internal_base_aliases",
                ..
            })
        ));
        assert!(matches!(
            StaticConfig::resolve(
                ConfigLayer {
                    video_extensions: Some(vec!["MK V".into()]),
                    ..base()
                },
                None
            ),
            Err(ConfigError::Invalid {
                field: "video_extensions",
                ..
            })
        ));
        // extensions are lower-cased, not rejected, when merely upper-case
        let ok = StaticConfig::resolve(
            ConfigLayer {
                video_extensions: Some(vec!["MKV".into()]),
                ..base()
            },
            None,
        )
        .unwrap();
        assert_eq!(ok.video_extensions[0].as_str(), "mkv");
        // blank admin token counts as missing
        assert!(matches!(
            StaticConfig::resolve(
                ConfigLayer {
                    admin_token: Some(SecretString::new("  ")),
                    ..base()
                },
                None
            ),
            Err(ConfigError::Missing("admin_token"))
        ));
    }

    #[test]
    fn secrets_never_leak_through_debug_or_display() {
        let env = map(&[
            (ENV_ADMIN_TOKEN, "s3cret-admin"),
            (ENV_MASTER_KEY, "hex:abcd"),
            (ENV_WEBHOOK_SECRET, "wh-s3cret"),
            (ENV_DATA_DIR, "/data"),
            (ENV_INTERNAL_BASE, "http://vane:19798"),
            (ENV_DATABASE_URL, "postgres://u:p@h/db"),
        ]);
        let layer = ConfigLayer::from_env(&env).unwrap();
        assert!(!format!("{layer:?}").contains("s3cret-admin"));
        assert!(!format!("{layer:?}").contains("wh-s3cret"));
        let cfg = StaticConfig::load_with(&ConfigLayer::default(), &env, &[]).unwrap();
        assert!(!format!("{cfg:?}").contains("s3cret-admin"));
        assert!(!format!("{cfg:?}").contains("wh-s3cret"));
        assert!(!format!("{cfg}").contains("abcd"));
        assert!(!format!("{cfg}").contains("wh-s3cret"));
        assert_eq!(
            cfg.master_key.as_ref().map(SecretString::expose),
            Some("hex:abcd")
        );
        assert_eq!(
            cfg.webhook_secret.as_ref().map(SecretString::expose),
            Some("wh-s3cret"),
            "the clear value is reachable only through `expose`"
        );
    }

    #[test]
    fn organizer_write_switch_defaults_off_and_obeys_strict_precedence() {
        let cfg =
            StaticConfig::load_with(&ConfigLayer::default(), &map(&required_env()), &[]).unwrap();
        assert!(!cfg.organizer_write_enabled);
        let mut env = required_env();
        env.push((ENV_ORGANIZER_WRITE_ENABLED, "true"));
        assert!(
            StaticConfig::load_with(&ConfigLayer::default(), &map(&env), &[])
                .unwrap()
                .organizer_write_enabled
        );
        let cli = ConfigLayer {
            organizer_write_enabled: Some(false),
            ..ConfigLayer::default()
        };
        assert!(
            !StaticConfig::load_with(&cli, &map(&env), &[])
                .unwrap()
                .organizer_write_enabled
        );
        assert_eq!(
            toml::from_str::<ConfigLayer>("organizer_write_enabled = true")
                .unwrap()
                .organizer_write_enabled,
            Some(true)
        );
        assert!(ConfigLayer::from_env(&map(&[(ENV_ORGANIZER_WRITE_ENABLED, "maybe")])).is_err());
    }

    #[test]
    fn phase2_static_switches_default_off_and_follow_precedence() {
        // Defaults: no webhook secret, metrics behind the bearer token.
        let cfg =
            StaticConfig::load_with(&ConfigLayer::default(), &map(&required_env()), &[]).unwrap();
        assert_eq!(cfg.webhook_secret, None);
        assert!(!cfg.metrics_unauthenticated);
        assert_eq!(
            ConfigLayer::from_env(&map(&[])).unwrap(),
            ConfigLayer::default()
        );

        // TOML sets both; env overrides the secret and the CLI wins overall.
        let dir = tempfile::tempdir().unwrap();
        let toml_path = dir.path().join("config.toml");
        fs::write(
            &toml_path,
            r#"
webhook_secret = "from-toml"
metrics_unauthenticated = true
"#,
        )
        .unwrap();
        let mut env = required_env();
        env.push((ENV_WEBHOOK_SECRET, "from-env"));
        let env = map(&env);
        let cli = ConfigLayer {
            config_path: Some(toml_path),
            metrics_unauthenticated: Some(false),
            ..Default::default()
        };
        let cfg = StaticConfig::load_with(&cli, &env, &[]).unwrap();
        assert_eq!(
            cfg.webhook_secret.as_ref().map(SecretString::expose),
            Some("from-env")
        );
        assert!(!cfg.metrics_unauthenticated, "CLI beats TOML");

        // Env flag alone (case-insensitive), and a blank secret is no secret.
        let mut env = required_env();
        env.push((ENV_METRICS_UNAUTHENTICATED, "TRUE"));
        env.push((ENV_WEBHOOK_SECRET, "   "));
        let cfg = StaticConfig::load_with(&ConfigLayer::default(), &map(&env), &[]).unwrap();
        assert!(cfg.metrics_unauthenticated);
        assert_eq!(cfg.webhook_secret, None, "blank secret counts as unset");
    }

    #[test]
    fn boolean_env_switches_are_strict() {
        for bad in ["yes", "1", "on", "maybe"] {
            let pairs = [(ENV_METRICS_UNAUTHENTICATED, bad)];
            let err = ConfigLayer::from_env(&map(&pairs)).unwrap_err();
            assert!(
                matches!(
                    err,
                    ConfigError::EnvVar {
                        key: ENV_METRICS_UNAUTHENTICATED,
                        ..
                    }
                ),
                "{bad:?} must be rejected"
            );
        }
        for (raw, want) in [("true", true), ("False", false), (" true ", true)] {
            let pairs = [(ENV_METRICS_UNAUTHENTICATED, raw)];
            let layer = ConfigLayer::from_env(&map(&pairs)).unwrap();
            assert_eq!(layer.metrics_unauthenticated, Some(want), "{raw:?}");
        }
    }
}

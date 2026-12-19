//! Every setting from `application.yml`, `application-prod.yml` and `application-lab.yml`, under
//! the same environment variable names and with the same defaults.
//!
//! Profiles come from `JANUS_PROFILES`, falling back to `SPRING_PROFILES_ACTIVE` (comma list).
//! `prod` requires the three secret files and refuses a weak bootstrap password; `lab` changes the
//! handful of defaults that profile changes. A variable that is set always wins over a profile.
//!
//! Secrets: Spring imported `optional:configtree:/run/secrets/`, so the files `postgres_password`,
//! `admin_password` and `openbao_token` in that directory (`JANUS_SECRETS_DIR` overrides it) are
//! properties of those names, one trailing newline trimmed. Without `prod` they are only fallbacks
//! (`OPENBAO_TOKEN` falls back to `openbao_token`); with `prod` they replace the variables entirely,
//! as `application-prod.yml` does.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use chrono_tz::Tz;
use ipnet::IpNet;
use regex::Regex;

use crate::auth::policy::check_password;
use crate::scheduler::CronSchedule;

pub const DEFAULT_TRUSTED_PROXIES: &str =
    "127.0.0.0/8, ::1/128, 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 169.254.0.0/16, fe80::/10, fc00::/7";

/// Where configuration values are read from. [`Source::from_env`] is the process; tests build one
/// from a map.
#[derive(Debug, Clone, Default)]
pub struct Source {
    vars: HashMap<String, String>,
    secrets_dir: Option<PathBuf>,
}

impl Source {
    pub fn from_env() -> Self {
        let vars: HashMap<String, String> = std::env::vars().collect();
        let secrets_dir = vars.get("JANUS_SECRETS_DIR").cloned().unwrap_or_else(|| "/run/secrets".into());
        Self { vars, secrets_dir: Some(PathBuf::from(secrets_dir)) }
    }

    pub fn from_map<K: Into<String>, V: Into<String>>(vars: impl IntoIterator<Item = (K, V)>) -> Self {
        Self { vars: vars.into_iter().map(|(k, v)| (k.into(), v.into())).collect(), secrets_dir: None }
    }

    pub fn with_secrets_dir(mut self, dir: impl AsRef<Path>) -> Self {
        self.secrets_dir = Some(dir.as_ref().to_path_buf());
        self
    }

    /// A variable, treating an empty value as set (Spring does too).
    pub fn var(&self, name: &str) -> Option<String> {
        self.vars.get(name).cloned()
    }

    /// A configtree property: the file, else a variable of the same name.
    pub fn secret(&self, name: &str) -> Option<String> {
        if let Some(dir) = &self.secrets_dir
            && let Ok(mut value) = std::fs::read_to_string(dir.join(name))
        {
            if value.ends_with("\r\n") {
                value.truncate(value.len() - 2);
            } else if value.ends_with('\n') {
                value.truncate(value.len() - 1);
            }
            return Some(value);
        }
        self.var(name)
    }

    fn string(&self, name: &str, default: &str) -> String {
        self.var(name).unwrap_or_else(|| default.to_string())
    }

    fn parse<T: std::str::FromStr>(&self, name: &str, default: T) -> anyhow::Result<T>
    where
        T::Err: std::fmt::Display,
    {
        match self.var(name) {
            None => Ok(default),
            Some(raw) => raw.trim().parse().map_err(|e| anyhow!("{name}={raw:?} is not usable: {e}")),
        }
    }

    fn bool(&self, name: &str, default: bool) -> anyhow::Result<bool> {
        match self.var(name) {
            None => Ok(default),
            Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
                "true" | "on" | "yes" | "1" => Ok(true),
                "false" | "off" | "no" | "0" => Ok(false),
                _ => bail!("{name}={raw:?} is not a boolean"),
            },
        }
    }

    fn duration(&self, name: &str, default: &str, unit: Unit) -> anyhow::Result<Duration> {
        let raw = self.string(name, default);
        parse_duration(&raw, unit).with_context(|| format!("{name}={raw:?} is not a duration"))
    }

    fn millis(&self, name: &str, default: u64) -> anyhow::Result<Duration> {
        Ok(Duration::from_millis(self.parse(name, default)?))
    }

    fn seconds(&self, name: &str, default: u64) -> anyhow::Result<Duration> {
        Ok(Duration::from_secs(self.parse(name, default)?))
    }
}

/// The unit a bare number is read in (`@DurationUnit`; milliseconds unless the property says).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Millis,
    Seconds,
}

/// Spring's `Duration` conversion: `15m`, `30d`, `8h`, `500ms`, `10s`, `PT15M`, or a bare number in
/// `unit`.
pub fn parse_duration(raw: &str, unit: Unit) -> anyhow::Result<Duration> {
    let s = raw.trim();
    if s.is_empty() {
        bail!("empty duration");
    }
    if s.starts_with(['P', 'p']) {
        return parse_iso_duration(s);
    }
    let split = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (number, suffix) = s.split_at(split);
    let n: u64 = number.parse().map_err(|_| anyhow!("not a number"))?;
    Ok(match suffix.trim().to_ascii_lowercase().as_str() {
        "" => match unit {
            Unit::Millis => Duration::from_millis(n),
            Unit::Seconds => Duration::from_secs(n),
        },
        "ns" => Duration::from_nanos(n),
        "us" => Duration::from_micros(n),
        "ms" => Duration::from_millis(n),
        "s" => Duration::from_secs(n),
        "m" => Duration::from_secs(n * 60),
        "h" => Duration::from_secs(n * 3600),
        "d" => Duration::from_secs(n * 86_400),
        other => bail!("unknown unit {other:?}"),
    })
}

fn parse_iso_duration(s: &str) -> anyhow::Result<Duration> {
    let upper = s.to_ascii_uppercase();
    let rest = upper.strip_prefix('P').ok_or_else(|| anyhow!("not ISO-8601"))?;
    let (days, time) = match rest.split_once('T') {
        Some((d, t)) => (d, t),
        None => (rest, ""),
    };
    let mut total = 0f64;
    if !days.is_empty() {
        let d = days.strip_suffix('D').ok_or_else(|| anyhow!("only days are allowed before T"))?;
        total += d.parse::<f64>()? * 86_400.0;
    }
    let mut number = String::new();
    for c in time.chars() {
        match c {
            '0'..='9' | '.' => number.push(c),
            'H' | 'M' | 'S' => {
                let n: f64 = number.parse()?;
                number.clear();
                total += n * match c {
                    'H' => 3600.0,
                    'M' => 60.0,
                    _ => 1.0,
                };
            }
            _ => bail!("unexpected {c:?}"),
        }
    }
    if !number.is_empty() {
        bail!("dangling number");
    }
    Ok(Duration::from_secs_f64(total))
}

/// The hops Janus sits behind (`server.tomcat.remoteip.internal-proxies`). A comma list of CIDR
/// blocks or addresses; a value that is not one is read as a Tomcat-style regular expression over
/// the textual address, which is what the property was before Tomcat accepted CIDR.
#[derive(Debug, Clone)]
pub enum TrustedProxies {
    Cidrs(Vec<IpNet>),
    Pattern(Regex),
}

impl TrustedProxies {
    pub fn parse(raw: &str) -> anyhow::Result<Self> {
        let entries: Vec<&str> = raw.split(',').map(str::trim).filter(|e| !e.is_empty()).collect();
        let parsed: Option<Vec<IpNet>> = entries
            .iter()
            .map(|e| e.parse::<IpNet>().ok().or_else(|| e.parse::<IpAddr>().ok().map(IpNet::from)))
            .collect();
        match parsed {
            Some(cidrs) => Ok(Self::Cidrs(cidrs)),
            None => Ok(Self::Pattern(
                Regex::new(&format!("^(?:{raw})$")).context("JANUS_TRUSTED_PROXIES is neither CIDRs nor a regex")?,
            )),
        }
    }

    pub fn contains(&self, address: &str) -> bool {
        match self {
            Self::Cidrs(cidrs) => match address.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
                Ok(ip) => {
                    let ip = ip.to_canonical();
                    cidrs.iter().any(|net| net.contains(&ip))
                }
                Err(_) => false,
            },
            Self::Pattern(re) => re.is_match(address),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub profiles: Vec<String>,
    pub server: ServerConfig,
    pub database: DatabaseConfig,
    pub session: SessionConfig,
    pub trusted_proxies: TrustedProxies,
    pub admin: AdminConfig,
    /// `janus.cors-origins`: console origins allowed on `/api/admin/**`. `*` is refused at startup.
    pub cors_origins: Vec<String>,
    /// `janus.public-url`: where a browser reaches this deployment (OAuth callback, MCP issuer).
    pub public_url: String,
    /// `janus.console-url`: where to send people back to after an authorisation.
    pub console_url: String,
    pub oauth: OAuthConfig,
    pub mcp: McpConfig,
    pub onboarding: OnboardingConfig,
    pub audit: AuditConfig,
    pub openbao: OpenBaoConfig,
    pub security: SecurityConfig,
    pub gateway: GatewayConfig,
    pub notifications: NotificationsConfig,
    /// `spring.mail.*`: present only when `SPRING_MAIL_HOST` is set.
    pub mail: Option<MailConfig>,
    pub logging: LoggingConfig,
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// `SERVER_PORT` (8080) on `SERVER_ADDRESS` (0.0.0.0).
    pub bind: SocketAddr,
    /// `server.max-http-request-header-size: 16KB`.
    pub max_header_bytes: usize,
    /// `server.shutdown: graceful` under `prod` and `lab`; immediate otherwise.
    pub graceful_shutdown: bool,
    /// `spring.lifecycle.timeout-per-shutdown-phase` (`SPRING_LIFECYCLE_TIMEOUT_PER_SHUTDOWN_PHASE`, 30s).
    pub shutdown_timeout: Duration,
    /// Largest JSON body read by [`crate::extract::ApiJson`] on non-gateway routes
    /// (`JANUS_MAX_JSON_BYTES`, 10 MiB; Tomcat had no limit).
    pub max_json_bytes: usize,
}

#[derive(Debug, Clone)]
pub struct DatabaseConfig {
    /// A `postgres://` URL. `JANUS_DATABASE_URL` may be a JDBC URL; it is converted.
    pub url: String,
    pub username: String,
    pub password: String,
    pub pool_size: u32,
    pub connect_timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// `JANUS_SESSION_TIMEOUT` (8h), an inactivity timeout like Tomcat's.
    pub timeout: Duration,
    /// `Secure` on the session cookie (prod).
    pub cookie_secure: bool,
}

#[derive(Debug, Clone)]
pub struct AdminConfig {
    /// `JANUS_ADMIN_PASSWORD`: the bootstrap account's first password.
    pub password: String,
    /// `JANUS_ADMIN_EMAIL`.
    pub email: String,
}

#[derive(Debug, Clone)]
pub struct OAuthConfig {
    pub access_token_ttl: Duration,
    pub refresh_token_ttl: Duration,
    pub refresh_enabled: bool,
    pub max_active_tokens: u32,
    pub max_active_tokens_per_application: u32,
    /// `janus.oauth.refresh-sweep-millis` (1h).
    pub refresh_sweep: Duration,
    /// `janus.authorization-sweep-millis` (15 min), the abandoned consent sweep.
    pub authorization_sweep: Duration,
}

impl OAuthConfig {
    /// `OAuthProperties.applicationTokenCeiling()`.
    pub fn application_token_ceiling(&self) -> u32 {
        if self.max_active_tokens_per_application > 0 {
            self.max_active_tokens_per_application
        } else {
            (self.max_active_tokens / 10).max(8)
        }
    }
}

#[derive(Debug, Clone)]
pub struct McpConfig {
    pub access_token_ttl: Duration,
    pub refresh_token_ttl: Duration,
    /// `janus.mcp.sweep-millis` (15 min).
    pub sweep: Duration,
}

/// How a service is brought onto Janus without a secret passing through an assistant: credentials
/// requested before their value exists, keys fetched by the service itself (RFC 8628), and the
/// ceilings on what one MCP connection may do on its own.
#[derive(Debug, Clone)]
pub struct OnboardingConfig {
    /// `JANUS_CREDENTIAL_REQUEST_TTL` (7d): how long a requested credential waits for its value
    /// before it is swept and its owner told.
    pub credential_request_ttl: Duration,
    /// `JANUS_ENROLLMENT_TTL` (15m): how long a device authorization waits for somebody to approve it.
    pub enrollment_ttl: Duration,
    /// `JANUS_MCP_ENROLLMENT_WINDOW` (24h): how recently an assistant must have registered a service
    /// to approve that service's enrolment itself.
    pub mcp_enrollment_window: Duration,
    /// `JANUS_MCP_MAX_GRANTS_PER_DAY` (10): grants one MCP connection may create in a rolling day.
    pub mcp_max_grants_per_day: u32,
}

#[derive(Debug, Clone)]
pub struct AuditConfig {
    pub traffic_days: u32,
    pub administrative_days: u32,
    pub sweep_cron: CronSchedule,
    pub batch_size: u32,
}

#[derive(Debug, Clone)]
pub struct OpenBaoConfig {
    pub address: String,
    pub token: String,
    pub kv_mount: String,
    pub secret_deletion_retry: Duration,
    pub token_renewal_initial_delay: Duration,
    pub token_renewal_interval: Duration,
    /// How long a secret read for the gateway is kept in memory (`JANUS_SECRET_CACHE_TTL_SECONDS`,
    /// 60). Zero turns the cache off.
    pub secret_cache_ttl: Duration,
}

#[derive(Debug, Clone)]
pub struct SecurityConfig {
    pub max_auth_failures: u32,
    pub auth_failure_window: Duration,
    pub auth_block: Duration,
    pub rate_limit: RateLimitConfig,
}

#[derive(Debug, Clone, Copy)]
pub struct RateLimitConfig {
    pub admin_per_minute: u32,
    pub admin_burst: u32,
    pub gateway_per_minute: u32,
    pub gateway_burst: u32,
}

#[derive(Debug, Clone)]
pub struct GatewayConfig {
    pub allow_private_destinations: bool,
    pub private_destinations_enabled: bool,
    pub max_response_bytes: u64,
    pub max_request_bytes: u64,
    pub connect_timeout: Duration,
    pub response_timeout: Duration,
    pub ping_timeout: Duration,
    pub cache: CacheConfig,
    pub transform: TransformConfig,
    pub authorization: AuthorizationCacheConfig,
    pub throttle: ThrottleConfig,
    pub retry: RetryConfig,
    pub graphql: GraphQlConfig,
}

#[derive(Debug, Clone, Copy)]
pub struct CacheConfig {
    pub enabled: bool,
    pub max_entries: u32,
    pub max_entry_bytes: u64,
    pub max_total_bytes: u64,
    pub stale_if_error: Duration,
}

#[derive(Debug, Clone, Copy)]
pub struct TransformConfig {
    pub enabled: bool,
    pub max_bytes: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct AuthorizationCacheConfig {
    pub enabled: bool,
    pub ttl: Duration,
    pub max_entries: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct ThrottleConfig {
    pub max_wait: Duration,
    pub max_cooldown: Duration,
}

#[derive(Debug, Clone, Copy)]
pub struct RetryConfig {
    pub max_attempts: u32,
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
}

#[derive(Debug, Clone, Copy)]
pub struct GraphQlConfig {
    pub stream_idle_timeout: Duration,
    /// Zero: no limit.
    pub max_stream: Duration,
    pub max_streams_per_application: u32,
    pub max_operations_per_socket: u32,
    pub persisted_queries: u32,
    pub max_batch: u32,
}

#[derive(Debug, Clone)]
pub struct NotificationsConfig {
    pub check_cron: CronSchedule,
    pub notice_days: u32,
    pub warning_days: u32,
    pub email: EmailConfig,
}

#[derive(Debug, Clone)]
pub struct EmailConfig {
    pub enabled: bool,
    pub recipients: Vec<String>,
    pub from: String,
    pub subject_prefix: String,
}

#[derive(Debug, Clone)]
pub struct MailConfig {
    pub host: String,
    /// `SPRING_MAIL_PORT` (25, JavaMail's default).
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    /// `SPRING_MAIL_PROPERTIES_MAIL_SMTP_STARTTLS_ENABLE`.
    pub starttls: bool,
    /// `SPRING_MAIL_PROPERTIES_MAIL_SMTP_AUTH`.
    pub auth: bool,
}

#[derive(Debug, Clone)]
pub struct LoggingConfig {
    /// `JANUS_LOG_FORMAT=json` for one JSON object per line; plain text otherwise.
    pub json: bool,
    /// `RUST_LOG` filter, else `JANUS_LOG_LEVEL`, else `info`.
    pub filter: String,
}

impl Config {
    /// Reads the process environment and `/run/secrets`.
    pub fn from_env() -> anyhow::Result<Self> {
        Self::load(&Source::from_env())
    }

    pub fn has_profile(&self, name: &str) -> bool {
        self.profiles.iter().any(|p| p == name)
    }

    pub fn load(src: &Source) -> anyhow::Result<Self> {
        let profiles: Vec<String> = src
            .var("JANUS_PROFILES")
            .or_else(|| src.var("SPRING_PROFILES_ACTIVE"))
            .unwrap_or_default()
            .split(',')
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect();
        let prod = profiles.iter().any(|p| p == "prod");
        let lab = profiles.iter().any(|p| p == "lab");

        let required_secret = |name: &str| -> anyhow::Result<String> {
            src.secret(name).ok_or_else(|| {
                anyhow!("the prod profile requires the secret {name} (a file in the secrets directory or a variable)")
            })
        };

        let tz_default = if lab { src.var("TZ").unwrap_or_else(|| "UTC".into()) } else { "UTC".into() };
        let zone = |name: &str| -> anyhow::Result<Tz> {
            let raw = src.var(name).unwrap_or_else(|| tz_default.clone());
            raw.trim().parse::<Tz>().map_err(|e| anyhow!("{name}={raw:?} is not a time zone: {e}"))
        };

        let port: u16 = src.parse("SERVER_PORT", 8080)?;
        let address: IpAddr = src.parse("SERVER_ADDRESS", IpAddr::from([0, 0, 0, 0]))?;

        let database = DatabaseConfig {
            url: jdbc_to_postgres(&src.string("JANUS_DATABASE_URL", "jdbc:postgresql://localhost:5432/janus"))?,
            username: src.string("JANUS_DATABASE_USERNAME", "janus"),
            password: if prod { required_secret("postgres_password")? } else { src.string("JANUS_DATABASE_PASSWORD", "janus") },
            pool_size: src.parse("JANUS_DATABASE_POOL_SIZE", if lab { 5 } else { 10 })?,
            connect_timeout: Duration::from_secs(10),
        };

        let admin = AdminConfig {
            password: if prod {
                required_secret("admin_password")?
            } else {
                src.string("JANUS_ADMIN_PASSWORD", "change-me-in-production")
            },
            email: src.string("JANUS_ADMIN_EMAIL", "admin@localhost"),
        };

        let cors_origins: Vec<String> = src
            .string("JANUS_CORS_ORIGINS", "http://localhost:5173")
            .split(',')
            .map(|o| o.trim().to_string())
            .filter(|o| !o.is_empty())
            .collect();
        if cors_origins.iter().any(|o| o == "*") {
            bail!("janus.cors-origins must name explicit origins; '*' is not accepted");
        }

        let oauth = OAuthConfig {
            access_token_ttl: src.duration("JANUS_ACCESS_TOKEN_TTL", "15m", Unit::Millis)?,
            refresh_token_ttl: src.duration("JANUS_REFRESH_TOKEN_TTL", "30d", Unit::Millis)?,
            refresh_enabled: src.bool("JANUS_REFRESH_TOKENS_ENABLED", true)?,
            max_active_tokens: src.parse("JANUS_MAX_ACTIVE_TOKENS", 10_000)?,
            max_active_tokens_per_application: src.parse("JANUS_MAX_ACTIVE_TOKENS_PER_APPLICATION", 0)?,
            refresh_sweep: src.millis("JANUS_OAUTH_REFRESH_SWEEP_MILLIS", 3_600_000)?,
            authorization_sweep: src.millis("JANUS_AUTHORIZATION_SWEEP_MILLIS", 900_000)?,
        };
        if oauth.access_token_ttl.is_zero() {
            bail!("janus.oauth.access-token-ttl must be positive");
        }
        if oauth.refresh_token_ttl.is_zero() {
            bail!("janus.oauth.refresh-token-ttl must be positive");
        }
        if oauth.refresh_token_ttl < oauth.access_token_ttl {
            bail!("janus.oauth.refresh-token-ttl must not be shorter than the access token it renews");
        }
        if oauth.max_active_tokens < 1 {
            bail!("janus.oauth.max-active-tokens must be positive");
        }

        let openbao_token = if prod {
            required_secret("openbao_token")?
        } else {
            src.var("OPENBAO_TOKEN").or_else(|| src.secret("openbao_token")).unwrap_or_default()
        };
        let openbao = OpenBaoConfig {
            address: src.string("OPENBAO_ADDR", "http://localhost:8200"),
            token: openbao_token,
            kv_mount: src.string("OPENBAO_KV_MOUNT", "secret"),
            secret_deletion_retry: src.millis("JANUS_OPENBAO_SECRET_DELETION_RETRY_MILLIS", 60_000)?,
            token_renewal_initial_delay: src.millis("JANUS_OPENBAO_TOKEN_RENEWAL_INITIAL_DELAY_MILLIS", 30_000)?,
            token_renewal_interval: src.millis("JANUS_OPENBAO_TOKEN_RENEWAL_MILLIS", 43_200_000)?,
            secret_cache_ttl: src.seconds("JANUS_SECRET_CACHE_TTL_SECONDS", 60)?,
        };
        if openbao.address.trim().is_empty() {
            bail!("janus.openbao.address must be configured");
        }

        let cache_total_default = if lab { 134_217_728 } else { 67_108_864 };
        let cache_entries_default = if lab { 2000 } else { 1000 };
        let gateway = GatewayConfig {
            allow_private_destinations: src.bool("JANUS_ALLOW_PRIVATE_DESTINATIONS", false)?,
            private_destinations_enabled: src.bool("JANUS_PRIVATE_DESTINATIONS_ENABLED", lab)?,
            max_response_bytes: src.parse("JANUS_MAX_RESPONSE_BYTES", 10_485_760)?,
            max_request_bytes: src.parse("JANUS_MAX_REQUEST_BYTES", 10_485_760)?,
            connect_timeout: src.millis("JANUS_CONNECT_TIMEOUT_MILLIS", 5000)?,
            response_timeout: src.seconds("JANUS_RESPONSE_TIMEOUT_SECONDS", 30)?,
            ping_timeout: src.seconds("JANUS_PING_TIMEOUT_SECONDS", 5)?,
            cache: CacheConfig {
                enabled: src.bool("JANUS_CACHE_ENABLED", true)?,
                max_entries: src.parse("JANUS_CACHE_MAX_ENTRIES", cache_entries_default)?,
                max_entry_bytes: src.parse("JANUS_CACHE_MAX_ENTRY_BYTES", 1_048_576)?,
                max_total_bytes: src.parse("JANUS_CACHE_MAX_TOTAL_BYTES", cache_total_default)?,
                stale_if_error: src.seconds("JANUS_CACHE_STALE_IF_ERROR_SECONDS", 300)?,
            },
            transform: TransformConfig {
                enabled: src.bool("JANUS_TRANSFORM_ENABLED", true)?,
                max_bytes: src.parse("JANUS_MAX_TRANSFORM_BYTES", 2_097_152)?,
            },
            authorization: AuthorizationCacheConfig {
                enabled: src.bool("JANUS_AUTHORIZATION_CACHE_ENABLED", true)?,
                ttl: src.seconds("JANUS_AUTHORIZATION_CACHE_TTL_SECONDS", 10)?,
                max_entries: src.parse("JANUS_AUTHORIZATION_CACHE_MAX_ENTRIES", 5000)?,
            },
            throttle: ThrottleConfig {
                max_wait: src.millis("JANUS_THROTTLE_MAX_WAIT_MILLIS", 2000)?,
                max_cooldown: src.seconds("JANUS_THROTTLE_MAX_COOLDOWN_SECONDS", 300)?,
            },
            retry: RetryConfig {
                max_attempts: src.parse("JANUS_RETRY_MAX_ATTEMPTS", 2)?,
                initial_backoff: src.millis("JANUS_RETRY_INITIAL_BACKOFF_MILLIS", 200)?,
                max_backoff: src.millis("JANUS_RETRY_MAX_BACKOFF_MILLIS", 2000)?,
            },
            graphql: GraphQlConfig {
                stream_idle_timeout: src.seconds("JANUS_GRAPHQL_STREAM_IDLE_TIMEOUT_SECONDS", 300)?,
                max_stream: src.seconds("JANUS_GRAPHQL_MAX_STREAM_SECONDS", 0)?,
                max_streams_per_application: src.parse("JANUS_GRAPHQL_MAX_STREAMS_PER_APPLICATION", 20)?,
                max_operations_per_socket: src.parse("JANUS_GRAPHQL_MAX_OPERATIONS_PER_SOCKET", 100)?,
                persisted_queries: src.parse("JANUS_GRAPHQL_PERSISTED_QUERIES", 5000)?,
                max_batch: src.parse("JANUS_GRAPHQL_MAX_BATCH", 25)?,
            },
        };

        let audit = AuditConfig {
            traffic_days: src.parse("JANUS_AUDIT_TRAFFIC_RETENTION_DAYS", 30)?,
            administrative_days: src.parse("JANUS_AUDIT_RETENTION_DAYS", 365)?,
            sweep_cron: CronSchedule::parse(
                &src.string("JANUS_AUDIT_SWEEP_CRON", "0 45 3 * * *"),
                zone("JANUS_AUDIT_SWEEP_ZONE")?,
            )
            .context("JANUS_AUDIT_SWEEP_CRON")?,
            batch_size: src.parse("JANUS_AUDIT_SWEEP_BATCH_SIZE", 5000)?,
        };

        let notifications = NotificationsConfig {
            check_cron: CronSchedule::parse(
                &src.string("JANUS_EXPIRY_CHECK_CRON", "0 15 7 * * *"),
                zone("JANUS_EXPIRY_CHECK_ZONE")?,
            )
            .context("JANUS_EXPIRY_CHECK_CRON")?,
            notice_days: src.parse("JANUS_EXPIRY_NOTICE_DAYS", 30)?,
            warning_days: src.parse("JANUS_EXPIRY_WARNING_DAYS", 7)?,
            email: EmailConfig {
                enabled: src.bool("JANUS_EXPIRY_EMAIL_ENABLED", false)?,
                recipients: src
                    .string("JANUS_EXPIRY_EMAIL_RECIPIENTS", "")
                    .split(',')
                    .map(|r| r.trim().to_string())
                    .filter(|r| !r.is_empty())
                    .collect(),
                from: src.string("JANUS_EXPIRY_EMAIL_FROM", "janus@localhost"),
                subject_prefix: src.string("JANUS_EXPIRY_EMAIL_SUBJECT_PREFIX", "[Janus]"),
            },
        };

        let mail = match src.var("SPRING_MAIL_HOST").filter(|h| !h.trim().is_empty()) {
            None => None,
            Some(host) => Some(MailConfig {
                host,
                port: src.parse("SPRING_MAIL_PORT", 25)?,
                username: src.var("SPRING_MAIL_USERNAME").filter(|v| !v.is_empty()),
                password: src.var("SPRING_MAIL_PASSWORD").filter(|v| !v.is_empty()),
                starttls: src.bool("SPRING_MAIL_PROPERTIES_MAIL_SMTP_STARTTLS_ENABLE", false)?,
                auth: src.bool("SPRING_MAIL_PROPERTIES_MAIL_SMTP_AUTH", false)?,
            }),
        };

        let onboarding = OnboardingConfig {
            credential_request_ttl: src.duration("JANUS_CREDENTIAL_REQUEST_TTL", "7d", Unit::Millis)?,
            enrollment_ttl: src.duration("JANUS_ENROLLMENT_TTL", "15m", Unit::Millis)?,
            mcp_enrollment_window: src.duration("JANUS_MCP_ENROLLMENT_WINDOW", "24h", Unit::Millis)?,
            mcp_max_grants_per_day: src.parse("JANUS_MCP_MAX_GRANTS_PER_DAY", 10)?,
        };
        if onboarding.credential_request_ttl.is_zero() || onboarding.enrollment_ttl.is_zero() {
            bail!("janus.credential-request-ttl and janus.enrollment-ttl must be positive");
        }

        let config = Config {
            server: ServerConfig {
                bind: SocketAddr::new(address, port),
                max_header_bytes: 16 * 1024,
                graceful_shutdown: prod || lab,
                shutdown_timeout: src.duration("SPRING_LIFECYCLE_TIMEOUT_PER_SHUTDOWN_PHASE", "30s", Unit::Millis)?,
                max_json_bytes: src.parse("JANUS_MAX_JSON_BYTES", 10 * 1024 * 1024)?,
            },
            database,
            session: SessionConfig {
                timeout: src.duration("JANUS_SESSION_TIMEOUT", "8h", Unit::Seconds)?,
                cookie_secure: prod,
            },
            trusted_proxies: TrustedProxies::parse(&src.string("JANUS_TRUSTED_PROXIES", DEFAULT_TRUSTED_PROXIES))?,
            admin,
            cors_origins,
            public_url: src.string("JANUS_PUBLIC_URL", "http://localhost:8080"),
            console_url: src.string("JANUS_CONSOLE_URL", "http://localhost:5173"),
            oauth,
            mcp: McpConfig {
                access_token_ttl: src.duration("JANUS_MCP_ACCESS_TOKEN_TTL", "1h", Unit::Millis)?,
                refresh_token_ttl: src.duration("JANUS_MCP_REFRESH_TOKEN_TTL", "30d", Unit::Millis)?,
                sweep: src.millis("JANUS_MCP_SWEEP_MILLIS", 900_000)?,
            },
            onboarding,
            audit,
            openbao,
            security: SecurityConfig {
                max_auth_failures: src.parse("JANUS_MAX_AUTH_FAILURES", 10)?,
                auth_failure_window: src.seconds("JANUS_AUTH_FAILURE_WINDOW_SECONDS", 300)?,
                auth_block: src.seconds("JANUS_AUTH_BLOCK_SECONDS", 900)?,
                rate_limit: RateLimitConfig {
                    admin_per_minute: src.parse("JANUS_RATE_LIMIT_ADMIN_PER_MINUTE", 1200)?,
                    admin_burst: src.parse("JANUS_RATE_LIMIT_ADMIN_BURST", 240)?,
                    gateway_per_minute: src.parse("JANUS_RATE_LIMIT_GATEWAY_PER_MINUTE", 6000)?,
                    gateway_burst: src.parse("JANUS_RATE_LIMIT_GATEWAY_BURST", 1200)?,
                },
            },
            gateway,
            notifications,
            mail,
            logging: LoggingConfig {
                json: src.var("JANUS_LOG_FORMAT").is_some_and(|f| f.eq_ignore_ascii_case("json")),
                filter: src
                    .var("RUST_LOG")
                    .or_else(|| src.var("JANUS_LOG_LEVEL"))
                    .unwrap_or_else(|| "info".into()),
            },
            profiles,
        };

        // AdminCredentialsValidator: a guessable console password is a failed deployment.
        if prod && let Err(reason) = check_password(crate::auth::BOOTSTRAP_USERNAME, &config.admin.password) {
            bail!("janus.admin.password is not usable in production: {reason}");
        }
        Ok(config)
    }
}

/// `jdbc:postgresql://host:5432/db?x=y` → `postgres://host:5432/db?x=y`. A `postgres://` or
/// `postgresql://` URL is returned unchanged. Credentials come from their own variables.
pub fn jdbc_to_postgres(raw: &str) -> anyhow::Result<String> {
    let raw = raw.trim();
    let rest = raw
        .strip_prefix("jdbc:postgresql://")
        .or_else(|| raw.strip_prefix("postgresql://"))
        .or_else(|| raw.strip_prefix("postgres://"))
        .ok_or_else(|| anyhow!("JANUS_DATABASE_URL must be jdbc:postgresql://… or postgres://…, got {raw:?}"))?;
    Ok(format!("postgres://{rest}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_like_spring() {
        assert_eq!(parse_duration("15m", Unit::Millis).unwrap(), Duration::from_secs(900));
        assert_eq!(parse_duration("30d", Unit::Millis).unwrap(), Duration::from_secs(30 * 86_400));
        assert_eq!(parse_duration("8h", Unit::Seconds).unwrap(), Duration::from_secs(8 * 3600));
        assert_eq!(parse_duration("500", Unit::Millis).unwrap(), Duration::from_millis(500));
        assert_eq!(parse_duration("500", Unit::Seconds).unwrap(), Duration::from_secs(500));
        assert_eq!(parse_duration("250ms", Unit::Seconds).unwrap(), Duration::from_millis(250));
        assert_eq!(parse_duration("PT15M", Unit::Millis).unwrap(), Duration::from_secs(900));
        assert_eq!(parse_duration("P1DT2H", Unit::Millis).unwrap(), Duration::from_secs(93_600));
        assert!(parse_duration("15 parsecs", Unit::Millis).is_err());
    }

    #[test]
    fn defaults_match_application_yml() {
        let c = Config::load(&Source::from_map::<&str, &str>([])).unwrap();
        assert!(c.profiles.is_empty());
        assert_eq!(c.database.url, "postgres://localhost:5432/janus");
        assert_eq!(c.database.username, "janus");
        assert_eq!(c.database.pool_size, 10);
        assert_eq!(c.session.timeout, Duration::from_secs(8 * 3600));
        assert!(!c.session.cookie_secure);
        assert_eq!(c.admin.password, "change-me-in-production");
        assert_eq!(c.cors_origins, vec!["http://localhost:5173"]);
        assert_eq!(c.oauth.access_token_ttl, Duration::from_secs(900));
        assert_eq!(c.oauth.application_token_ceiling(), 1000);
        assert_eq!(c.security.rate_limit.gateway_per_minute, 6000);
        assert_eq!(c.gateway.cache.max_total_bytes, 67_108_864);
        assert!(!c.gateway.private_destinations_enabled);
        assert_eq!(c.audit.sweep_cron.expression(), "0 45 3 * * *");
        assert!(c.mail.is_none());
        assert!(c.trusted_proxies.contains("172.18.0.5"));
        assert!(!c.trusted_proxies.contains("100.64.0.1"));
        assert_eq!(c.onboarding.credential_request_ttl, Duration::from_secs(7 * 86400));
        assert_eq!(c.onboarding.enrollment_ttl, Duration::from_secs(15 * 60));
        assert_eq!(c.onboarding.mcp_enrollment_window, Duration::from_secs(86400));
        assert_eq!(c.onboarding.mcp_max_grants_per_day, 10);
    }

    #[test]
    fn lab_changes_its_defaults_and_variables_still_win() {
        let c = Config::load(&Source::from_map([
            ("SPRING_PROFILES_ACTIVE", "lab"),
            ("TZ", "Europe/Paris"),
            ("JANUS_CACHE_MAX_ENTRIES", "7"),
        ]))
        .unwrap();
        assert!(c.has_profile("lab"));
        assert_eq!(c.database.pool_size, 5);
        assert!(c.gateway.private_destinations_enabled);
        assert_eq!(c.gateway.cache.max_total_bytes, 134_217_728);
        assert_eq!(c.gateway.cache.max_entries, 7);
        assert_eq!(c.audit.sweep_cron.zone().name(), "Europe/Paris");
        assert!(c.server.graceful_shutdown);
    }

    #[test]
    fn janus_profiles_wins_over_spring() {
        let c = Config::load(&Source::from_map([("JANUS_PROFILES", "lab"), ("SPRING_PROFILES_ACTIVE", "x")])).unwrap();
        assert_eq!(c.profiles, vec!["lab"]);
    }

    #[test]
    fn prod_reads_secret_files_and_refuses_weak_passwords() {
        let dir = std::env::temp_dir().join(format!("janus-secrets-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("postgres_password"), "pg-secret\n").unwrap();
        std::fs::write(dir.join("openbao_token"), "s.token").unwrap();
        std::fs::write(dir.join("admin_password"), "weak").unwrap();
        let src = || {
            Source::from_map([("SPRING_PROFILES_ACTIVE", "prod"), ("JANUS_DATABASE_PASSWORD", "ignored")])
                .with_secrets_dir(&dir)
        };
        let err = Config::load(&src()).unwrap_err().to_string();
        assert!(err.contains("not usable in production"), "{err}");

        std::fs::write(dir.join("admin_password"), "Sturdy-Passw0rd").unwrap();
        let c = Config::load(&src()).unwrap();
        assert_eq!(c.database.password, "pg-secret");
        assert_eq!(c.openbao.token, "s.token");
        assert!(c.session.cookie_secure);

        std::fs::remove_file(dir.join("openbao_token")).unwrap();
        assert!(Config::load(&src()).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn wildcard_cors_is_refused() {
        assert!(Config::load(&Source::from_map([("JANUS_CORS_ORIGINS", "https://a, *")])).is_err());
    }

    #[test]
    fn jdbc_urls_are_converted() {
        assert_eq!(
            jdbc_to_postgres("jdbc:postgresql://postgres:5432/janus").unwrap(),
            "postgres://postgres:5432/janus"
        );
        assert_eq!(jdbc_to_postgres("postgres://h/db").unwrap(), "postgres://h/db");
        assert!(jdbc_to_postgres("mysql://h/db").is_err());
    }

    #[test]
    fn trusted_proxies_accept_regex_too() {
        let t = TrustedProxies::parse(r"10\.\d+\.\d+\.\d+").unwrap();
        assert!(t.contains("10.1.2.3"));
        assert!(!t.contains("11.1.2.3"));
    }
}

//! Application configuration, read from environment variables / the .env file.

use std::env;

#[derive(Clone, Debug)]
pub struct Config {
    pub database_url: String,
    pub bind_addr: String,
    pub allow_registration: bool,
    pub cookie_secure: bool,
    pub retention_days: i64,
    pub display_utc_offset: i32,
    /// Public address of the dashboard, used for links in emails.
    pub app_url: String,
    /// Outgoing email. `None` when SMTP_HOST is empty: emails are then skipped.
    pub smtp: Option<SmtpConfig>,
    /// URLs used to confirm this server is online before marking a website
    /// down. Empty list = check disabled.
    pub connectivity_urls: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SmtpSecurity {
    /// TLS from the first byte (usually port 465).
    Tls,
    /// Plain connection upgraded with STARTTLS (usually port 587).
    StartTls,
    /// No encryption. Only for local test servers such as Mailpit.
    None,
}

#[derive(Clone)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub security: SmtpSecurity,
    pub username: String,
    pub password: String,
    /// Sender, e.g. "HypeUp <alerts@example.com>".
    pub from: String,
}

// Hand-written so the password never ends up in a log line.
impl std::fmt::Debug for SmtpConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("security", &self.security)
            .field("username", &self.username)
            .field("password", &"***")
            .field("from", &self.from)
            .finish()
    }
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let bind_addr = env::var("BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".into());
        let app_url = env_string("APP_URL")
            .unwrap_or_else(|| format!("http://{bind_addr}"))
            .trim_end_matches('/')
            .to_string();

        Ok(Self {
            database_url: env::var("DATABASE_URL")
                .unwrap_or_else(|_| "sqlite://data/hypeup.db".into()),
            bind_addr,
            allow_registration: env_bool("ALLOW_REGISTRATION", true),
            cookie_secure: env_bool("COOKIE_SECURE", false),
            retention_days: env_parse("RETENTION_DAYS", 30),
            display_utc_offset: env_parse("DISPLAY_UTC_OFFSET", 7).clamp(-12, 14),
            app_url,
            smtp: smtp_from_env()?,
            connectivity_urls: match env::var("CONNECTIVITY_CHECK_URLS") {
                Ok(v) => v
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
                Err(_) => vec![
                    "https://www.google.com/generate_204".into(),
                    "https://www.cloudflare.com/cdn-cgi/trace".into(),
                ],
            },
        })
    }
}

fn smtp_from_env() -> anyhow::Result<Option<SmtpConfig>> {
    let Some(host) = env_string("SMTP_HOST") else {
        return Ok(None);
    };
    let security = match env_string("SMTP_SECURITY").as_deref().map(str::to_lowercase).as_deref() {
        None | Some("tls") | Some("ssl") => SmtpSecurity::Tls,
        Some("starttls") => SmtpSecurity::StartTls,
        Some("none") => SmtpSecurity::None,
        Some(other) => anyhow::bail!("SMTP_SECURITY must be tls, starttls or none (got {other:?})"),
    };
    let default_port = match security {
        SmtpSecurity::Tls => 465,
        SmtpSecurity::StartTls => 587,
        SmtpSecurity::None => 25,
    };
    let username = env_string("SMTP_USERNAME").unwrap_or_default();
    let from = env_string("MAIL_FROM")
        .or_else(|| (!username.is_empty()).then(|| format!("HypeUp <{username}>")))
        .ok_or_else(|| anyhow::anyhow!("MAIL_FROM is required when SMTP_HOST is set"))?;
    Ok(Some(SmtpConfig {
        host,
        port: env_parse("SMTP_PORT", default_port),
        security,
        username,
        password: env::var("SMTP_PASSWORD").unwrap_or_default(),
        from,
    }))
}

/// A non-empty, trimmed value, or `None`.
fn env_string(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn env_bool(key: &str, default: bool) -> bool {
    match env::var(key) {
        Ok(v) => matches!(v.trim().to_lowercase().as_str(), "1" | "true" | "yes" | "on"),
        Err(_) => default,
    }
}

fn env_parse<T: std::str::FromStr>(key: &str, default: T) -> T {
    env::var(key)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

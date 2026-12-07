//! Runtime configuration from environment variables. Production config fails fast rather than
//! falling back to insecure defaults.

use std::time::Duration;

use ipnet::IpNet;
use url::Url;

pub const ENV_DEVELOPMENT: &str = "development";
pub const ENV_PRODUCTION: &str = "production";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthMode {
    /// One-click demo and local profiles, no identity provider (development only).
    Local,
    Auth0,
}

#[derive(Debug, Clone)]
pub struct AuthConfig {
    pub mode: AuthMode,
    pub domain: String,
    pub client_id: String,
    pub client_secret: String,
    pub callback_path: String,
    pub logout_url: String,
    pub scopes: Vec<String>,
}

impl AuthConfig {
    pub fn issuer_url(&self) -> String {
        format!("https://{}/", self.domain)
    }
}

#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub secure: bool,
    pub same_site_strict: bool,
    pub idle: Duration,
    pub max_lifetime: Duration,
}

#[derive(Debug, Clone)]
pub struct LlmConfig {
    /// "none" or "openai-compatible".
    pub provider: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub fallback_models: Vec<String>,
    pub timeout: Duration,
    pub max_retries: u32,
}

impl LlmConfig {
    pub fn enabled(&self) -> bool {
        self.provider == "openai-compatible" && !self.base_url.is_empty() && !self.model.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub env: String,
    pub http_addr: String,
    pub database_url: String,
    pub session_secret: Vec<u8>,
    pub ephemeral_secret: bool,
    pub agent_max_tool_calls: usize,
    pub llm: LlmConfig,
    /// Canonical origin (scheme://host[:port]).
    pub base_url: String,
    /// Every origin that may serve the app, canonical first.
    pub allowed_origins: Vec<String>,
    pub trusted_proxies: Vec<IpNet>,
    pub auth: AuthConfig,
    pub session: SessionConfig,
    pub demo_accounts: Vec<String>,
    pub admin_accounts: Vec<String>,
    /// Encrypts provider API keys (SETTINGS_ENCRYPTION_KEY, else SESSION_SECRET).
    pub settings_key: Vec<u8>,
    pub log_level: String,
    pub login_rate_per_minute: u32,
    pub llm_rate_per_minute: u32,
}

impl Config {
    pub fn production(&self) -> bool {
        self.env == ENV_PRODUCTION
    }

    pub fn origin_allowed(&self, origin: &str) -> bool {
        self.allowed_origins
            .iter()
            .any(|o| o.eq_ignore_ascii_case(origin))
    }

    /// Reads the process environment.
    pub fn from_env() -> Result<Config, Vec<String>> {
        Self::load(|k| std::env::var(k).ok())
    }

    /// Reads configuration through `get` (tests pass a map).
    pub fn load(get: impl Fn(&str) -> Option<String>) -> Result<Config, Vec<String>> {
        let v = |k: &str| {
            get(k)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        let or = |k: &str, d: &str| v(k).unwrap_or_else(|| d.to_string());
        let mut errs: Vec<String> = Vec::new();
        let int = |k: &str, d: i64, lo: i64, hi: i64, errs: &mut Vec<String>| -> i64 {
            match v(k).map(|s| s.parse::<i64>()) {
                None => d,
                Some(Ok(n)) if (lo..=hi).contains(&n) => n,
                _ => {
                    errs.push(format!("{k} must be between {lo} and {hi}"));
                    d
                }
            }
        };

        let env = or("APP_ENV", ENV_DEVELOPMENT).to_lowercase();
        if env != ENV_DEVELOPMENT && env != ENV_PRODUCTION {
            errs.push("APP_ENV must be \"development\" or \"production\"".into());
        }
        let prod = env == ENV_PRODUCTION;

        let timeout = int("LLM_TIMEOUT_SECONDS", 30, 1, 300, &mut errs);
        let retries = int("LLM_MAX_RETRIES", 2, 0, 5, &mut errs);
        let max_tools = int("AGENT_MAX_TOOL_CALLS", 4, 1, 10, &mut errs);
        let model = or("LLM_MODEL", "");
        let mut fallback_models = Vec::new();
        for m in split_list(&or("LLM_FALLBACK_MODELS", "")) {
            if m != model && fallback_models.len() < 3 {
                fallback_models.push(m);
            }
        }
        let llm = LlmConfig {
            provider: or("LLM_PROVIDER", "none").to_lowercase(),
            base_url: or("LLM_BASE_URL", "").trim_end_matches('/').to_string(),
            api_key: or("LLM_API_KEY", ""),
            model,
            fallback_models,
            timeout: Duration::from_secs(timeout as u64),
            max_retries: retries as u32,
        };
        match llm.provider.as_str() {
            "none" => {}
            "openai-compatible" if llm.base_url.is_empty() || llm.model.is_empty() => errs
                .push("LLM_PROVIDER=openai-compatible requires LLM_BASE_URL and LLM_MODEL".into()),
            "openai-compatible" => {}
            other => errs.push(format!(
                "unsupported LLM_PROVIDER {other:?} (use \"openai-compatible\" or \"none\")"
            )),
        }

        let (session_secret, ephemeral_secret) = match v("SESSION_SECRET") {
            Some(s) => {
                let min = if prod { 32 } else { 16 };
                if s.len() < min {
                    errs.push(format!("SESSION_SECRET must be at least {min} characters"));
                }
                (s.into_bytes(), false)
            }
            None if prod => {
                errs.push("SESSION_SECRET is required in production".into());
                (vec![0; 32], false)
            }
            None => ((0..32).map(|_| rand::random::<u8>()).collect(), true),
        };

        // Origins.
        let raw_base = v("APP_BASE_URL").unwrap_or_else(|| {
            if prod {
                errs.push("APP_BASE_URL is required in production".into());
            }
            "http://localhost:8080".into()
        });
        let base_url = match parse_origin(&raw_base) {
            Ok(o) => {
                if prod && !o.starts_with("https://") {
                    errs.push("APP_BASE_URL must use https in production".into());
                }
                o
            }
            Err(e) => {
                errs.push(format!("APP_BASE_URL: {e}"));
                "http://localhost:8080".into()
            }
        };
        let mut allowed_origins = vec![base_url.clone()];
        for o in split_list(&or("APP_ALLOWED_ORIGINS", "")) {
            match parse_origin(&o) {
                Ok(u) if prod && !u.starts_with("https://") && !is_loopback_origin(&u) => {
                    errs.push(format!("APP_ALLOWED_ORIGINS {o:?}: only https or loopback origins are allowed in production"))
                }
                Ok(u) if !allowed_origins.iter().any(|a| a.eq_ignore_ascii_case(&u)) => allowed_origins.push(u),
                Ok(_) => {}
                Err(e) => errs.push(format!("APP_ALLOWED_ORIGINS {o:?}: {e}")),
            }
        }
        let mut trusted_proxies = Vec::new();
        for p in split_list(&or("TRUSTED_PROXIES", "")) {
            match p
                .parse::<IpNet>()
                .or_else(|_| p.parse::<std::net::IpAddr>().map(IpNet::from))
            {
                Ok(n) => trusted_proxies.push(n.trunc()),
                Err(_) => errs.push(format!("TRUSTED_PROXIES {p:?}: not an IP or CIDR")),
            }
        }

        // Auth.
        let domain = or("AUTH0_DOMAIN", "")
            .trim_start_matches("https://")
            .trim_end_matches('/')
            .to_string();
        let scopes: Vec<String> = or("AUTH0_SCOPES", "openid profile email")
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let mut auth = AuthConfig {
            mode: if domain.is_empty() {
                AuthMode::Local
            } else {
                AuthMode::Auth0
            },
            client_id: or("AUTH0_CLIENT_ID", ""),
            client_secret: or("AUTH0_CLIENT_SECRET", ""),
            domain,
            callback_path: "/callback".into(),
            logout_url: String::new(),
            scopes,
        };
        if auth.mode == AuthMode::Local {
            if prod {
                errs.push(
                    "AUTH0_DOMAIN is required in production (local sign-in is development-only)"
                        .into(),
                );
            }
        } else {
            if auth.client_id.is_empty() || auth.client_secret.is_empty() {
                errs.push(
                    "AUTH0_CLIENT_ID and AUTH0_CLIENT_SECRET are required when AUTH0_DOMAIN is set"
                        .into(),
                );
            }
            if !auth.scopes.iter().any(|s| s == "openid") {
                errs.push("AUTH0_SCOPES must include openid".into());
            }
            if let Some(cb) = v("AUTH0_CALLBACK_URL") {
                match Url::parse(&cb) {
                    Ok(u) if u.host().is_some() && u.path() != "/" && !u.path().is_empty() => {
                        if allowed_origins
                            .iter()
                            .any(|o| o.eq_ignore_ascii_case(&origin_of(&u)))
                        {
                            auth.callback_path = u.path().to_string();
                        } else {
                            errs.push(
                                "AUTH0_CALLBACK_URL must be on APP_BASE_URL or APP_ALLOWED_ORIGINS"
                                    .into(),
                            );
                        }
                    }
                    _ => errs.push("AUTH0_CALLBACK_URL must be an absolute URL with a path".into()),
                }
            }
            if let Some(lo) = v("AUTH0_LOGOUT_URL") {
                match Url::parse(&lo) {
                    Ok(u)
                        if u.host().is_some()
                            && allowed_origins
                                .iter()
                                .any(|o| o.eq_ignore_ascii_case(&origin_of(&u))) =>
                    {
                        auth.logout_url = u.to_string()
                    }
                    _ => errs.push(
                        "AUTH0_LOGOUT_URL must be an absolute URL on an allowed origin".into(),
                    ),
                }
            }
        }

        // Session cookies.
        let mut secure = prod;
        if let Some(s) = v("AUTH0_COOKIE_SECURE").or_else(|| v("COOKIE_SECURE")) {
            match s.to_lowercase().as_str() {
                "true" | "1" => secure = true,
                "false" | "0" => secure = false,
                _ => errs.push("AUTH0_COOKIE_SECURE must be true or false".into()),
            }
        }
        if prod && !secure {
            errs.push("cookies must be Secure in production (AUTH0_COOKIE_SECURE=true)".into());
        }
        if let Some(h) = v("AUTH0_COOKIE_HTTP_ONLY") {
            if h.to_lowercase() != "true" {
                errs.push("AUTH0_COOKIE_HTTP_ONLY cannot be disabled: session cookies are always HttpOnly".into());
            }
        }
        let same_site = or("AUTH0_COOKIE_SAME_SITE", "lax").to_lowercase();
        if same_site != "lax" && same_site != "strict" {
            errs.push("AUTH0_COOKIE_SAME_SITE must be lax or strict".into());
        }
        let idle = int("SESSION_IDLE_HOURS", 24, 1, 720, &mut errs);
        let max_life = int("SESSION_MAX_HOURS", 168, 1, 2160, &mut errs);
        if max_life < idle {
            errs.push("SESSION_MAX_HOURS must be between SESSION_IDLE_HOURS and 2160".into());
        }
        let session = SessionConfig {
            secure,
            same_site_strict: same_site == "strict",
            idle: Duration::from_secs(idle as u64 * 3600),
            max_lifetime: Duration::from_secs(max_life.max(idle) as u64 * 3600),
        };

        let settings_key = match v("SETTINGS_ENCRYPTION_KEY") {
            Some(k) => {
                if k.len() < 32 {
                    errs.push("SETTINGS_ENCRYPTION_KEY must be at least 32 characters".into());
                }
                k.into_bytes()
            }
            None => session_secret.clone(),
        };
        let login_rate = int("RATE_LIMIT_LOGIN_PER_MINUTE", 20, 1, 10000, &mut errs) as u32;
        let llm_rate = int("RATE_LIMIT_LLM_PER_MINUTE", 12, 1, 10000, &mut errs) as u32;
        let log_level = or("LOG_LEVEL", if prod { "info" } else { "debug" }).to_lowercase();
        if !["debug", "info", "warn", "error"].contains(&log_level.as_str()) {
            errs.push("LOG_LEVEL must be debug, info, warn or error".into());
        }
        let lower = |k: &str| {
            split_list(&or(k, ""))
                .into_iter()
                .map(|s| s.to_lowercase())
                .collect::<Vec<_>>()
        };
        let demo_accounts = if v("DEMO_ACCOUNTS").is_some() {
            lower("DEMO_ACCOUNTS")
        } else {
            lower("DEMO_ACCOUNT_EMAILS")
        };

        let cfg = Config {
            http_addr: or("HTTP_ADDR", ":8080"),
            database_url: or(
                "DATABASE_URL",
                "postgres://skillpilot:skillpilot@localhost:5433/skillpilot?sslmode=disable",
            ),
            env,
            session_secret,
            ephemeral_secret,
            agent_max_tool_calls: max_tools as usize,
            llm,
            base_url,
            allowed_origins,
            trusted_proxies,
            auth,
            session,
            demo_accounts,
            admin_accounts: lower("ADMIN_ACCOUNTS"),
            settings_key,
            log_level,
            login_rate_per_minute: login_rate,
            llm_rate_per_minute: llm_rate,
        };
        if errs.is_empty() { Ok(cfg) } else { Err(errs) }
    }

    /// Socket address to bind (":8080" means all interfaces).
    pub fn bind_addr(&self) -> String {
        if self.http_addr.starts_with(':') {
            format!("0.0.0.0{}", self.http_addr)
        } else {
            self.http_addr.clone()
        }
    }
}

fn split_list(v: &str) -> Vec<String> {
    v.split([',', ' ', '\t', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn origin_of(u: &Url) -> String {
    let mut o = format!(
        "{}://{}",
        u.scheme(),
        u.host_str().unwrap_or("").to_lowercase()
    );
    if let Some(p) = u.port() {
        o.push_str(&format!(":{p}"));
    }
    o
}

fn parse_origin(raw: &str) -> Result<String, &'static str> {
    let u = Url::parse(raw.trim().trim_end_matches('/'))
        .map_err(|_| "must be an absolute http(s) origin such as https://example.com")?;
    if !matches!(u.scheme(), "http" | "https") || u.host().is_none() {
        return Err("must be an absolute http(s) origin such as https://example.com");
    }
    if (u.path() != "/" && !u.path().is_empty())
        || u.query().is_some()
        || u.fragment().is_some()
        || !u.username().is_empty()
    {
        return Err("must be an origin without path, query or credentials");
    }
    Ok(origin_of(&u))
}

fn is_loopback_origin(o: &str) -> bool {
    Url::parse(o)
        .ok()
        .and_then(|u| {
            u.host_str().map(|h| {
                h == "localhost"
                    || h.parse::<std::net::IpAddr>()
                        .map(|a| a.is_loopback())
                        .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

/// Loads KEY=VALUE pairs from `.env` without overriding variables already set.
pub fn load_dotenv() {
    let _ = dotenvy::dotenv();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn load(pairs: &[(&str, &str)]) -> Result<Config, Vec<String>> {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Config::load(|k| m.get(k).cloned())
    }

    #[test]
    fn development_defaults() {
        let c = load(&[]).unwrap();
        assert_eq!(c.auth.mode, AuthMode::Local);
        assert!(c.ephemeral_secret && !c.session.secure);
        assert_eq!(c.base_url, "http://localhost:8080");
        assert_eq!(c.bind_addr(), "0.0.0.0:8080");
        assert!(!c.llm.enabled());
    }

    #[test]
    fn production_rejects_insecure_settings() {
        let errs = load(&[
            ("APP_ENV", "production"),
            ("APP_BASE_URL", "http://x.example"),
            ("AUTH0_COOKIE_SECURE", "false"),
        ])
        .unwrap_err();
        for want in [
            "SESSION_SECRET is required",
            "must use https",
            "AUTH0_DOMAIN is required",
            "Secure in production",
        ] {
            assert!(
                errs.iter().any(|e| e.contains(want)),
                "missing {want}: {errs:?}"
            );
        }
    }

    #[test]
    fn production_ok_and_origins_proxies_parsed() {
        let c = load(&[
            ("APP_ENV", "production"),
            ("APP_BASE_URL", "https://Skill.Example/"),
            ("APP_ALLOWED_ORIGINS", "http://localhost:8080"),
            ("TRUSTED_PROXIES", "172.18.0.1, 10.0.0.0/8"),
            ("SESSION_SECRET", &"s".repeat(40)),
            ("AUTH0_DOMAIN", "https://tenant.auth0.com/"),
            ("AUTH0_CLIENT_ID", "id"),
            ("AUTH0_CLIENT_SECRET", "secret"),
            ("AUTH0_CALLBACK_URL", "https://skill.example/auth/cb"),
            ("LLM_PROVIDER", "openai-compatible"),
            ("LLM_BASE_URL", "https://api.example/v1/"),
            ("LLM_MODEL", "m"),
            ("LLM_FALLBACK_MODELS", "m, a,b,c,d"),
            ("ADMIN_ACCOUNTS", "Admin@Example.com"),
        ])
        .unwrap();
        assert_eq!(
            c.allowed_origins,
            ["https://skill.example", "http://localhost:8080"]
        );
        assert_eq!(c.trusted_proxies.len(), 2);
        assert_eq!(c.auth.issuer_url(), "https://tenant.auth0.com/");
        assert_eq!(c.auth.callback_path, "/auth/cb");
        assert_eq!(c.llm.fallback_models, ["a", "b", "c"]);
        assert_eq!(c.llm.base_url, "https://api.example/v1");
        assert_eq!(c.admin_accounts, ["admin@example.com"]);
        assert!(c.session.secure);
    }

    #[test]
    fn rejects_bad_values() {
        let errs = load(&[
            ("LLM_PROVIDER", "magic"),
            ("AGENT_MAX_TOOL_CALLS", "99"),
            ("AUTH0_COOKIE_HTTP_ONLY", "false"),
            ("APP_BASE_URL", "http://x/path"),
        ])
        .unwrap_err();
        assert_eq!(errs.len(), 4, "{errs:?}");
    }
}

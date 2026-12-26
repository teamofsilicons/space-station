//! Everything the server takes from the environment, read once at boot into `Config`, with a
//! `.env` in the working directory underneath it in a debug build, and the address flags above it. One clear error
//! names the first variable that is missing or malformed; nothing else reads `env`.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;

use space_station_shared::endpoints::{ACCOUNTS_BACKEND, BACKEND, Endpoint, PAGES};
use url::Url;

#[derive(Clone)]
pub struct Config {
    /// `0.0.0.0:PORT`; tests bind `127.0.0.1:0`.
    pub bind: SocketAddr,
    /// `SILICON_SPACESTATION_URL` as `scheme://host[:port]`: the pages, the only other address whose
    /// scripts may use this server, and where a login lands.
    pub origin: String,
    /// `SILICON_SPACESTATION_BACKEND_URL`, likewise: this server as browsers and Silicon Accounts
    /// reach it. The session cookies belong to this host alone.
    pub backend_url: String,
    pub key: [u8; 32],
    pub clickhouse_url: Url,
    pub clickhouse_query_password: String,
    pub database_url: String,
    /// The most connections this process has to Postgres: every copy has as many.
    pub database_connections: u32,
    pub redis_url: String,
    /// The Silicon Accounts to use. It says itself where its sign-in page is.
    pub accounts_backend_url: String,
    /// The globally unique bare Application id, `spacestation`.
    pub accounts_app_id: String,
    pub accounts_app_secret: String,
    /// What Silicon Accounts signs webhook deliveries with: caller-chosen, 32 to 512 characters.
    pub accounts_webhook_secret: String,
    /// The secret before the last rotation, accepted while Silicon Accounts drains deliveries signed with it.
    pub accounts_webhook_secret_previous: Option<String>,
    pub allow_private_webhooks: bool,
}

impl Config {
    /// `args` are the program's arguments, without its name.
    pub fn from_env(args: impl Iterator<Item = String>) -> Result<Config, String> {
        let flags = flags(args)?;
        // What is deployed takes its settings from the environment and nowhere else.
        let file = if cfg!(debug_assertions) { ".env" } else { "" };
        let env = dotenv(Path::new(file), |name| std::env::var(name).ok());
        Self::from_vars(|name| flags.get(name).cloned().or_else(|| env(name)))
    }

    /// `var` answers like `std::env::var`; tests pass a map.
    pub fn from_vars(var: impl Fn(&str) -> Option<String>) -> Result<Config, String> {
        let optional = |name: &str| var(name).filter(|v| !v.is_empty());
        let need = |name: &str| optional(name).ok_or_else(|| format!("{name} is not set"));
        let port = var("PORT").map_or(Ok(8080), |p| p.parse::<u16>().map_err(|_| "PORT must be a port number"))?;
        let connections = var("DATABASE_CONNECTIONS").map_or(Some(5), |n| n.parse().ok().filter(|n| *n >= 2));
        let address = |endpoint: Endpoint| endpoint.resolve(None, &var, None);
        // The two addresses of Space Station itself are compared with what browsers send.
        let origin = |endpoint: Endpoint| {
            let url = Url::parse(&address(endpoint)?).map_err(|e| e.to_string())?;
            Ok::<_, String>(url.origin().ascii_serialization())
        };
        let key = need("SS_KEY")?;
        if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("SS_KEY must be 64 hex characters".into());
        }
        let mut bytes = [0; 32];
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&key[2 * i..2 * i + 2], 16).map_err(|e| e.to_string())?;
        }
        let clickhouse_url = Url::parse(&need("CLICKHOUSE_URL")?)
            .ok()
            .filter(|u| u.host().is_some() && u.path().len() > 1)
            .ok_or("CLICKHOUSE_URL must be http(s)://user:password@host:port/database")?;
        let accounts_app_id = need("SILICON_ACCOUNTS_APP_ID")?;
        if !canonical_app_id(&accounts_app_id) {
            return Err("SILICON_ACCOUNTS_APP_ID must be the bare Application handle (for example spacestation)".into());
        }
        // Validate webhook secrets once at boot,
        // so a misconfigured secret fails here at boot rather than on every webhook delivery.
        let webhook_secret = |name: &str, value: &str| match (32..=512).contains(&value.len())
            && value.bytes().all(|b| b.is_ascii_graphic())
        {
            true => Ok(value.to_owned()),
            false => Err(format!("{name} must be 32 to 512 non-whitespace ASCII characters")),
        };
        let accounts_webhook_secret =
            webhook_secret("SILICON_ACCOUNTS_WEBHOOK_SECRET", &need("SILICON_ACCOUNTS_WEBHOOK_SECRET")?)?;
        let accounts_webhook_secret_previous = optional("SILICON_ACCOUNTS_WEBHOOK_SECRET_PREVIOUS")
            .map(|v| webhook_secret("SILICON_ACCOUNTS_WEBHOOK_SECRET_PREVIOUS", &v))
            .transpose()?;
        Ok(Config {
            bind: SocketAddr::from(([0, 0, 0, 0], port)),
            origin: origin(PAGES)?,
            backend_url: origin(BACKEND)?,
            key: bytes,
            clickhouse_url,
            clickhouse_query_password: need("CLICKHOUSE_QUERY_PASSWORD")?,
            database_url: need("DATABASE_URL")?,
            database_connections: connections.ok_or("DATABASE_CONNECTIONS must be a number, at least 2")?,
            redis_url: need("REDIS_URL")?,
            accounts_backend_url: address(ACCOUNTS_BACKEND)?,
            accounts_app_id,
            accounts_app_secret: need("SILICON_ACCOUNTS_APP_SECRET")?,
            accounts_webhook_secret,
            accounts_webhook_secret_previous,
            allow_private_webhooks: var("SS_ALLOW_PRIVATE_WEBHOOKS")
                .is_some_and(|v| !matches!(v.as_str(), "" | "0" | "false")),
        })
    }
}

/// `--accounts-backend-url <url>` is `SILICON_ACCOUNTS_BACKEND_URL` for this run, and so for each address.
fn flags(mut args: impl Iterator<Item = String>) -> Result<HashMap<String, String>, String> {
    let mut flags = HashMap::new();
    while let Some(arg) = args.next() {
        let (flag, value) = match arg.split_once('=') {
            Some((flag, value)) => (flag.to_owned(), Some(value.to_owned())),
            None => (arg, args.next()),
        };
        let known = [BACKEND, PAGES, ACCOUNTS_BACKEND].into_iter().find(|e| flag.strip_prefix("--") == Some(e.name));
        let endpoint = known.ok_or_else(|| format!("unknown argument {flag}"))?;
        flags.insert(endpoint.var(), value.ok_or_else(|| format!("{flag} needs an address"))?);
    }
    Ok(flags)
}

/// Silicon Apps application handle.
fn canonical_app_id(id: &str) -> bool {
    let word = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-';
    (1..=80).contains(&id.len()) && id.as_bytes()[0].is_ascii_lowercase() && id.bytes().all(word)
}

/// `env` with the `KEY=value` lines of `path` underneath it: a real environment variable always
/// wins, so the file is only a convenience for running the server by hand. A missing file is an
/// empty one; `#` comments and blank lines are skipped and one pair of surrounding quotes is
/// dropped, the way `node:util`'s `parseEnv` reads the dev server's `.env`. No escapes, no
/// expansion, no search of parent directories.
pub fn dotenv<E: Fn(&str) -> Option<String>>(path: &Path, env: E) -> impl Fn(&str) -> Option<String> + use<E> {
    let unquote =
        |v: &str| ['"', '\''].iter().find_map(|q| v.strip_prefix(*q)?.strip_suffix(*q)).unwrap_or(v).to_owned();
    let file: HashMap<String, String> = std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.trim().to_owned(), unquote(value.trim())))
        .collect();
    move |name| env(name).or_else(|| file.get(name).cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(args: &[&str], env: &[(&str, &str)]) -> Result<Config, String> {
        let secret = "s".repeat(32);
        let key = "ab".repeat(32);
        let base = [
            ("SS_KEY", key.as_str()),
            ("CLICKHOUSE_URL", "http://u:p@localhost:8123/db"),
            ("CLICKHOUSE_QUERY_PASSWORD", "q"),
            ("DATABASE_URL", "postgres://localhost/db"),
            ("REDIS_URL", "redis://localhost"),
            ("SILICON_ACCOUNTS_APP_ID", "spacestation"),
            ("SILICON_ACCOUNTS_APP_SECRET", "secret"),
            ("SILICON_ACCOUNTS_WEBHOOK_SECRET", secret.as_str()),
        ];
        let flags = flags(args.iter().map(|a| a.to_string()))?;
        let find = |name: &str| env.iter().chain(&base).find(|(k, _)| *k == name).map(|(_, v)| v.to_string());
        Config::from_vars(|name| flags.get(name).cloned().or_else(|| find(name)))
    }

    #[test]
    fn addresses_come_from_a_flag_then_the_environment_then_the_defaults() {
        let hosted = config(&[], &[]).ok().unwrap();
        assert_eq!(hosted.origin, "https://spacestation.teamofsilicons.com");
        assert_eq!(hosted.backend_url, "https://backend.spacestation.teamofsilicons.com");
        assert_eq!(hosted.accounts_backend_url, "https://backend.accounts.teamofsilicons.com");

        let env = [
            ("SILICON_SPACESTATION_URL", "https://station.example/"),
            ("SILICON_ACCOUNTS_BACKEND_URL", "https://accounts.example"),
        ];
        let own = config(&["--accounts-backend-url", "http://localhost:9000/"], &env).ok().unwrap();
        assert_eq!(own.origin, "https://station.example");
        assert_eq!(own.accounts_backend_url, "http://localhost:9000");
        let own = config(&["--spacestation-backend-url=https://api.example:8443/x"], &env).ok().unwrap();
        assert_eq!(own.backend_url, "https://api.example:8443");
        assert_eq!(own.accounts_backend_url, "https://accounts.example");
    }

    #[test]
    fn a_wrong_or_forgotten_address_stops_the_start() {
        let why = |args: &[&str], env: &[(&str, &str)]| config(args, env).err().unwrap();
        for (old, new) in [
            ("SS_ORIGIN", "SILICON_SPACESTATION_URL"),
            ("SPACE_STATION_URL", "SILICON_SPACESTATION_BACKEND_URL"),
            ("SILICON_ACCOUNTS_URL", "SILICON_ACCOUNTS_BACKEND_URL"),
        ] {
            assert!(why(&[], &[(old, "https://own.example")]).contains(new));
        }
        assert!(why(&[], &[("SILICON_ACCOUNTS_BACKEND_URL", "http://accounts.example")]).contains("not an address"));
        assert!(why(&["--accounts-backend-url"], &[]).contains("needs an address"));
        assert!(why(&["--port", "1"], &[]).contains("unknown argument"));
    }
}

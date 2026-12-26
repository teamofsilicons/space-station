//! The `spacestation` command: one clap tree over the `space-station` crate, plus the state the
//! package refuses to hold. Every arm reads arguments, calls one method on the package, and hands
//! the answer to `out`, so a capability the crate does not have cannot be typed here.
//!
//! What lives in this crate: the tree, the flags, the files an argument names, the links that
//! let a terminal hand off to the web app, and — in `store` — `~/.space-station/auth.json`: the
//! one signed-in account session. Nothing here ever prompts or takes a
//! credential: a person signs in through the browser, or a carbon or a silicon hands over the
//! short-lived token the `silicon-accounts` CLI minted, and the backend keeps the session it exchanges it for.

mod out;
mod store;

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs, process, thread};

use clap::{Parser, Subcommand};
use serde_json::Value;
use space_station::shared::endpoints::{self, DOCS, Endpoint};
use space_station::{Auth, Def, Error, Key, Monitor, Space, SpaceClient, WindowOutput, daemon, settings};

use out::Col;
use store::Stored;

const TABLES: &[Col] = &[
    ("ID", "id"),
    ("RECORDS", "records"),
    ("WATERMARK", "watermark"),
    ("CREATED_BY", "created_by"),
    ("RETIRED_AT", "retired_at"),
];
const WINDOWS: &[Col] = &[("ID", "id"), ("NAME", "name"), ("VERSION", "version.name"), ("CREATED_BY", "created_by")];
const NOTIFICATIONS: &[Col] = &[
    ("ID", "id"),
    ("NAME", "def.name"),
    ("ENABLED", "enabled"),
    ("RECIPIENTS", "recipients"),
    ("CREATED_BY", "created_by"),
];
const CONFIG: &[Col] = &[("NAME", "name"), ("SAVED", "saved"), ("USED", "used")];
const WEBHOOKS: &[Col] = &[("ID", "id"), ("URL", "url"), ("CREATED_BY", "created_by"), ("CREATED_AT", "created_at")];
const KEYS: &[Col] =
    &[("ID", "id"), ("SCOPES", "scopes"), ("CREATED_BY", "created_by"), ("LAST_USED_AT", "last_used_at")];
const SETTINGS: [Endpoint; 2] = [endpoints::BACKEND, endpoints::ACCOUNTS_PAGES];
const APP_ID: &str = "spacestation";
const REPOSITORY: &str = "https://github.com/teamofsilicons/space-station";
const CRATE: &str = "https://crates.io/crates/space-station";

const START: &str = "\
Start here:
  spacestation login                                sign in through the browser
  spacestation tables create orders > orders.key    a table, and the key that writes to it
  spacestation record --table-key \"$(cat orders.key)\" '{\"amount\": 12.5}'
  spacestation query \"SELECT count() FROM orders\"

Exit codes: 0 done, 1 refused or failed, 2 wrong usage, 3 sign in first, 4 not reachable, try again.";

/// The globals that also come from the environment are read by hand, not through clap's `env`:
/// clap counts a value it took from a variable as given and then draws it into every usage line
/// as if it were required (`windows run --profile <PROFILE> <ID>`), where `[OPTIONS]` is the truth.
#[derive(Parser)]
#[command(name = "spacestation", version, about = "Space Station from the terminal", after_help = format!("{START}\nDocs: {DOCS}"))]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
    /// Act as another saved account (else $SPACE_STATION_PROFILE)
    #[arg(long, global = true)]
    profile: Option<String>,
    /// Print the JSON of a list instead of columns
    #[arg(long, global = true)]
    json: bool,
    /// Act as this apikey- key (else $SPACE_STATION_API_KEY) rather than the stored credential
    #[arg(long, global = true)]
    api_key: Option<String>,
    /// Act as this spacewindow- access token (else $SPACE_STATION_ACCESS_TOKEN) rather than the stored credential
    #[arg(long, global = true)]
    access_token: Option<String>,
    /// Use the Space Station at this address (else $SILICON_SPACESTATION_BACKEND_URL, else the saved setting)
    #[arg(long, global = true, value_name = "URL")]
    spacestation_backend_url: Option<String>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Sign in through the browser, or with a short-lived token
    Login {
        /// The short-lived token minted by `silicon-accounts login --app spacestation -q`; `-` reads it from stdin
        token: Option<String>,
        /// Read a short-lived token from stdin
        #[arg(long, conflicts_with = "token")]
        slt_stdin: bool,
        /// Print the link instead of opening it
        #[arg(long)]
        no_browser: bool,
        /// Say whether somebody is signed in, and who; the same as `login status`
        #[arg(long)]
        status: bool,
    },
    /// Sign in with a short-lived token from `silicon-accounts login --app spacestation -q`
    Auth {
        /// The short-lived token; `-` reads it from stdin; else $SPACE_STATION_TOKEN
        #[arg(value_name = "SLT")]
        token: Option<String>,
    },
    /// Forget the stored credential, and end a terminal session at the server
    Logout,
    /// The signed-in account: immutable UUID, public id, and carbon/silicon kind
    Whoami,
    /// Tables: ls, get, create, rotate, rm, retire, restore, overview
    #[command(subcommand)]
    Tables(Tables),
    /// Space windows: ls, get, code, create, edit, rm, versions, publish, run, json, tool, open
    #[command(subcommand)]
    Windows(Windows),
    /// Notifications: ls, get, create, edit, rm, events, subscribe, unsubscribe, test
    #[command(subcommand)]
    Notifications(Notifications),
    /// The account's webhooks: ls, create, rm
    #[command(subcommand)]
    Webhooks(Webhooks),
    /// This silicon's own delivery webhook: set, rm
    #[command(subcommand)]
    Webhook(Webhook),
    /// API keys: ls, create, rm
    #[command(subcommand)]
    Keys(Keys),
    /// The access token processors use: show, rotate
    #[command(subcommand)]
    Token(Token),
    /// Run a read-only SQL query over the account's tables
    Query {
        /// One SELECT, like 'SELECT count() FROM orders'; `-` reads it from stdin
        sql: String,
    },
    /// Send one JSON record with a table key; DATA defaults to stdin
    Record {
        /// The JSON object, or `-` to read it from stdin
        #[arg(default_value = "-")]
        data: String,
        /// The table key; else $SPACE_STATION_TABLE_KEY
        #[arg(long)]
        table_key: Option<String>,
    },
    /// Watch this machine: record its cpu, memory, disks, network and top processes until stopped
    Monitor {
        /// The key of the table to record into; else $SPACE_STATION_TABLE_KEY
        #[arg(long, visible_alias = "key")]
        table_key: Option<String>,
        /// How often, like 10s, 1m or 1h
        #[arg(long, default_value = "10s", value_parser = every)]
        every: Duration,
    },
    /// What went wrong server-side for this account
    Errors,
    /// The addresses saved on this machine, for the CLI, the daemon and every program that records: ls, set, unset
    #[command(subcommand)]
    Config(Config),
    /// Identify this Silicon App and its Accounts sign-in, source, docs and Rust package
    Accounts,
    /// Open a pre-filled GitHub issue with a reproducible bug report; --pr-ref may link a fix
    #[command(alias = "report-bug", alias = "bug-report")]
    Bug {
        /// A concise description of the failure
        summary: String,
        /// Reproduction details, expected behavior and actual behavior; `-` reads stdin
        #[arg(long, default_value = "")]
        details: String,
        /// Optional pull request URL or owner/repo#number containing a fix
        #[arg(long, alias = "pr")]
        pr_ref: Option<String>,
    },
    /// The ingest daemon: run (the default), status, retry
    Daemon {
        #[command(subcommand)]
        cmd: Option<Daemon>,
    },
}

#[derive(Subcommand)]
enum Tables {
    /// Every table you may see, with its records and its watermark
    Ls {
        /// Show retired tables instead of active tables
        #[arg(long, conflicts_with = "all")]
        retired: bool,
        /// Show active and retired tables
        #[arg(long)]
        all: bool,
    },
    /// One table
    Get { id: String },
    /// Create a table and print its key once
    Create { id: String },
    /// Replace the table key and print the new one once
    Rotate { id: String },
    /// Delete the table; its records go too
    Rm { id: String },
    /// Stop accepting records and move the table to the retired list
    Retire { id: String },
    /// Reopen a retired table for ingest
    Restore { id: String },
    /// Counts, the busiest tables and the ingest lag
    Overview {
        /// 1m 5m 15m 1h 5h 1d 7d 30d
        #[arg(long, default_value = "5h")]
        window: String,
    },
}

#[derive(Subcommand)]
enum Windows {
    /// Every window you may open, with the name of the version it runs
    Ls,
    /// One window and the version it runs, without the code (see `code`)
    Get { id: String },
    /// The processor and renderer of the version a window runs
    Code { id: String },
    /// Create a window; the name is what the UI shows, under 20 characters
    Create { name: String },
    /// Rename a window
    Edit {
        id: String,
        #[arg(long)]
        name: String,
    },
    /// Delete the window with its versions and its state
    Rm { id: String },
    /// Every published version, with its code
    Versions { id: String },
    /// Upload a named version, refusing code that carries a secret
    Publish {
        id: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        processor: PathBuf,
        #[arg(long)]
        renderer: PathBuf,
    },
    /// Run the published processor locally in Node until the window goes idle
    Run { id: String },
    /// The cached SiliconJSON and its metadata
    Json { id: String },
    /// Run one processor tool against the cached SiliconJSON; ARGS is a JSON object
    Tool { id: String, name: String, args: String },
    /// Print the page that renders this window, and open it
    Open { id: String },
}

#[derive(Subcommand)]
enum Notifications {
    /// Every notification you may see
    Ls,
    /// One notification, its definition and its subscribers
    Get { id: String },
    /// Create one from a JSON file: the definition itself, or {def, recipients?}; you are the recipient unless it says
    Create { file: PathBuf },
    /// Replace the definition from such a file; absent recipients keeps the current ones
    Edit { id: String, file: PathBuf },
    /// Delete the notification with its versions and its events
    Rm { id: String },
    /// What it has fired, newest first
    Events { id: String },
    /// Add yourself to its recipients
    Subscribe { id: String },
    /// Take yourself off its recipients
    Unsubscribe { id: String },
    /// Run its SQL now, over everything since its cursors, without advancing them
    Test { id: String },
}

#[derive(Subcommand)]
enum Webhooks {
    /// Every webhook of the account
    Ls,
    /// Add a webhook and print its signing secret once
    Create { url: String },
    /// Delete a webhook; notifications delivering to it stop
    Rm { id: String },
}

#[derive(Subcommand)]
enum Webhook {
    /// Set this silicon's delivery webhook and print its signing secret once
    Set { url: String },
    /// Remove this silicon's delivery webhook; its notifications stop arriving
    Rm,
}

#[derive(Subcommand)]
enum Keys {
    /// Every api key of the account and when it was last used
    Ls,
    /// Create an api key and print it once
    Create {
        /// What it may touch: tables, notifications, or both with a comma between
        #[arg(long, value_delimiter = ',', required = true)]
        scopes: Vec<String>,
    },
    /// Delete an api key; it stops resolving at once
    Rm { id: String },
}

#[derive(Subcommand)]
enum Token {
    /// Print the access token and when it was last used
    Show,
    /// Replace it; the old one stops resolving at once
    Rotate,
}

#[derive(Subcommand)]
enum Config {
    /// Every setting, and the address in use
    Ls,
    /// Save an address, such as `spacestation-backend-url https://station.example.com`
    Set {
        #[arg(value_parser = SETTINGS.map(|setting| setting.name))]
        name: String,
        url: String,
    },
    /// Go back to the default
    Unset {
        #[arg(value_parser = SETTINGS.map(|setting| setting.name))]
        name: String,
    },
}

#[derive(Subcommand)]
enum Daemon {
    /// Run the ingest daemon in the foreground
    Run,
    /// Whether one is listening on this machine, where, how many records wait and how many were refused
    Status,
    /// Queue the records the server refused again
    Retry {
        /// Only those of this key's table, and under this key: for a table whose key was rotated
        #[arg(long)]
        table_key: Option<String>,
    },
}

/// Which credential a run acts with, for what a 401 means afterwards.
enum Acting {
    /// The stored session; only confirmed expiration or revocation removes it.
    Stored,
    ApiKey,
    AccessToken,
    /// Signing in, out, or the daemon: no credential acted.
    Nobody,
}

fn main() {
    let mut args: Vec<_> = env::args_os().collect();
    if let Some(i) = args.iter().position(|arg| arg == "login")
        && args.get(i + 1).is_some_and(|arg| arg == "status")
    {
        args[i + 1] = "--status".into();
    }
    let mut cli = Cli::parse_from(args);
    cli.profile = setting(cli.profile, "SPACE_STATION_PROFILE");
    cli.api_key = setting(cli.api_key, "SPACE_STATION_API_KEY");
    cli.access_token = setting(cli.access_token, "SPACE_STATION_ACCESS_TOKEN");
    let acting = match (&cli.cmd, &cli.api_key, &cli.access_token) {
        (
            Cmd::Login { .. }
            | Cmd::Auth { .. }
            | Cmd::Logout
            | Cmd::Config(_)
            | Cmd::Daemon { .. }
            | Cmd::Record { .. }
            | Cmd::Monitor { .. },
            ..,
        ) => Acting::Nobody,
        (_, Some(_), _) => Acting::ApiKey,
        (_, None, Some(_)) => Acting::AccessToken,
        (_, None, None) => Acting::Stored,
    };
    let home = space_station::default_home();
    let url = settings::address(&endpoints::BACKEND, cli.spacestation_backend_url.take());
    let auth_home = url.and_then(|url| Ok((profile_home(&home, cli.profile.as_deref(), &url)?, url)));
    let prior_auth = auth_home.as_ref().ok().and_then(|(home, _)| store::load(home).ok());
    let result = match &auth_home {
        Ok((auth_home, url)) => run(cli, &home, auth_home, url),
        Err(e) => Err(Error::Local(e.to_string())),
    };
    if let Err(e) = result {
        let refused = match (acting, &e) {
            (Acting::Stored, error)
                if session_ended(error)
                    && prior_auth.as_ref().is_some_and(|seen| {
                        auth_home.as_ref().is_ok_and(|(home, _)| store::forget(home, Some(seen)).is_ok())
                    }) =>
            {
                out::EXPIRED
            }
            (Acting::Stored, _) => out::SESSION_UNVERIFIED,
            (Acting::ApiKey, _) => out::KEY_REFUSED,
            (Acting::AccessToken, _) => out::TOKEN_REFUSED,
            _ => out::SIGN_IN,
        };
        eprintln!("{}", out::fail(&e, refused));
        process::exit(out::exit_code(&e));
    }
}

/// `10s`, `1m`, `1h`, or plain seconds.
fn every(text: &str) -> Result<Duration, String> {
    let (number, unit) = text.split_at(text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len()));
    let seconds = match unit {
        "" | "s" => Some(1),
        "m" => Some(60),
        "h" => Some(3600),
        _ => None,
    };
    let every = seconds.and_then(|unit: u64| number.parse::<u64>().ok()?.checked_mul(unit)).filter(|s| *s > 0);
    every.map(Duration::from_secs).ok_or_else(|| "expected something like 10s, 1m or 1h".into())
}

/// A flag, else its variable; a blank from either is absent — `set -a; . ./.env` exports
/// `SPACE_STATION_ACCESS_TOKEN=` bare, and that must not become an empty bearer.
fn setting(flag: Option<String>, var: &str) -> Option<String> {
    flag.or_else(|| env::var(var).ok()).filter(|v| !v.trim().is_empty())
}

fn session_ended(error: &Error) -> bool {
    matches!(error, Error::Api { status: 401, code, .. }
        if matches!(code.as_str(), "session_expired" | "unauthenticated" | "unauthorized"))
}

fn login_status(home: &Path, url: &str, _as_json: bool) -> Result<(), Error> {
    let stored = match store::load(home) {
        Ok(stored) => stored,
        Err(_) => {
            out::json(&serde_json::json!({"authenticated": false}))?;
            return Ok(());
        }
    };
    if stored.auth.is_expired() {
        store::forget(home, Some(&stored))?;
        out::json(&serde_json::json!({"authenticated": false, "reason": "session_expired"}))?;
        return Ok(());
    }
    match Space::new(url, stored.auth.clone())?.me() {
        Ok(identity) => {
            store::update(home, |current| {
                let mut current = current.ok_or_else(store::not_signed_in)?;
                if current.auth == stored.auth {
                    current.identity = Some(identity.clone());
                }
                Ok(current)
            })?;
            out::json(&serde_json::json!({
                "authenticated": true, "verified": true,
                "id": identity.id, "uuid": identity.uuid, "kind": identity.kind,
                "expires_at": stored.auth.expires_at(), "identity": identity,
            }))?;
        }
        Err(e) if session_ended(&e) => {
            store::forget(home, Some(&stored))?;
            out::json(&serde_json::json!({"authenticated": false, "reason": out::code(&e)}))?;
        }
        Err(e) => out::json(&serde_json::json!({
            "authenticated": true, "verified": false,
            "id": stored.identity.as_ref().map(|i| &i.id),
            "uuid": stored.identity.as_ref().map(|i| &i.uuid),
            "kind": stored.identity.as_ref().map(|i| i.kind),
            "expires_at": stored.auth.expires_at(), "identity": stored.identity,
            "reason": out::code(&e), "message": e.to_string(),
        }))?,
    }
    Ok(())
}

/// Encode query values without another dependency; GitHub accepts UTF-8 percent encoding.
fn percent_encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect()
}

fn profile_home(home: &Path, profile: Option<&str>, url: &str) -> Result<PathBuf, Error> {
    let profile = profile.unwrap_or("default");
    if profile.is_empty()
        || profile.len() > 64
        || !profile.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        return Err(Error::Local("profile must be 1-64 lowercase letters, digits, hyphens or underscores".into()));
    }
    // Legacy credentials are never adopted. Each server and named account profile is isolated.
    Ok(home.join("accounts").join(space_station::shared::secrets::sha256_hex(url)).join(profile))
}

fn run(cli: Cli, home: &Path, auth_home: &Path, url: &str) -> Result<(), Error> {
    let Cli { cmd, json: as_json, api_key, access_token, .. } = cli;
    let space = || -> Result<Space, Error> {
        let auth = match (&api_key, &access_token) {
            (Some(key), _) => Auth::api_key(key),
            (None, Some(token)) => Auth::access_token(token),
            (None, None) => {
                let stored = store::load(auth_home)?;
                if stored.auth.is_expired() {
                    store::forget(auth_home, Some(&stored))?;
                    return Err(Error::Api {
                        status: 401,
                        code: "session_expired".into(),
                        message: "the stored session has expired".into(),
                    });
                }
                stored.auth
            }
        };
        Space::new(url, auth)
    };
    match cmd {
        Cmd::Login { token, slt_stdin, no_browser, status } => {
            if status {
                return login_status(auth_home, url, as_json);
            }
            if let Some(token) = if slt_stdin { Some("-".into()) } else { token } {
                let slt = if token == "-" { stdin()? } else { token };
                return signed_in(auth_home, url, space_station::exchange(url, &slt)?);
            }
            let auth = space_station::login(url, |link| {
                let opened = !no_browser && out::open(link);
                eprintln!(
                    "{}\n{link}",
                    if opened { "waiting for the browser; if none opened:" } else { "open this to sign in:" }
                )
            })?;
            signed_in(auth_home, url, auth)?
        }
        Cmd::Auth { token } => {
            let slt = match setting(token, "SPACE_STATION_TOKEN").as_deref() {
                Some("-") => stdin()?,
                Some(token) => token.to_string(),
                None => {
                    return Err(Error::Local("no token: pass one, `-` for stdin, or set $SPACE_STATION_TOKEN".into()));
                }
            };
            signed_in(auth_home, url, space_station::exchange(url, &slt)?)?
        }
        Cmd::Logout => {
            let Ok(stored) = store::load(auth_home) else {
                eprintln!("nobody is signed in");
                return Ok(());
            };
            let ended = Space::new(url, stored.auth.clone())?.logout();
            store::forget(auth_home, Some(&stored))?;
            match ended {
                Ok(()) => eprintln!("the stored credential is gone"),
                Err(e) => {
                    eprintln!("the stored credential is gone; the server session was not ended ({})", out::code(&e))
                }
            }
        }
        Cmd::Whoami => {
            match (&api_key, &access_token) {
                (Some(key), _) => {
                    eprintln!("using: {} from --api-key / $SPACE_STATION_API_KEY", Auth::api_key(key).describe())
                }
                (None, Some(token)) => {
                    let what = Auth::access_token(token).describe();
                    eprintln!("using: {what} from --access-token / $SPACE_STATION_ACCESS_TOKEN")
                }
                (None, None) => {
                    if let Ok(stored) = store::load(auth_home) {
                        eprintln!("stored: {}", stored.auth.describe());
                    }
                }
            }
            out::json(&space()?.me()?)?
        }
        Cmd::Tables(Tables::Ls { retired, all }) => {
            let tables = if all {
                space()?.all_tables()?
            } else if retired {
                space()?.retired_tables()?
            } else {
                space()?.tables()?
            };
            out::rows(&tables, TABLES, as_json, "spacestation tables create <ID>")?
        }
        Cmd::Tables(Tables::Get { id }) => out::json(&space()?.table(&id)?)?,
        Cmd::Tables(Tables::Create { id }) => once("table key", &space()?.create_table(&id)?),
        Cmd::Tables(Tables::Rotate { id }) => {
            let key = space()?.rotate_table_key(&id)?;
            out::secret("the new table key, shown once; the old one is already dead", &key.value)
        }
        Cmd::Tables(Tables::Rm { id }) => {
            space()?.delete_table(&id)?;
            eprintln!("table {id} deleted; its records follow, on ClickHouse's own clock")
        }
        Cmd::Tables(Tables::Retire { id }) => {
            space()?.retire_table(&id)?;
            eprintln!("table {id} retired; existing records remain queryable")
        }
        Cmd::Tables(Tables::Restore { id }) => {
            space()?.unretire_table(&id)?;
            eprintln!("table {id} restored; its key accepts new records again")
        }
        Cmd::Tables(Tables::Overview { window }) => out::json(&space()?.overview(&window)?)?,

        Cmd::Windows(Windows::Ls) => {
            out::rows(&out::summary(&space()?.windows()?)?, WINDOWS, as_json, "spacestation windows create <NAME>")?
        }
        Cmd::Windows(Windows::Get { id }) => {
            let space = space()?;
            out::json(&out::summary(&space.window(&id)?)?)?;
            page(&space, &id)
        }
        Cmd::Windows(Windows::Code { id }) => match space()?.window(&id)?.version {
            Some(version) => out::json(&version)?,
            None => return Err(Error::Local(format!("window {id} has no published version yet"))),
        },
        Cmd::Windows(Windows::Create { name }) => {
            let space = space()?;
            let window = space.create_window(&name)?;
            out::json(&out::summary(&window)?)?;
            page(&space, &window.id)
        }
        Cmd::Windows(Windows::Edit { id, name }) => {
            let space = space()?;
            out::json(&out::summary(&space.update_window(&id, &name)?)?)?;
            page(&space, &id)
        }
        Cmd::Windows(Windows::Rm { id }) => {
            space()?.delete_window(&id)?;
            eprintln!("window {id} deleted, with its versions and its state")
        }
        Cmd::Windows(Windows::Versions { id }) => out::json(&space()?.versions(&id)?)?,
        Cmd::Windows(Windows::Publish { id, name, processor, renderer }) => {
            let space = space()?;
            let (processor, renderer) = (read(&processor)?, read(&renderer)?);
            out::json(&space.publish(&id, &name, &processor, &renderer)?)?;
            page(&space, &id)
        }
        Cmd::Windows(Windows::Run { id }) => {
            let space = space()?;
            // `not_found` before a link and before Node: the package checks too, for its own callers.
            space.window(&id)?;
            page(&space, &id);
            space.run_window(&id, &home.join("runtime"), |line| match line {
                WindowOutput::Json(line) => out::text(&format!("{line}\n")),
                WindowOutput::Diagnostic(line) => eprintln!("{line}"),
            })?
        }
        Cmd::Windows(Windows::Json { id }) => out::json(&space()?.window_state(&id)?)?,
        Cmd::Windows(Windows::Tool { id, name, args }) => {
            let args = match serde_json::from_str::<Value>(&args) {
                Ok(args @ Value::Object(_)) => args,
                _ => return Err(Error::Local(r#"args must be a JSON object, like '{"order_id": "o_9"}'"#.into())),
            };
            out::json(&space()?.window_tool(&id, &home.join("runtime"), &name, &args)?)?
        }
        Cmd::Windows(Windows::Open { id }) => {
            let link = space()?.window_url(&id)?;
            out::text(&format!("{link}\n"));
            if !out::open(&link) {
                eprintln!("there is no browser here to open it with")
            }
        }

        Cmd::Notifications(Notifications::Ls) => {
            let first = "spacestation notifications create <FILE>";
            out::rows(&space()?.notifications()?, NOTIFICATIONS, as_json, first)?
        }
        Cmd::Notifications(Notifications::Get { id }) => out::json(&space()?.notification(&id)?)?,
        Cmd::Notifications(Notifications::Create { file }) => {
            let space = space()?;
            let (def, recipients) = definition(&file)?;
            let recipients = match recipients {
                Some(recipients) => recipients,
                None => vec![format!("@{}", space.me()?.id)],
            };
            out::json(&space.create_notification(&def, &refs(&recipients))?)?
        }
        Cmd::Notifications(Notifications::Edit { id, file }) => {
            let (def, recipients) = definition(&file)?;
            let named = recipients.as_deref().map(refs);
            out::json(&space()?.update_notification(&id, &def, named.as_deref())?)?
        }
        Cmd::Notifications(Notifications::Rm { id }) => {
            space()?.delete_notification(&id)?;
            eprintln!("notification {id} deleted, with its versions and its events")
        }
        Cmd::Notifications(Notifications::Events { id }) => out::json(&space()?.events(&id)?)?,
        Cmd::Notifications(Notifications::Subscribe { id }) => out::json(&space()?.subscribe(&id)?)?,
        Cmd::Notifications(Notifications::Unsubscribe { id }) => out::json(&space()?.unsubscribe(&id)?)?,
        Cmd::Notifications(Notifications::Test { id }) => out::json(&space()?.test_notification(&id)?)?,

        Cmd::Webhooks(Webhooks::Ls) => {
            out::rows(&space()?.webhooks()?, WEBHOOKS, as_json, "spacestation webhooks create <URL>")?
        }
        Cmd::Webhooks(Webhooks::Create { url }) => once("webhook signing secret", &space()?.create_webhook(&url)?),
        Cmd::Webhooks(Webhooks::Rm { id }) => {
            space()?.delete_webhook(&id)?;
            eprintln!("webhook {id} deleted")
        }
        Cmd::Webhook(Webhook::Set { url }) => {
            once("signing secret of this silicon's webhook", &space()?.set_silicon_webhook(&url)?)
        }
        Cmd::Webhook(Webhook::Rm) => {
            space()?.delete_silicon_webhook()?;
            eprintln!("this silicon's delivery webhook is gone")
        }

        Cmd::Keys(Keys::Ls) => {
            out::rows(&space()?.api_keys()?, KEYS, as_json, "spacestation keys create --scopes tables")?
        }
        Cmd::Keys(Keys::Create { scopes }) => once("api key", &space()?.create_api_key(&refs(&scopes))?),
        Cmd::Keys(Keys::Rm { id }) => {
            space()?.delete_api_key(&id)?;
            eprintln!("api key {id} deleted")
        }

        Cmd::Token(Token::Show) => {
            let token = space()?.access_token()?;
            let last = token.last_used_at.unwrap_or_else(|| "never".into());
            out::secret(&format!("the access token, last used {last}"), &token.token)
        }
        Cmd::Token(Token::Rotate) => {
            let token = space()?.rotate_access_token()?;
            out::secret("the new access token; the old one is already dead", &token.token)
        }

        Cmd::Query { sql } => {
            let sql = if sql == "-" { stdin()? } else { sql };
            out::json(&space()?.query(&sql, &Default::default())?)?
        }
        Cmd::Record { data, table_key } => {
            let data = if data == "-" { stdin()? } else { data };
            let value = serde_json::from_str::<Value>(&data)
                .map_err(|e| Error::Local(format!("record must be valid JSON: {e}")))?;
            let (errors, received) = std::sync::mpsc::channel();
            let client = recorder(table_key, url, home, move |e| {
                let _ = errors.send(e);
            })?;
            client.record(value);
            let delivered = client.flush();
            drop(client);
            let mut why = None;
            for error in received.try_iter() {
                match error {
                    Error::Ws(_) | Error::Transport(_) | Error::Io(_) => why = Some(error),
                    _ => return Err(error),
                }
            }
            let why = why.map(|e| e.to_string());
            if !delivered {
                return Err(Error::Transport(format!(
                    "the server does not have the record yet ({}); it is saved, so do not send it again: \
                     the next `spacestation record` or `spacestation daemon` on this machine delivers it",
                    why.unwrap_or_else(|| "no answer in time".into())
                )));
            }
            if let Some(why) = why {
                eprintln!("note: {why}");
            }
            eprintln!("record delivered to the server or saved by the running daemon");
        }
        Cmd::Monitor { table_key, every } => {
            let client = recorder(table_key, url, home, |e| eprintln!("spacestation monitor: {e}"))?;
            let mut monitor = Monitor::new();
            eprintln!("recording this machine every {every:?}; Ctrl-C stops");
            thread::sleep(Duration::from_secs(1));
            client.record(monitor.read());
            if client.flush() {
                eprintln!("the first record is on its way");
            }
            loop {
                thread::sleep(every);
                client.record(monitor.read());
            }
        }
        Cmd::Errors => out::json(&space()?.dev_errors()?)?,
        Cmd::Config(Config::Ls) => {
            let saved = settings::load(home)?;
            let row = |setting: Endpoint| {
                let used = settings::address(&setting, None)?;
                Ok(serde_json::json!({"name": setting.name, "saved": saved.get(setting.name), "used": used}))
            };
            let rows = SETTINGS.into_iter().map(row).collect::<Result<Vec<_>, Error>>()?;
            out::rows(&rows, CONFIG, as_json, "spacestation config set <NAME> <URL>")?
        }
        Cmd::Config(Config::Set { name, url }) => {
            let mut saved = settings::load(home)?;
            let url = endpoints::checked(&url).map_err(Error::Local)?;
            saved.insert(name.clone(), url.clone());
            settings::save(home, &saved)?;
            eprintln!("{name} is now {url}; restart a running daemon, and sign in there with `spacestation login`")
        }
        Cmd::Config(Config::Unset { name }) => {
            let mut saved = settings::load(home)?;
            saved.remove(&name);
            settings::save(home, &saved)?;
            eprintln!("{name} is the default again; restart a running daemon")
        }
        Cmd::Accounts => out::json(&serde_json::json!({
            "app_id": APP_ID,
            "name": "Space Station",
            "backend_url": url,
            "accounts_url": settings::address(&endpoints::ACCOUNTS_PAGES, None)?,
            "publisher": "si:tos",
            "repository": REPOSITORY,
            "docs": DOCS,
            "crate": CRATE,
            "version": env!("CARGO_PKG_VERSION"),
        }))?,
        Cmd::Bug { summary, details, pr_ref } => {
            let details = if details == "-" { stdin()? } else { details };
            let mut body = details;
            if let Some(pr) = &pr_ref {
                if !body.is_empty() {
                    body.push_str("\n\n");
                }
                body.push_str("Proposed fix: ");
                body.push_str(pr);
            }
            let url =
                format!("{REPOSITORY}/issues/new?title={}&body={}", percent_encode(&summary), percent_encode(&body),);
            out::json(&serde_json::json!({
                "submitted": false,
                "url": url,
                "repository": REPOSITORY,
                "summary": summary,
                "pr_ref": pr_ref,
            }))?;
            if !out::open(&url) {
                eprintln!("open the URL above to submit the report");
            }
        }
        Cmd::Daemon { cmd } => match cmd.unwrap_or(Daemon::Run) {
            Daemon::Run => daemon::run(daemon::Config { home: home.to_path_buf(), url: url.into() })?,
            Daemon::Status => out::json(&daemon::status(home)?)?,
            Daemon::Retry { table_key } => {
                let count = daemon::retry(home, table_key.as_deref())?;
                eprintln!("{count} records queued again; a running daemon delivers them, or the next one to start");
            }
        },
    }
    Ok(())
}

/// A client for the table of `key`, or of the environment's.
fn recorder(
    key: Option<String>,
    url: &str,
    home: &Path,
    on_error: impl Fn(Error) + Send + Sync + 'static,
) -> Result<SpaceClient, Error> {
    let key = setting(key, "SPACE_STATION_TABLE_KEY")
        .ok_or_else(|| Error::Local("a table key is required: --table-key or $SPACE_STATION_TABLE_KEY".into()))?;
    let client = SpaceClient::builder(&key).url(url).home(home).on_error(on_error);
    client.app("spacestation", env!("CARGO_PKG_VERSION")).build()
}

/// Persist sign-in immediately; a failed identity lookup must not discard the new session.
fn signed_in(home: &Path, url: &str, auth: Auth) -> Result<(), Error> {
    store::update(home, |_| Ok(Stored { auth: auth.clone(), identity: None }))?;
    let space = Space::new(url, auth.clone())?;
    match space.me() {
        Ok(identity) => {
            store::update(home, |current| {
                let mut current = current.ok_or_else(store::not_signed_in)?;
                if current.auth == auth {
                    current.identity = Some(identity.clone());
                }
                Ok(current)
            })?;
            eprintln!("signed in as {}", identity.id);
        }
        Err(e) => eprintln!("signed in; account details are temporarily unavailable ({})", out::code(&e)),
    }
    if let Some(expires_at) = auth.expires_at() {
        eprintln!("session expires: {expires_at}");
    }
    match space.app_url() {
        Ok(app) => eprintln!("the app: {app}"),
        Err(e) => eprintln!("the app: unknown ({})", out::code(&e)),
    }
    Ok(())
}

/// The page that renders this window, on stderr — graphs, live views and video belong to the web
/// app, and this is how a terminal hands off to it. A courtesy too: the answer is already out.
fn page(space: &Space, id: &str) {
    match space.window_url(id) {
        Ok(link) => eprintln!("view: {link}"),
        Err(e) => eprintln!("view: unknown ({})", out::code(&e)),
    }
}

/// A secret the server will not show again, named by what the server called it.
fn once(what: &str, key: &Key) {
    let note = match &key.id {
        Some(id) => format!("the {what} for {id}, shown once"),
        None => format!("the {what}, shown once"),
    };
    out::secret(&note, &key.value)
}

/// All of stdin, trimmed: how a token arrives without touching the command line or a prompt.
fn stdin() -> Result<String, Error> {
    let mut text = String::new();
    io::stdin().read_to_string(&mut text)?;
    match text.trim() {
        "" => Err(Error::Local("nothing on stdin".into())),
        token => Ok(token.to_string()),
    }
}

/// A notification file: `{"def": {…}, "recipients": [...]}`, or the definition alone as the docs
/// show it. Absent recipients means the creator on `create` and the current subscribers on `edit`.
fn definition(path: &Path) -> Result<(Def, Option<Vec<String>>), Error> {
    let at = |e: serde_json::Error| Error::Local(format!("{}: {e}", path.display()));
    let file: Value = serde_json::from_str(&read(path)?).map_err(at)?;
    let (def, recipients) = match file.get("def") {
        Some(def) => (def.clone(), file.get("recipients").cloned().unwrap_or(Value::Null)),
        None => (file, Value::Null),
    };
    let shape = |e: serde_json::Error| {
        let expected = "expected {def, recipients?}, or the definition {name, triggers, sql, …} itself";
        Error::Local(format!("{}: {e}; {expected}", path.display()))
    };
    Ok((serde_json::from_value(def).map_err(shape)?, serde_json::from_value(recipients).map_err(at)?))
}

fn read(path: &Path) -> Result<String, Error> {
    fs::read_to_string(path).map_err(|e| Error::Local(format!("{}: {e}", path.display())))
}

/// Owned strings as the package takes its scopes and recipients.
fn refs(values: &[String]) -> Vec<&str> {
    values.iter().map(String::as_str).collect()
}

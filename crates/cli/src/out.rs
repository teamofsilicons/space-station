//! What the terminal sees. The CLI adds nothing to the package but this: lists become aligned
//! columns, everything else becomes JSON (pretty on a terminal, compact in a pipe), a one-time
//! secret goes to stdout alone with its warning on stderr, and a failure is `error: code:
//! message` — the code being the thing to branch on, here and in whatever reads this output —
//! with, when the server answered 401 whatever code it chose, what that means for the credential
//! this run acted with.

use std::io::{self, IsTerminal, Write};
#[cfg(unix)]
use std::process::{Command, Stdio};

use serde::Serialize;
use serde_json::Value;
use space_station::Error;

/// The way in, said wherever nobody is signed in.
pub const SIGN_IN: &str = "run `spacestation login`, or pipe a short-lived token from `silicon-accounts login --app spacestation -q` into `spacestation auth -`";
pub const NOT_SIGNED_IN: &str = "not_signed_in";
/// A confirmed expired or revoked session has been removed.
pub const EXPIRED: &str = "the stored session has ended; run `spacestation login`, or `silicon-accounts login --app spacestation -q | spacestation auth -`";
/// An unconfirmed refusal must not discard a saved login.
pub const SESSION_UNVERIFIED: &str = "the stored session was kept; retry or check `spacestation login status --json`";
/// Scoped API keys identify an account but cannot perform its session-only actions.
pub const KEY_REFUSED: &str = "an API key is limited to its owner's configured scopes (`tables`, `notifications`); other commands need an account session. Run `spacestation keys ls` while signed in to see its scopes";
/// A 401 with `--access-token`.
pub const TOKEN_REFUSED: &str = "an access token stops resolving once it is rotated or its account access is revoked; \
                                 `spacestation token show` as a signed-in user prints the live one";

/// A column: its header, and the key or dotted path (`def.name`) it reads from each row.
pub type Col = (&'static str, &'static str);

/// Text on stdout. A reader that has seen enough, like `head`, ends the run and is no error.
pub fn text(text: &str) {
    let mut out = io::stdout();
    if out.write_all(text.as_bytes()).and_then(|()| out.flush()).is_err() {
        std::process::exit(0);
    }
}

/// One value as JSON on stdout. Nothing at all for an empty answer, so `rm` prints nothing.
pub fn json(v: &impl Serialize) -> Result<(), Error> {
    let json = render(&value(v)?, io::stdout().is_terminal());
    if !json.is_empty() {
        text(&format!("{json}\n"));
    }
    Ok(())
}

/// A list as aligned columns, or as its JSON when `--json` asked for it. An empty one says how
/// to get a first entry.
pub fn rows(v: &impl Serialize, cols: &[Col], as_json: bool, first: &str) -> Result<(), Error> {
    if as_json {
        return json(v);
    }
    let rows = value(v)?;
    text(&table(&rows, cols));
    if rows.as_array().is_some_and(Vec::is_empty) {
        eprintln!("none yet: {first}");
    }
    Ok(())
}

/// A secret goes to stdout alone, so `> key.txt` captures just it; the note goes to stderr.
pub fn secret(note: &str, value: &str) {
    eprintln!("{note}; treat it like a password");
    text(&format!("{value}\n"));
}

/// Hand a link to the desktop's browser; `false` when there is nothing to hand it to.
#[cfg(unix)]
pub fn open(link: &str) -> bool {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    Command::new(opener).arg(link).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_ok()
}

#[cfg(windows)]
pub fn open(link: &str) -> bool {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    if link.contains('\0') {
        return false;
    }
    let link: Vec<u16> = link.encode_utf16().chain(Some(0)).collect();
    // SAFETY: the link is terminated and lives through the call; no optional arguments or
    // window handle are supplied. ShellExecute's documented success result is greater than 32.
    unsafe { ShellExecuteW(null_mut(), null(), link.as_ptr(), null(), null(), 1) as isize > 32 }
}

/// What a failure reads like on stderr: `error: <code>: <message>`, plus `refused` — what a 401
/// means for the credential in use — when the server refused the credential itself.
/// Confirmed expiry and temporary failures have different recovery instructions.
pub fn fail(e: &Error, refused: &str) -> String {
    let code = code(e);
    let message = match e {
        Error::Api { message, .. } | Error::Local(message) | Error::Transport(message) | Error::Ws(message) => {
            message.clone()
        }
        Error::Io(e) => e.to_string(),
        other => other.to_string(),
    };
    let how = match e {
        Error::Api { status: 401, .. } => format!("\n{refused}"),
        _ => String::new(),
    };
    format!("error: {code}: {message}{how}")
}

/// The snake_case code of a failure: the server's own where there is one, and the kind of
/// failure where there is not.
pub fn code(e: &Error) -> &str {
    match e {
        Error::Api { code, .. } => code,
        Error::Local(_) => "local",
        Error::Transport(_) => "transport",
        Error::Io(_) => "io",
        Error::Ws(_) => "websocket",
        Error::InvalidKey => "invalid_key",
        Error::SizeExceeded { .. } => "size_exceeded",
        Error::QueueFull => "queue_full",
        Error::Lost { .. } => "lost",
        Error::Rejected { .. } => "rejected",
    }
}

/// What a script may branch on without reading: 3 is for signing in, 4 for trying again later.
pub fn exit_code(e: &Error) -> i32 {
    match e {
        Error::Api { status: 401, .. } => 3,
        Error::Api { code, .. } if code == NOT_SIGNED_IN => 3,
        Error::Transport(_) | Error::Ws(_) | Error::Api { status: 500.., .. } => 4,
        _ => 1,
    }
}

/// How a JSON value prints: indented for a human, one line for a pipe, empty for `null`.
pub fn render(v: &Value, tty: bool) -> String {
    match (v, tty) {
        (Value::Null, _) => String::new(),
        (v, true) => serde_json::to_string_pretty(v).unwrap_or_default(),
        (v, false) => serde_json::to_string(v).unwrap_or_default(),
    }
}

/// Rows of objects as aligned columns under their headers; a value that is not there reads `-`.
pub fn table(rows: &Value, cols: &[Col]) -> String {
    let rows = rows.as_array().map(Vec::as_slice).unwrap_or_default();
    let header = cols.iter().map(|(label, _)| label.to_string()).collect::<Vec<_>>();
    let lines: Vec<Vec<String>> = std::iter::once(header)
        .chain(
            rows.iter().map(|row| cols.iter().map(|(_, path)| cell(path.split('.').fold(row, |v, k| &v[k]))).collect()),
        )
        .collect();
    let widths: Vec<usize> = (0..cols.len()).map(|i| lines.iter().map(|l| l[i].len()).max().unwrap_or(0)).collect();
    let mut out = String::new();
    for line in lines {
        let padded: Vec<String> = line.iter().zip(&widths).map(|(c, w)| format!("{c:<w$}")).collect();
        out.push_str(padded.join("  ").trim_end());
        out.push('\n');
    }
    out
}

/// A window, or a list of them, without the code of its version: what `get`, `ls`, `create` and
/// `edit` answer, the code being `windows code`'s to print.
pub fn summary(v: &impl Serialize) -> Result<Value, Error> {
    let mut v = value(v)?;
    let windows = match &mut v {
        Value::Array(items) => items.iter_mut().collect(),
        one => vec![one],
    };
    for window in windows {
        if let Some(version) = window.get_mut("version").and_then(Value::as_object_mut) {
            version.remove("processor");
            version.remove("renderer");
        }
    }
    Ok(v)
}

/// How a JSON value reads in a column: strings bare, lists comma-joined, missing as `-`.
fn cell(v: &Value) -> String {
    match v {
        Value::Null => "-".into(),
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().map(cell).collect::<Vec<_>>().join(","),
        other => other.to_string(),
    }
}

/// A typed answer as JSON to print. Only a value the package could not have sent can fail here.
fn value(v: &impl Serialize) -> Result<Value, Error> {
    serde_json::to_value(v).map_err(|e| Error::Io(e.into()))
}

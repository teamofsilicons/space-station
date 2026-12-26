//! The `space-station-backend` binary. `serve`, also when no command is given, is the whole server
//! through `App::start` until Ctrl-C or SIGTERM; `migrate` prepares the stores for this version and
//! ends. Config from the environment and the address flags, logs on stdout: JSON lines, or text in a
//! terminal.

use std::io::IsTerminal;
use std::process::ExitCode;
use std::time::Duration;

use space_station_backend::config::Config;
use space_station_backend::{App, store};
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::EnvFilter;

/// How long whoever sends requests here has to notice that `/readyz` says no.
const GRACE: Duration = Duration::from_secs(5);
/// `migrate` waits for stores that are still starting, but whoever runs it wants an answer.
const MIGRATE_WITHIN: Duration = Duration::from_secs(300);

/// A pod sees every core of its machine and may use a part of one: two threads unless told otherwise.
const THREADS: usize = 2;

fn main() -> ExitCode {
    let threads = std::env::var("TOKIO_WORKER_THREADS").ok().and_then(|n| n.parse().ok()).filter(|n| *n > 0);
    let mut runtime = tokio::runtime::Builder::new_multi_thread();
    let runtime = runtime.worker_threads(threads.unwrap_or(THREADS)).enable_all().build();
    runtime.expect("the system gives a process its threads").block_on(run())
}

async fn run() -> ExitCode {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let logs = tracing_subscriber::fmt().with_env_filter(filter);
    if std::io::stdout().is_terminal() {
        logs.init()
    } else {
        logs.json().init()
    }
    std::panic::set_hook(Box::new(|panic| tracing::error!("{panic}")));

    let mut args = std::env::args().skip(1).peekable();
    let command = args.next_if(|arg| !arg.starts_with("--"));
    let cfg = match Config::from_env(args) {
        Ok(cfg) => cfg,
        Err(e) => {
            tracing::error!("config: {e}");
            return ExitCode::from(2);
        }
    };
    let done = match command.as_deref() {
        None | Some("serve") => serve(cfg).await,
        Some("migrate") => tokio::time::timeout(MIGRATE_WITHIN, store::migrate(&cfg))
            .await
            .unwrap_or_else(|_| Err("a store did not answer in five minutes".into())),
        Some(other) => {
            tracing::error!("unknown command {other}: it is serve or migrate");
            return ExitCode::from(2);
        }
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{}: {e}", command.as_deref().unwrap_or("serve"));
            ExitCode::FAILURE
        }
    }
}

async fn serve(cfg: Config) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut term = signal(SignalKind::terminate())?;
    // A stop while the stores are still waited for is a stop too.
    let app = tokio::select! {
        app = App::start(cfg) => app?,
        _ = term.recv() => return Ok(()),
        _ = tokio::signal::ctrl_c() => return Ok(()),
    };
    // Nobody but the person who presses Ctrl-C sends requests here.
    let grace = tokio::select! { _ = tokio::signal::ctrl_c() => Duration::ZERO, _ = term.recv() => GRACE };
    tracing::info!("stopping");
    app.stop(grace).await;
    tracing::info!("stopped");
    Ok(())
}

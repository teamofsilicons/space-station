//! A load generator that behaves like the real clients: `conns` ingest daemons spread over the
//! seeded apps, each recording `rate` events a second and sending them every `every` seconds, and
//! `viewers` mission-control sockets that subscribe to a table and run one delta query per trigger,
//! the way an open Space Window does. `--context 1` describes a browser with every batch, as the web
//! package does; `--posts 1` sends each batch as a request of its own, as that package's server half
//! does. Prints one JSON line: throughput, ack latency, and freshness (the age of the newest record
//! a viewer's query returned). `scripts/load.py` runs the whole thing.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};
use uuid::Uuid;

type Ws = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

const DELTA: &str = "SELECT record.event::String AS event, count() AS n, avg(record.duration_ms::Float64) AS ms, \
                     max(event_ts_ms) AS newest FROM events GROUP BY event";

#[derive(Default)]
struct Stats {
    open: AtomicU64,
    viewing: AtomicU64,
    sent: AtomicU64,
    acked: AtomicU64,
    rejected: AtomicU64,
    failed: AtomicU64,
    query_failed: AtomicU64,
    ack_ms: Mutex<Vec<u32>>,
    query_ms: Mutex<Vec<u32>>,
    fresh_ms: Mutex<Vec<u32>>,
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64
}

/// An app's event: some fields every app has, and thirty with names only this one uses.
fn record(app: u64, n: u64) -> Value {
    let event = ["page_view", "click", "api_call", "signup", "error"][(n % 5) as usize];
    let plan = ["free", "pro", "team"][(n % 3) as usize];
    let ok = !n.is_multiple_of(17);
    let own = |k: u64| match k % 3 {
        0 => json!(n % 10_000 * k),
        1 => json!(format!("v{}", n % 50)),
        _ => json!((n % 1_000) as f64 / 7.0),
    };
    let own: serde_json::Map<_, _> = (0..30).map(|k| (format!("app{app}_{k}"), own(k))).collect();
    json!({"event": event, "own": own, "user_id": format!("user-{}", n % 100_000), "session": Uuid::new_v4(),
           "path": format!("/app/section/{}", n % 200), "duration_ms": (n * 7919 % 900) as f64 / 3.0, "ok": ok,
           "props": {"plan": plan, "region": "us-east-1", "attempt": n % 4,
                     "message": "completed the request and returned the expected response body"}})
}

/// What a browser says about itself, once per batch, at the size the web package sends.
fn context(i: u64) -> Value {
    let (os, browser) = ([("macOS", "15.5"), ("Windows", "11"), ("iOS", "18.4")], ["Chrome", "Safari", "Firefox"]);
    let ((os, os_version), browser) = (os[(i % 3) as usize], browser[(i / 3 % 3) as usize]);
    let (id, path) = (Uuid::new_v4(), format!("/app/section/{}", i % 200));
    json!({"source": "web", "sdk": {"name": "space-station-web", "version": "0.2.0"},
           "app": {"name": "shop", "version": "4.12.0", "env": "production", "commit": "9f2c1ab"},
           "anonymous_id": id, "tab_id": Uuid::new_v4(), "timezone": "Asia/Kolkata", "automation": false,
           "session": {"id": Uuid::new_v4(), "started_ms": now_ms(), "number": i % 9},
           "page": {"id": Uuid::new_v4(), "url": format!("https://shop.example.com{path}"), "path": path,
                    "title": "Section - Shop", "referrer": "https://www.google.com/"},
           "campaign": {"source": "newsletter", "medium": "email", "name": "winter"},
           "user": {"id": format!("user-{i}"), "traits": {"plan": "pro", "company": "Acme"}},
           "browser": {"name": browser, "version": "141.0.7390.55", "engine": "Blink", "language": "en-IN"},
           "os": {"name": os, "version": os_version, "arch": "arm"},
           "device": {"type": "desktop", "cores": 8, "memory_gb": 8, "touch": false, "pointer": "fine"},
           "screen": {"width": 1512, "height": 982, "dpr": 2}, "viewport": {"width": 1400 + i % 100, "height": 860},
           "display": {"scheme": "dark", "reduced_motion": false, "mode": "browser"},
           "net": {"type": "wifi", "effective": "4g", "downlink": 10, "rtt": 50 + i % 60, "ip": "203.0.113.0"},
           "geo": {"country": "IN", "region": "KA", "city": "Bengaluru", "lat": 12.97, "lon": 77.59}})
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: HashMap<&str, &str> = args.chunks(2).map(|c| (c[0].trim_start_matches("--"), c[1].as_str())).collect();
    let num = |name: &str, default: f64| args.get(name).map_or(default, |v| v.parse().expect(name));
    let (conns, viewers) = (num("conns", 100.0) as usize, num("viewers", 0.0) as usize);
    let (rate, secs) = (num("rate", 1.0), Duration::from_secs_f64(num("secs", 20.0)));
    let base: Arc<str> = args.get("url").copied().unwrap_or("http://127.0.0.1:8080").into();
    let apps: Vec<Value> = serde_json::from_slice(&std::fs::read(args["apps"]).unwrap()).unwrap();
    let (stats, gate) = (Arc::new(Stats::default()), Arc::new(Semaphore::new(100)));
    let http = reqwest::Client::builder().timeout(Duration::from_secs(30)).build().unwrap();
    let ready = Arc::new(tokio::sync::Barrier::new(conns + viewers + 1));
    let run = Arc::new(Run {
        base: base.clone(),
        rate,
        every: num("every", 0.0).max(1.0 / rate),
        secs,
        enriched: num("context", 0.0) > 0.0,
        posts: (num("posts", 0.0) > 0.0).then(|| http.clone()),
        stats: stats.clone(),
        gate: gate.clone(),
        ready: ready.clone(),
    });
    for i in 0..conns {
        let keys = apps[i % apps.len()]["keys"].as_array().unwrap();
        let key = keys[i / apps.len() % keys.len()].as_str().unwrap().to_owned();
        tokio::spawn(daemon(run.clone(), key, i as u64));
    }
    for i in 0..viewers {
        let token = apps[i % apps.len()]["token"].as_str().unwrap().to_owned();
        tokio::spawn(viewer(base.clone(), token, http.clone(), stats.clone(), gate.clone(), ready.clone()));
    }
    let began = Instant::now();
    ready.wait().await;
    eprintln!(
        "{} daemons, {} viewers up in {:.1?}",
        stats.open.load(Relaxed),
        stats.viewing.load(Relaxed),
        began.elapsed()
    );
    println!("started");
    let started = Instant::now();
    tokio::time::sleep(secs).await;
    let (elapsed, acked) = (started.elapsed().as_secs_f64(), stats.acked.load(Relaxed));
    tokio::time::sleep(Duration::from_secs(3)).await;
    let pick = |series: &Mutex<Vec<u32>>| {
        let mut v = series.lock().unwrap();
        v.sort_unstable();
        let at = |q: f64| v.get(((v.len() as f64 * q) as usize).min(v.len().saturating_sub(1))).copied();
        json!({"n": v.len(), "p50": at(0.5), "p95": at(0.95), "p99": at(0.99), "max": v.last()})
    };
    let get = |n: &AtomicU64| n.load(Relaxed);
    println!(
        "{}",
        json!({"conns": stats.open.load(Relaxed), "viewers": get(&stats.viewing), "offered_per_s": conns as f64 * rate,
               "acked_per_s": (acked as f64 / elapsed).round(), "sent": get(&stats.sent), "acked": get(&stats.acked),
               "rejected": get(&stats.rejected), "socket_failures": get(&stats.failed),
               "query_failures": get(&stats.query_failed), "ack_ms": pick(&stats.ack_ms),
               "query_ms": pick(&stats.query_ms), "freshness_ms": pick(&stats.fresh_ms)})
    );
}

/// A socket from a port outside the ephemeral range, which 10 000 clients on one address would
/// otherwise use up (closed ones linger in TIME_WAIT between runs).
async fn dial(request: tokio_tungstenite::tungstenite::handshake::client::Request) -> Option<Ws> {
    static PORT: AtomicU64 = AtomicU64::new(0);
    let host: std::net::SocketAddr = request.uri().authority()?.as_str().parse().ok()?;
    let own = if host.ip().is_loopback() { [127, 0, 0, 1] } else { [0, 0, 0, 0] };
    let first = now_ms() as u64 % 27_000;
    for _ in 0..50 {
        let port = 20_000 + (first + PORT.fetch_add(1, Relaxed)) % 27_000;
        let socket = tokio::net::TcpSocket::new_v4().ok()?;
        socket.set_reuseaddr(true).ok()?;
        if socket.bind((own, port as u16).into()).is_err() {
            continue;
        }
        let Ok(stream) = socket.connect(host).await else { continue };
        return Some(tokio_tungstenite::client_async(request, stream).await.ok()?.0);
    }
    None
}

/// What every daemon of a run shares.
struct Run {
    base: Arc<str>,
    rate: f64,
    /// Seconds between two batches of one daemon.
    every: f64,
    secs: Duration,
    enriched: bool,
    posts: Option<reqwest::Client>,
    stats: Arc<Stats>,
    gate: Arc<Semaphore>,
    ready: Arc<tokio::sync::Barrier>,
}

enum Line {
    Socket(Box<Ws>),
    Posts(reqwest::Client, String),
}

impl Line {
    async fn open(run: &Run) -> Option<Line> {
        if let Some(http) = &run.posts {
            return Some(Line::Posts(http.clone(), format!("{}/api/ingest", run.base)));
        }
        let url = format!("{}/api/ws/ingest", run.base.replacen("http", "ws", 1));
        let mut request = url.into_client_request().unwrap();
        request.headers_mut().insert("user-agent", "space-station-load".parse().unwrap());
        let _permit = run.gate.acquire().await.unwrap();
        Some(Line::Socket(Box::new(dial(request).await?)))
    }

    /// Send one batch; its ack, or `None` when none came.
    async fn ship(&mut self, frame: Value) -> Option<Value> {
        match self {
            Line::Posts(http, url) => {
                let reply = http.post(&*url).json(&frame).send().await.ok()?;
                reply.error_for_status().ok()?.json().await.ok()
            }
            Line::Socket(ws) => {
                ws.send(Message::text(frame.to_string())).await.ok()?;
                loop {
                    match tokio::time::timeout(Duration::from_secs(30), ws.next()).await.ok()??.ok()? {
                        Message::Text(text) => return serde_json::from_str(&text).ok(),
                        Message::Close(_) => return None,
                        _ => {}
                    }
                }
            }
        }
    }
}

/// One machine's daemon: records accumulate on the clock and ship as one batch at a time.
async fn daemon(run: Arc<Run>, key: String, i: u64) {
    let Run { rate, every, stats, .. } = &*run;
    let line = Line::open(&run).await;
    if line.is_some() {
        stats.open.fetch_add(1, Relaxed);
    }
    run.ready.wait().await;
    let Some(mut line) = line else {
        stats.failed.fetch_add(1, Relaxed);
        return;
    };
    // Spread the daemons over their first period, as independent machines are.
    let phase = (i as f64 * 0.618_034).fract();
    let context = context(i);
    let (started, mut made, mut turn) = (Instant::now(), 0u64, 0f64);
    while started.elapsed() < run.secs {
        let next = Duration::from_secs_f64((turn + phase) * every);
        tokio::time::sleep(next.saturating_sub(started.elapsed())).await;
        let at = started.elapsed().as_secs_f64();
        turn = ((at / every - phase).floor() + 1.0).max(turn + 1.0);
        let n = ((at * rate).ceil() as u64).saturating_sub(made).clamp(1, 5_000);
        let now = now_ms();
        let records: Vec<Value> = (0..n)
            .map(|k| {
                let metadata = json!({"record_id": Uuid::new_v4(), "event_ts_ms": now, "context": 0});
                json!({"key": key, "metadata": metadata, "record": record(i % 10, i * 1_000_003 + made + k)})
            })
            .collect();
        made += n;
        stats.sent.fetch_add(n, Relaxed);
        let mut frame = json!({"batch_id": Uuid::new_v4(), "sent_ts_ms": now, "records": records});
        if run.enriched {
            frame["contexts"] = json!([context]);
        }
        let sent = Instant::now();
        let Some(ack) = line.ship(frame).await else {
            stats.failed.fetch_add(1, Relaxed);
            return;
        };
        let rejected = ack["rejected"].as_array().map_or(0, Vec::len) as u64;
        stats.rejected.fetch_add(rejected, Relaxed);
        stats.acked.fetch_add(n - rejected, Relaxed);
        let took = sent.elapsed().as_millis() as u32;
        stats.ack_ms.lock().unwrap().push(took);
    }
    if let Line::Socket(mut ws) = line {
        let _ = ws.close().await;
    }
}

/// One open Space Window: subscribe, then a delta query per trigger from its own cursor.
async fn viewer(
    base: Arc<str>,
    token: String,
    http: reqwest::Client,
    stats: Arc<Stats>,
    gate: Arc<Semaphore>,
    ready: Arc<tokio::sync::Barrier>,
) {
    let mut request =
        format!("{}/api/ws/mission-control", base.replacen("http", "ws", 1)).into_client_request().unwrap();
    request.headers_mut().insert("authorization", format!("Bearer {token}").parse().unwrap());
    let permit = gate.acquire().await.unwrap();
    let socket = dial(request).await;
    drop(permit);
    ready.wait().await;
    let Some(mut ws) = socket else {
        stats.failed.fetch_add(1, Relaxed);
        return;
    };
    let subscribe = json!({"type": "subscribe", "id": "s", "triggers": [{"table": "events"}]});
    let _ = ws.send(Message::text(subscribe.to_string())).await;
    let mut cursor = 0u64;
    while let Some(Ok(message)) = ws.next().await {
        let Message::Text(text) = message else { continue };
        let frame: Value = serde_json::from_str(&text).unwrap();
        match frame["type"].as_str() {
            Some("subscribed") => {
                stats.viewing.fetch_add(1, Relaxed);
                cursor = frame["watermarks"]["events"].as_u64().unwrap_or(0);
            }
            Some("trigger") => {
                let asked = Instant::now();
                let body = json!({"sql": DELTA, "restrict": {"events": {"from": cursor}}});
                let reply = http.post(format!("{base}/api/query")).bearer_auth(&token).json(&body).send().await;
                let reply = match reply {
                    Ok(r) if r.status().is_success() => r.json::<Value>().await.ok(),
                    Ok(r) => {
                        let text = r.text().await.unwrap_or_default();
                        if stats.query_failed.load(Relaxed) < 3 {
                            eprintln!("query refused: {}", &text[..text.len().min(300)]);
                        }
                        None
                    }
                    Err(e) => {
                        if stats.query_failed.load(Relaxed) < 3 {
                            eprintln!("query not answered: {e:?}");
                        }
                        None
                    }
                };
                let Some(reply) = reply else {
                    stats.query_failed.fetch_add(1, Relaxed);
                    continue;
                };
                let took = asked.elapsed().as_millis() as u32;
                stats.query_ms.lock().unwrap().push(took);
                cursor = reply["watermarks"]["events"].as_u64().unwrap_or(cursor);
                let newest = reply["rows"].as_array().into_iter().flatten();
                let newest = newest.filter_map(|r| r["newest"].as_str()?.parse::<i64>().ok()).max();
                if let Some(newest) = newest {
                    let age = (now_ms() - newest).max(0) as u32;
                    stats.fresh_ms.lock().unwrap().push(age);
                }
            }
            _ => {}
        }
    }
}

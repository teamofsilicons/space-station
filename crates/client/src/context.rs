//! What every record says about where it happened: the system, the machine, the process, the
//! deployment, and how loaded all of it was. The facts are read once per process and the load every
//! few seconds in the background, so `record` only copies a text that is ready.
//!
//! Environment variables are read by name from the lists here and nowhere else. Command lines,
//! paths and user names are not read at all: they hold secrets and personal data.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::Duration;

use serde_json::{Map, Value, json};
use sysinfo::{CpuRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use uuid::Uuid;

use crate::local::{self, open_private};
use crate::lock;

/// How old the load a record carries may be.
const EVERY: Duration = Duration::from_secs(5);
const MB: u64 = 1024 * 1024;

const ENV: &[&str] = &["APP_ENV", "RUST_ENV", "NODE_ENV", "RAILS_ENV", "VERCEL_ENV", "RAILWAY_ENVIRONMENT_NAME"];
const NAME: &[&str] =
    &["K_SERVICE", "FLY_APP_NAME", "RAILWAY_SERVICE_NAME", "RENDER_SERVICE_NAME", "AWS_LAMBDA_FUNCTION_NAME"];
const VERSION: &[&str] = &["APP_VERSION", "K_REVISION", "FLY_IMAGE_REF", "AWS_LAMBDA_FUNCTION_VERSION"];
const COMMIT: &[&str] = &[
    "GIT_COMMIT",
    "GIT_SHA",
    "COMMIT_SHA",
    "GITHUB_SHA",
    "SOURCE_VERSION",
    "VERCEL_GIT_COMMIT_SHA",
    "RAILWAY_GIT_COMMIT_SHA",
    "RENDER_GIT_COMMIT",
];
const REGION: &[&str] = &["AWS_REGION", "AWS_DEFAULT_REGION", "FLY_REGION", "VERCEL_REGION", "RAILWAY_REPLICA_REGION"];
const INSTANCE: &[&str] = &["FLY_MACHINE_ID", "RAILWAY_REPLICA_ID", "RENDER_INSTANCE_ID", "DYNO"];

/// What is true of this process, shared by its clients.
pub struct Facts {
    fixed: Map<String, Value>,
    /// Counts the samples.
    turn: AtomicU64,
    load: Mutex<Value>,
}

/// Sampled for as long as a client holds them.
static FACTS: Mutex<Weak<Facts>> = Mutex::new(Weak::new());

impl Facts {
    pub fn here(home: &Path) -> Arc<Facts> {
        let mut shared = lock(&FACTS);
        if let Some(facts) = shared.upgrade() {
            return facts;
        }
        let mut sampler = Sampler::new(home);
        let (load, fixed) = (Mutex::new(sampler.load()), fixed(home, &sampler));
        let facts = Arc::new(Facts { fixed, turn: AtomicU64::new(1), load });
        *shared = Arc::downgrade(&facts);
        let watched = shared.clone();
        thread::spawn(move || {
            // Usage is the difference of two readings, so the second one follows soon.
            thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
            while let Some(facts) = watched.upgrade() {
                *lock(&facts.load) = sampler.load();
                facts.turn.fetch_add(1, Relaxed);
                drop(facts);
                thread::sleep(EVERY);
            }
        });
        facts
    }
}

/// One client's context: the facts, with what its builder was given over them, as ready JSON.
pub struct Context {
    pub facts: Option<Arc<Facts>>,
    pub app: Map<String, Value>,
    pub own: Map<String, Value>,
    text: String,
    turn: u64,
}

impl Context {
    pub fn new(facts: Option<Arc<Facts>>, app: Map<String, Value>, own: Map<String, Value>) -> Context {
        let mut context = Context { facts, app, own, text: String::new(), turn: 0 };
        context.render(1);
        context
    }

    /// The JSON as of now, `{}` when there is nothing to say.
    pub fn text(&mut self) -> &str {
        let turn = self.facts.as_ref().map_or(1, |facts| facts.turn.load(Relaxed));
        if turn != self.turn {
            self.render(turn);
        }
        &self.text
    }

    fn render(&mut self, turn: u64) {
        let mut all = Map::new();
        if let Some(facts) = &self.facts {
            all = facts.fixed.clone();
            all.insert("load".into(), lock(&facts.load).clone());
        }
        if !self.app.is_empty()
            && let Some(app) = all.entry("app").or_insert_with(|| json!({})).as_object_mut()
        {
            app.extend(self.app.clone());
        }
        all.extend(self.own.clone());
        (self.text, self.turn) = (Value::Object(all).to_string(), turn);
    }
}

struct Sampler {
    system: System,
    pid: Pid,
    home: std::path::PathBuf,
}

impl Sampler {
    fn new(home: &Path) -> Sampler {
        let mut system = System::new();
        system.refresh_cpu_list(CpuRefreshKind::nothing());
        Sampler { system, pid: Pid::from_u32(std::process::id()), home: home.into() }
    }

    fn load(&mut self) -> Value {
        let system = &mut self.system;
        system.refresh_cpu_usage();
        system.refresh_memory();
        let kind = ProcessRefreshKind::nothing().with_cpu().with_memory().without_tasks();
        let known = system.process(self.pid).is_some();
        system.refresh_processes_specifics(ProcessesToUpdate::Some(&[self.pid]), true, kind);
        let me = system.process(self.pid);
        let threads = read("/proc/self/status").and_then(|status| {
            status.lines().find_map(|line| line.strip_prefix("Threads:")?.trim().parse::<u64>().ok())
        });
        tidy(json!({
            "cpu_pct": known.then(|| tenth(system.global_cpu_usage())),
            "ram_pct": share(system.used_memory(), system.total_memory()),
            "swap_pct": share(system.used_swap(), system.total_swap()),
            "load1": cfg!(unix).then(|| tenth(System::load_average().one as f32)),
            "disk_free_mb": local::disk(&self.home).map(|(_, free)| free / MB),
            "process_cpu_pct": me.filter(|_| known).map(|me| tenth(me.cpu_usage())),
            "process_ram_mb": me.map(|me| me.memory() / MB),
            "threads": threads,
            "open_files": me.and_then(|me| me.open_files()),
        }))
    }
}

fn fixed(home: &Path, sampler: &Sampler) -> Map<String, Value> {
    let system = &sampler.system;
    let process = std::env::current_exe().ok().and_then(|exe| Some(exe.file_name()?.to_string_lossy().into_owned()));
    let namespace = read("/var/run/secrets/kubernetes.io/serviceaccount/namespace").or_else(|| env(&["POD_NAMESPACE"]));
    let in_pod = std::env::var_os("KUBERNETES_SERVICE_HOST").is_some() || namespace.is_some();
    let pod = in_pod.then(|| env(&["POD_NAME", "HOSTNAME"])).flatten();
    let (cloud, virtualization) = hardware();
    let facts = json!({
        "source": "rust",
        "sdk": {"name": env!("CARGO_PKG_NAME"), "version": env!("CARGO_PKG_VERSION")},
        "app": {
            "name": env(NAME).or_else(|| process.clone()),
            "version": env(VERSION),
            "env": env(ENV),
            "commit": env(COMMIT),
            "region": env(REGION),
            "instance": env(INSTANCE).or_else(|| pod.clone()),
        },
        "os": {
            "name": System::name().map(|name| if name == "Darwin" { "macOS".into() } else { name }),
            "version": System::os_version(),
            "kernel": System::kernel_version(),
            "arch": System::cpu_arch(),
        },
        "host": {
            "name": System::host_name(),
            "id": host_id(home),
            "cpu": system.cpus().first().map(|cpu| cpu.brand().trim()),
            "cores": System::physical_core_count(),
            "threads": system.cpus().len(),
            "ram_mb": system.total_memory() / MB,
            "swap_mb": system.total_swap() / MB,
            "disk_mb": local::disk(home).map(|(total, _)| total / MB),
            "boot_ts_ms": System::boot_time() * 1000,
            "timezone": timezone(),
            "locale": env(&["LC_ALL", "LANG"]),
            "virtualization": virtualization,
            "container": container(in_pod),
            "cloud": cloud,
            "limits": limits(),
            "k8s": {
                "namespace": namespace,
                "pod": pod,
                "node": in_pod.then(|| env(&["NODE_NAME", "K8S_NODE_NAME"])).flatten(),
            },
        },
        "process": {
            "name": process,
            "pid": std::process::id(),
            "started_ts_ms": system.process(sampler.pid).map(|me| me.start_time() * 1000),
        },
    });
    match tidy(facts) {
        Value::Object(facts) => facts,
        _ => Map::new(),
    }
}

/// The first of these variables that says something.
fn env(names: &[&str]) -> Option<String> {
    let said = names.iter().filter_map(|name| std::env::var(name).ok());
    said.map(|value| value.trim().chars().take(200).collect::<String>()).find(|value| !value.is_empty())
}

fn read(path: &str) -> Option<String> {
    fs::read_to_string(path).ok().map(|text| text.trim().to_string()).filter(|text| !text.is_empty())
}

/// A random id for this machine, or for whatever else keeps the home.
fn host_id(home: &Path) -> Option<String> {
    let path = home.join("host-id");
    if let Ok(mut file) = open_private(&path, OpenOptions::new().write(true).create_new(true)) {
        let _ = file.write_all(Uuid::new_v4().to_string().as_bytes());
    }
    read(path.to_str()?)
}

/// `Europe/Berlin`: where `/etc/localtime` points.
fn timezone() -> Option<String> {
    let link = fs::read_link("/etc/localtime").ok();
    let linked = link.and_then(|link| Some(link.to_str()?.split_once("zoneinfo/")?.1.to_string()));
    env(&["TZ"]).or(linked).or_else(|| read("/etc/timezone"))
}

fn container(in_pod: bool) -> Option<String> {
    let kernel = read("/proc/sys/kernel/osrelease").unwrap_or_default().to_lowercase();
    let known = [
        ("kubernetes", in_pod),
        ("podman", Path::new("/run/.containerenv").exists()),
        ("docker", Path::new("/.dockerenv").exists()),
        ("wsl", kernel.contains("microsoft")),
    ];
    let known = known.iter().find(|(_, there)| *there).map(|(name, _)| name.to_string());
    known.or_else(|| read("/run/systemd/container"))
}

/// The cloud and the hypervisor, from what the firmware says of itself. No metadata service is asked.
fn hardware() -> (Option<&'static str>, Option<String>) {
    let dmi = |name| read(&format!("/sys/class/dmi/id/{name}")).unwrap_or_default();
    let (vendor, product, tag) = (dmi("sys_vendor"), dmi("product_name"), dmi("chassis_asset_tag"));
    let clouds = [
        ("Amazon", "aws"),
        ("Google", "gcp"),
        ("7783-7084-3265-9085-8269-3286-77", "azure"),
        ("DigitalOcean", "digitalocean"),
        ("Hetzner", "hetzner"),
        ("OracleCloud", "oracle"),
        ("Alibaba", "alibaba"),
        ("Akamai", "akamai"),
        ("Linode", "akamai"),
        ("Vultr", "vultr"),
        ("Scaleway", "scaleway"),
        ("OVH", "ovh"),
        ("OpenStack", "openstack"),
    ];
    let all = format!("{vendor} {product} {tag}");
    let cloud = clouds.iter().find(|(sign, _)| all.contains(sign)).map(|(_, cloud)| *cloud);
    let virtual_cpu = read("/proc/cpuinfo").is_some_and(|cpu| cpu.contains(" hypervisor"));
    let machine = [vendor, product].into_iter().find(|name| !name.is_empty()).unwrap_or_else(|| "vm".into());
    (cloud, (virtual_cpu || cloud.is_some()).then_some(machine))
}

/// What the cgroup of this process allows, version 2 and then 1.
fn limits() -> Value {
    let own =
        read("/proc/self/cgroup").and_then(|all| Some(all.lines().find_map(|l| l.strip_prefix("0::"))?.to_string()));
    let file = |name: &str| {
        let own = own.as_ref().and_then(|own| read(&format!("/sys/fs/cgroup{own}/{name}")));
        own.or_else(|| read(&format!("/sys/fs/cgroup/{name}")))
    };
    let number = |text: String| text.parse::<f64>().ok().filter(|n| *n > 0.0);
    let cpus = file("cpu.max").and_then(|max| {
        let (quota, period) = max.split_once(' ')?;
        Some(number(quota.into())? / number(period.into())?)
    });
    let old = || Some(file("cpu/cpu.cfs_quota_us").and_then(number)? / file("cpu/cpu.cfs_period_us").and_then(number)?);
    let ram = file("memory.max").or_else(|| file("memory/memory.limit_in_bytes")).and_then(number);
    // Version 1 says "none" with a number no machine has.
    json!({"cpus": cpus.or_else(old), "ram_mb": ram.filter(|ram| *ram < 1e15).map(|ram| ram as u64 / MB)})
}

pub fn tenth(n: f32) -> f64 {
    (f64::from(n) * 10.0).round() / 10.0
}

pub fn share(part: u64, whole: u64) -> Option<f64> {
    (whole > 0).then(|| tenth(part as f32 / whole as f32 * 100.0))
}

/// Without what is unknown.
pub fn tidy(value: Value) -> Value {
    match value {
        Value::Object(fields) => {
            let known = fields.into_iter().map(|(name, value)| (name, tidy(value)));
            known.filter(|(_, value)| !value.is_null() && *value != json!({}) && *value != json!("")).collect()
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(value: Value) -> Map<String, Value> {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn what_the_caller_says_goes_over_the_facts_and_stands_alone_without_them() {
        let facts = Facts {
            fixed: object(json!({"app": {"name": "exe", "env": "prod"}, "host": {"name": "h"}})),
            turn: AtomicU64::new(1),
            load: Mutex::new(json!({"cpu_pct": 1})),
        };
        let facts = Arc::new(facts);
        let (app, own) = (object(json!({"name": "shop", "version": "2"})), object(json!({"host": "mine", "shard": 7})));
        let read = |context: &mut Context| serde_json::from_str::<Value>(context.text()).unwrap();

        let mut whole = Context::new(Some(facts.clone()), app.clone(), own.clone());
        let app_now = json!({"name": "shop", "version": "2", "env": "prod"});
        let expected = |cpu: u32| json!({"app": app_now, "host": "mine", "shard": 7, "load": {"cpu_pct": cpu}});
        assert_eq!(read(&mut whole), expected(1));
        *lock(&facts.load) = json!({"cpu_pct": 2});
        facts.turn.fetch_add(1, Relaxed);
        assert_eq!(read(&mut whole), expected(2), "a new sample is in the next record");

        assert_eq!(read(&mut Context::new(None, app.clone(), own)), json!({"app": app, "host": "mine", "shard": 7}));
        assert_eq!(Context::new(None, Map::new(), Map::new()).text(), "{}");
    }

    #[test]
    fn what_is_unknown_is_left_out() {
        assert_eq!(tidy(json!({"a": null, "b": {"c": null}, "d": "", "e": 0, "f": []})), json!({"e": 0, "f": []}));
    }
}

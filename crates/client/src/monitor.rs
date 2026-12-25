//! One machine's vital signs as a record, for a table that watches servers.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use serde_json::{Value, json};
use sysinfo::{Components, CpuRefreshKind, Disks, Networks, ProcessRefreshKind, ProcessesToUpdate, System};

use crate::context::{share, tenth, tidy};

const MB: u64 = 1024 * 1024;
/// How many processes, interfaces and temperatures a record names.
const TOP: usize = 8;

/// ```no_run
/// # fn main() -> Result<(), space_station::Error> {
/// let client = space_station::SpaceClient::new("table-servers-0123456789abcdef0123456789abcdef")?;
/// let mut monitor = space_station::Monitor::new();
/// loop {
///     std::thread::sleep(std::time::Duration::from_secs(10));
///     client.record(monitor.read());
/// }
/// # }
/// ```
pub struct Monitor {
    system: System,
    disks: Disks,
    networks: Networks,
    sensors: Components,
    read_at: Instant,
}

impl Default for Monitor {
    fn default() -> Self {
        Self::new()
    }
}

impl Monitor {
    pub fn new() -> Monitor {
        let mut system = System::new();
        system.refresh_cpu_list(CpuRefreshKind::nothing());
        let (disks, networks) = (Disks::new_with_refreshed_list(), Networks::new_with_refreshed_list());
        let mut monitor = Monitor { system, disks, networks, sensors: Components::new(), read_at: Instant::now() };
        monitor.refresh();
        monitor
    }

    fn refresh(&mut self) {
        self.system.refresh_cpu_usage();
        self.system.refresh_memory();
        let kind = ProcessRefreshKind::nothing().with_cpu().with_memory().without_tasks();
        self.system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
        self.disks.refresh(true);
        self.networks.refresh(true);
        self.sensors.refresh(true);
    }

    /// Everything now, with usage and rates over the time since the last read, or since `new`.
    /// Processes go by name only, those of one name together, 100 `cpu_pct` being one core.
    pub fn read(&mut self) -> Value {
        self.refresh();
        let seconds = self.read_at.elapsed().as_secs_f64().max(0.001);
        self.read_at = Instant::now();
        let rate = |bytes: u64| (bytes as f64 / seconds) as u64;
        let (system, load) = (&self.system, System::load_average());

        let mut processes = BTreeMap::<String, (u64, f32, u64)>::new();
        for process in system.processes().values() {
            let all = processes.entry(process.name().to_string_lossy().into_owned()).or_default();
            *all = (all.0 + 1, all.1 + process.cpu_usage(), all.2 + process.memory());
        }
        let mut processes: Vec<_> = processes.into_iter().collect();
        let top = |processes: &[(String, (u64, f32, u64))]| -> Value {
            let named = processes.iter().take(TOP).map(|(name, (count, cpu, ram))| {
                json!({"name": name, "count": count, "cpu_pct": tenth(*cpu), "ram_mb": ram / MB})
            });
            named.collect()
        };
        processes.sort_by(|(_, a), (_, b)| b.1.total_cmp(&a.1));
        let by_cpu = top(&processes);
        processes.sort_by_key(|(_, all)| std::cmp::Reverse(all.2));
        let by_ram = top(&processes);

        // One disk is often mounted in many places, and in a container at single files.
        let mut seen = BTreeSet::new();
        let disks = self.disks.iter().filter(|disk| {
            let real = disk.total_space() > 0 && !disk.is_read_only() && disk.mount_point().is_dir();
            real && seen.insert((disk.name(), disk.total_space()))
        });
        let disks = disks.map(|disk| {
            let (total, free, io) = (disk.total_space(), disk.available_space(), disk.usage());
            json!({
                "mount": disk.mount_point().to_string_lossy(),
                "fs": disk.file_system().to_string_lossy(),
                "total_mb": total / MB,
                "free_mb": free / MB,
                "used_pct": share(total - free.min(total), total),
                "read_bytes_s": rate(io.read_bytes),
                "write_bytes_s": rate(io.written_bytes),
            })
        });

        let mut networks: Vec<_> = self.networks.iter().filter(|(name, _)| !name.starts_with("lo")).collect();
        networks.sort_by_key(|(_, net)| std::cmp::Reverse(net.total_received() + net.total_transmitted()));
        let networks = networks.into_iter().take(TOP).filter(|(_, net)| net.total_received() > 0).map(|(name, net)| {
            json!({
                "name": name,
                "rx_bytes_s": rate(net.received()),
                "tx_bytes_s": rate(net.transmitted()),
                "errors": net.errors_on_received() + net.errors_on_transmitted(),
            })
        });

        let mut heat: Vec<_> = self.sensors.iter().filter_map(|c| Some((c.label(), c.temperature()?))).collect();
        heat.sort_by(|a, b| b.1.total_cmp(&a.1));
        let heat = heat.iter().take(TOP).map(|(label, degrees)| json!({"label": label, "celsius": tenth(*degrees)}));

        let of_load = |load: f64| tenth(load as f32);
        let cores = system.cpus().iter().map(|cpu| tenth(cpu.cpu_usage()));
        let of = |used: u64, total: u64| json!({"used_mb": used / MB, "total_mb": total / MB, "used_pct": share(used, total)});
        tidy(json!({
            "cpu": {"pct": tenth(system.global_cpu_usage()), "cores_pct": cores.collect::<Vec<_>>()},
            "memory": of(system.used_memory(), system.total_memory()),
            "swap": of(system.used_swap(), system.total_swap()),
            "load": cfg!(unix).then(|| json!({"one": of_load(load.one), "five": of_load(load.five), "fifteen": of_load(load.fifteen)})),
            "uptime_s": System::uptime(),
            "disks": disks.collect::<Vec<_>>(),
            "network": networks.collect::<Vec<_>>(),
            "processes": {"count": system.processes().len(), "by_cpu": by_cpu, "by_ram": by_ram},
            "temperatures": heat.collect::<Vec<_>>(),
        }))
    }
}

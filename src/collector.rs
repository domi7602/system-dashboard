use std::collections::{HashMap, HashSet};
#[cfg(target_os = "linux")]
use std::fs;
#[cfg(target_os = "linux")]
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use sysinfo::{Components, Disks, Networks, ProcessRefreshKind, ProcessesToUpdate, System};

use crate::history::{accept_history_sample, History, HistoryPoint};
use crate::model::{
    vram_percent, DiskInfo, GpuInfo, ProcessData, ProcessInfo, Snapshot, TemperatureInfo,
    VramProcessInfo,
};

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use windows::WindowsSystem;

#[derive(Clone, Copy, PartialEq)]
struct Schedule {
    processes: ProcessData,
    interval: Duration,
    paused: bool,
}

struct Feed {
    schedule: Schedule,
    running: bool,
    minimized: bool,
    resumed_at: Option<Instant>,
    latest: Option<Snapshot>,
    history: History,
}

pub struct CollectorHandle {
    feed: Arc<Mutex<Feed>>,
    worker: thread::Thread,
}

impl CollectorHandle {
    pub fn start(ctx: egui::Context, secs: f32, processes: ProcessData) -> Self {
        let feed = Arc::new(Mutex::new(Feed {
            schedule: Schedule {
                processes,
                interval: Duration::from_secs_f32(secs),
                paused: false,
            },
            running: true,
            minimized: false,
            resumed_at: None,
            latest: None,
            history: History::default(),
        }));
        let shared = Arc::clone(&feed);
        let join = thread::spawn(move || {
            let mut collector = Collector::new(processes);
            let mut next = Instant::now() + Duration::from_millis(210);
            let mut previous = None;
            loop {
                let schedule = {
                    let state = shared.lock().unwrap();
                    if !state.running {
                        break;
                    }
                    state.schedule
                };
                if schedule.paused {
                    previous = Some(schedule);
                    thread::park();
                    continue;
                }
                // Ein Tabwechsel weckt auch das Eco-Profil direkt. CPU-Deltas brauchen
                // trotzdem einen Mindestabstand zwischen den Messungen.
                if previous.is_some_and(|s| s != schedule) {
                    next = collector.last_time + Duration::from_millis(210);
                }
                previous = Some(schedule);
                if Instant::now() < next {
                    thread::park_timeout(next.saturating_duration_since(Instant::now()));
                    continue;
                }
                next = Instant::now() + schedule.interval;
                let interest = if shared.lock().unwrap().latest.is_some() {
                    // Wenn der Compositor keine Frames zulässt, genügen die Systemdaten.
                    ProcessData::None
                } else {
                    schedule.processes
                };
                let snap = collector.collect(interest);
                let mut state = shared.lock().unwrap();
                if state.schedule.paused {
                    continue;
                }
                let Some(gap) = accept_history_sample(&mut state.resumed_at, snap.measured_at)
                else {
                    continue;
                };
                // Der Verlauf läuft weiter, selbst wenn Wayland keine Frames anfordert.
                let gpu = snap.gpu.as_ref();
                state.history.push(
                    snap.measured_at,
                    [
                        Some(snap.cpu_total.clamp(0.0, 100.0)),
                        Some(snap.ram_percent.clamp(0.0, 100.0)),
                        gpu.and_then(|g| g.utilization).map(|v| v.clamp(0.0, 100.0)),
                        gpu.and_then(|g| vram_percent(g.vram_used, g.vram_total)),
                        Some(snap.net_down.max(0.0) as f32),
                        Some(snap.net_up.max(0.0) as f32),
                    ],
                    gap,
                );
                state.latest = Some(snap);
                let repaint = !state.minimized;
                drop(state);
                if repaint {
                    ctx.request_repaint();
                }
            }
        });
        Self {
            feed,
            worker: join.thread().clone(),
        }
    }

    pub fn take_latest(&self) -> Option<Snapshot> {
        self.feed.lock().unwrap().latest.take()
    }

    pub fn series(&self, metric: usize, minutes: u64) -> Vec<HistoryPoint> {
        self.feed.lock().unwrap().history.series(metric, minutes)
    }

    pub fn configure(&self, secs: f32, processes: ProcessData, paused: bool, minimized: bool) {
        let mut state = self.feed.lock().unwrap();
        state.minimized = minimized;
        let schedule = Schedule {
            interval: Duration::from_secs_f32(secs),
            processes,
            paused,
        };
        if state.schedule != schedule {
            if state.schedule.paused && !paused {
                state.resumed_at = Some(Instant::now());
                state.latest = None;
            }
            state.schedule = schedule;
            self.worker.unpark();
        }
    }
}

impl Drop for CollectorHandle {
    fn drop(&mut self) {
        self.feed.lock().unwrap().running = false;
        self.worker.unpark();
    }
}

#[derive(Default)]
struct NvidiaQueryState {
    disabled: bool,
}

impl NvidiaQueryState {
    fn observe_telemetry<T>(&mut self, result: std::io::Result<Option<T>>) -> Option<T> {
        if result
            .as_ref()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            self.disabled = true;
        }
        result.ok().flatten()
    }

    fn can_query(&self) -> bool {
        !self.disabled
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GpuSource {
    #[cfg(any(target_os = "linux", test))]
    Drm,
    Nvidia,
    #[cfg(target_os = "windows")]
    WindowsDxgi,
}

struct GpuReading {
    source: GpuSource,
    info: GpuInfo,
    process_capacity: Option<u64>,
}

fn process_capacity(gpu: Option<(GpuSource, Option<u64>)>, source: GpuSource) -> Option<u64> {
    gpu.filter(|(gpu_source, _)| *gpu_source == source)
        .and_then(|(_, capacity)| capacity)
}

struct Collector {
    sys: System,
    disks: Disks,
    networks: Networks,
    components: Components,
    last_time: Instant,
    #[cfg(target_os = "linux")]
    last_disk_sectors: Option<(u64, u64)>,
    #[cfg(target_os = "linux")]
    gpu_name_cache: HashMap<PathBuf, String>,
    cpu_model_cache: String,
    nvidia: NvidiaQueryState,
    #[cfg(target_os = "windows")]
    windows: WindowsSystem,
}

impl Collector {
    fn new(interest: ProcessData) -> Self {
        let mut sys = System::new();
        sys.refresh_cpu_usage();
        if interest == ProcessData::CpuRam {
            refresh_processes(&mut sys);
        }
        let disks = Disks::new_with_refreshed_list();
        let networks = Networks::new_with_refreshed_list();
        let components = Components::new_with_refreshed_list();
        let cpu_model_cache = read_cpu_model_short(&sys);

        Self {
            sys,
            disks,
            networks,
            components,
            last_time: Instant::now(),
            #[cfg(target_os = "linux")]
            last_disk_sectors: read_proc_disk_sectors(),
            #[cfg(target_os = "linux")]
            gpu_name_cache: HashMap::new(),
            cpu_model_cache,
            nvidia: NvidiaQueryState::default(),
            #[cfg(target_os = "windows")]
            windows: WindowsSystem::new(),
        }
    }

    fn collect(&mut self, interest: ProcessData) -> Snapshot {
        let now = Instant::now();
        let dt = now.duration_since(self.last_time).as_secs_f64().max(0.05);
        self.last_time = now;

        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();
        if interest == ProcessData::CpuRam {
            refresh_processes(&mut self.sys);
        }
        self.disks.refresh(true);
        self.networks.refresh(true);
        self.components.refresh(true);

        let cpu_total = self.sys.global_cpu_usage();
        let cpu_per_core: Vec<f32> = self.sys.cpus().iter().map(|c| c.cpu_usage()).collect();

        let ram_total = self.sys.total_memory();
        let ram_used = self.sys.used_memory();
        let ram_available = self.sys.available_memory();
        let ram_percent = if ram_total > 0 {
            (ram_used as f64 / ram_total as f64 * 100.0) as f32
        } else {
            0.0
        };

        let swap_total = self.sys.total_swap();
        let swap_used = self.sys.used_swap();
        let swap_percent = if swap_total > 0 {
            (swap_used as f64 / swap_total as f64 * 100.0) as f32
        } else {
            0.0
        };

        let disks = read_disks(&self.disks);
        let (disk_read_rate, disk_write_rate) = self.compute_disk_io_rates(dt);

        let (mut net_down_bytes, mut net_up_bytes, mut net_total_down, mut net_total_up) =
            (0u64, 0u64, 0u64, 0u64);
        for (_name, data) in &self.networks {
            net_down_bytes += data.received();
            net_up_bytes += data.transmitted();
            net_total_down += data.total_received();
            net_total_up += data.total_transmitted();
        }
        let net_down = net_down_bytes as f64 / dt;
        let net_up = net_up_bytes as f64 / dt;

        let gpu = self.read_gpu();
        let mut temperatures = read_temperatures(&self.components);
        #[cfg(target_os = "windows")]
        temperatures.extend(self.windows.read_thermal_zones());
        temperatures.sort_by_key(|t| {
            (
                match t.name.as_str() {
                    "CPU" => 0,
                    "GPU" => 1,
                    "NVMe" => 2,
                    _ => 5,
                },
                !matches!(t.label.as_str(), "Tctl" | "Package id 0" | "Edge"),
                t.label.clone(),
            )
        });

        let mut processes = Vec::new();
        let mut vram_processes = Vec::new();
        let mut vram_process_capacity = None;
        match interest {
            ProcessData::CpuRam => {
                let num_cpus = self.sys.cpus().len().max(1) as f32;
                processes = self
                    .sys
                    .processes()
                    .iter()
                    .filter(|(_, process)| {
                        process.thread_kind() != Some(sysinfo::ThreadKind::Userland)
                    })
                    .map(|(pid, process)| {
                        let memory_bytes = process.memory();
                        ProcessInfo {
                            pid: pid.as_u32(),
                            name: process_display_name(&self.sys, pid, process),
                            cpu_percent: (process.cpu_usage() / num_cpus).clamp(0.0, 100.0),
                            memory_percent: 100.0 * memory_bytes as f32 / ram_total.max(1) as f32,
                            memory_bytes,
                        }
                    })
                    .collect();
            }
            ProcessData::Vram => {
                let (list, source) = self.read_vram_processes(gpu.as_ref().map(|g| g.source));
                vram_processes = list;
                vram_process_capacity =
                    process_capacity(gpu.as_ref().map(|g| (g.source, g.process_capacity)), source);
            }
            ProcessData::None => {}
        }

        Snapshot {
            process_data: interest,
            measured_at: now,
            cpu_total,
            cpu_per_core,
            cpu_model: self.cpu_model_cache.clone(),
            ram_percent,
            ram_used,
            ram_total,
            ram_available,
            swap_percent,
            swap_used,
            swap_total,
            disks,
            disk_read_rate,
            disk_write_rate,
            gpu: gpu.map(|g| g.info),
            temperatures,
            net_down,
            net_up,
            net_total_down,
            net_total_up,
            processes,
            vram_processes,
            vram_process_capacity,
            uptime: System::uptime(),
        }
    }

    #[cfg(target_os = "linux")]
    fn compute_disk_io_rates(&mut self, dt: f64) -> (f64, f64) {
        let current = read_proc_disk_sectors();
        let rates = match (self.last_disk_sectors, current) {
            (Some((prev_r, prev_w)), Some((cur_r, cur_w))) => {
                let dr = cur_r.saturating_sub(prev_r) as f64 * 512.0 / dt;
                let dw = cur_w.saturating_sub(prev_w) as f64 * 512.0 / dt;
                (dr, dw)
            }
            _ => (0.0, 0.0),
        };
        self.last_disk_sectors = current;
        rates
    }

    #[cfg(target_os = "windows")]
    fn compute_disk_io_rates(&self, dt: f64) -> (f64, f64) {
        let mut seen = HashSet::new();
        let mut read_bytes = 0u64;
        let mut written_bytes = 0u64;
        for disk in &self.disks {
            let usage = disk.usage();
            // sysinfo kann ein Volume an mehreren Mountpunkten listen.
            let key = windows::volume_key(disk.mount_point())
                .unwrap_or_else(|| disk.mount_point().to_string_lossy().into_owned());
            if !seen.insert(key) {
                continue;
            }
            read_bytes = read_bytes.saturating_add(usage.read_bytes);
            written_bytes = written_bytes.saturating_add(usage.written_bytes);
        }
        (read_bytes as f64 / dt, written_bytes as f64 / dt)
    }

    fn read_gpu(&mut self) -> Option<GpuReading> {
        if self.nvidia.can_query() {
            if let Some(gpu) = self.nvidia.observe_telemetry(read_nvidia_gpu()) {
                return Some(gpu);
            }
        }
        #[cfg(target_os = "linux")]
        {
            self.read_drm_gpu(Path::new("/sys/class/drm"))
        }
        #[cfg(target_os = "windows")]
        {
            self.windows.read_gpu()
        }
    }

    #[cfg(target_os = "linux")]
    fn read_drm_gpu(&mut self, drm_root: &Path) -> Option<GpuReading> {
        let entries = fs::read_dir(drm_root).ok()?;
        let mut candidates: Vec<(u64, u32, PathBuf)> = Vec::new();

        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if let Some(rest) = name_str.strip_prefix("card") {
                if let Ok(card_idx) = rest.parse::<u32>() {
                    let dev_path = entry.path().join("device");
                    if let Some(total) = read_sysfs_number(&dev_path.join("mem_info_vram_total")) {
                        if total > 0.0 {
                            candidates.push((total as u64, card_idx, dev_path));
                        }
                    }
                }
            }
        }

        // Dedizierte GPU mit größtem VRAM bevorzugen; bei Gleichstand niedrigster Card-Index.
        candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

        let single_gpu = candidates.len() == 1;
        let (vram_total, _card_idx, device_path) = candidates.into_iter().next()?;
        let vram_used = read_sysfs_number(&device_path.join("mem_info_vram_used"))
            .filter(|n| n.is_finite() && *n >= 0.0)
            .map(|n| n as u64);
        let utilization = read_sysfs_number(&device_path.join("gpu_busy_percent"))
            .filter(|n| n.is_finite() && *n >= 0.0)
            .map(|n| n as f32)
            .filter(|n| n.is_finite());
        let temperature = read_sysfs_number(&device_path.join("temp1_input"))
            .or_else(|| read_hwmon_number(&device_path, "temp1_input"))
            .map(|v| (v / 1000.0) as f32);

        let vendor = fs::read_to_string(device_path.join("vendor"))
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        let name = self.resolve_drm_gpu_name(&device_path, &vendor);

        let core_clock_mhz = read_active_clock(&device_path.join("pp_dpm_sclk"))
            .or_else(|| read_hwmon_number(&device_path, "freq1_input").map(|v| v / 1_000_000.0))
            .map(|v| v as f32);
        let memory_clock_mhz = read_active_clock(&device_path.join("pp_dpm_mclk"))
            .or_else(|| read_hwmon_number(&device_path, "freq2_input").map(|v| v / 1_000_000.0))
            .map(|v| v as f32);
        let power_watts =
            read_hwmon_number(&device_path, "power1_average").map(|v| (v / 1_000_000.0) as f32);
        let fan_rpm = read_hwmon_number(&device_path, "fan1_input").map(|v| v as f32);
        let voltage_mv = read_hwmon_number(&device_path, "in0_input").map(|v| v as f32);

        Some(GpuReading {
            source: GpuSource::Drm,
            process_capacity: (single_gpu && vendor == "0x1002").then_some(vram_total),
            info: GpuInfo {
                name,
                vram_total,
                vram_used,
                utilization,
                temperature,
                core_clock_mhz,
                memory_clock_mhz,
                power_watts,
                fan_rpm,
                voltage_mv,
            },
        })
    }

    #[cfg(target_os = "linux")]
    fn resolve_drm_gpu_name(&mut self, device_path: &Path, vendor: &str) -> String {
        if let Some(cached) = self.gpu_name_cache.get(device_path) {
            return cached.clone();
        }

        for filename in ["product_name", "marketing_name"] {
            if let Ok(text) = fs::read_to_string(device_path.join(filename)) {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    self.gpu_name_cache
                        .insert(device_path.to_path_buf(), trimmed.to_string());
                    return trimmed.to_string();
                }
            }
        }

        let mut pci_slot = String::new();
        if let Ok(uevent) = fs::read_to_string(device_path.join("uevent")) {
            for line in uevent.lines() {
                if let Some(val) = line.strip_prefix("PCI_SLOT_NAME=") {
                    pci_slot = val.trim().to_string();
                    break;
                }
            }
        }

        let mut name: Option<String> = None;
        if !pci_slot.is_empty() {
            if let Ok(out) = Command::new("lspci").args(["-s", &pci_slot]).output() {
                if out.status.success() {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    if let Some(line) = stdout.lines().next() {
                        if let Some((_, desc_raw)) = line.split_once(": ") {
                            let mut desc = desc_raw.trim().to_string();
                            if let Some(idx) = desc.rfind("(rev ") {
                                if desc.ends_with(')') {
                                    desc = desc[..idx].trim().to_string();
                                }
                            }
                            desc = desc.replace("Advanced Micro Devices, Inc. [AMD/ATI] ", "AMD ");
                            if !desc.is_empty() && !desc.contains("Device ") {
                                name = Some(desc);
                            }
                        }
                    }
                }
            }
        }

        if name.is_none() && vendor == "0x1002" {
            if let Ok(out) = Command::new("glxinfo").arg("-B").output() {
                if out.status.success() {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    for line in stdout.lines() {
                        let trimmed = line.trim();
                        if let Some(raw) = trimmed.strip_prefix("Device:") {
                            let raw = raw.trim();
                            let gfx_tag = raw
                                .split(|c: char| !c.is_alphanumeric())
                                .find(|tok| tok.to_lowercase().starts_with("gfx"));
                            let base = raw.split('(').next().unwrap_or(raw).trim();
                            if !base.is_empty() {
                                name = Some(match gfx_tag {
                                    Some(gfx) => format!("{base} ({gfx})"),
                                    None => base.to_string(),
                                });
                                break;
                            }
                        }
                    }
                }
            }
        }

        let resolved = name.unwrap_or_else(|| match vendor {
            "0x1002" => "AMD Radeon GPU".to_string(),
            "0x10de" => "NVIDIA GPU".to_string(),
            "0x8086" => "Intel GPU".to_string(),
            _ => "Linux GPU".to_string(),
        });

        self.gpu_name_cache
            .insert(device_path.to_path_buf(), resolved.clone());
        resolved
    }

    fn read_vram_processes(
        &self,
        displayed_source: Option<GpuSource>,
    ) -> (Vec<VramProcessInfo>, GpuSource) {
        if self.nvidia.can_query() {
            if let Some(list) = read_nvidia_vram_processes() {
                if !list.is_empty() || displayed_source == Some(GpuSource::Nvidia) {
                    return (list, GpuSource::Nvidia);
                }
            }
        }
        #[cfg(target_os = "linux")]
        {
            (read_amd_vram_fdinfo(Path::new("/proc")), GpuSource::Drm)
        }
        #[cfg(target_os = "windows")]
        {
            (Vec::new(), GpuSource::WindowsDxgi)
        }
    }
}

fn refresh_processes(sys: &mut System) {
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_cpu()
            .with_memory(),
    );
}

#[cfg(target_os = "linux")]
fn process_display_name(_sys: &System, pid: &sysinfo::Pid, process: &sysinfo::Process) -> String {
    if process.name().len() >= 15 {
        resolve_proc_name(&Path::new("/proc").join(pid.to_string()))
    } else {
        process.name().to_string_lossy().into_owned()
    }
}

#[cfg(target_os = "windows")]
fn process_display_name(_sys: &System, _pid: &sysinfo::Pid, process: &sysinfo::Process) -> String {
    process
        .exe()
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| process.name().to_string_lossy().into_owned())
}

fn read_cpu_model_short(sys: &System) -> String {
    #[cfg(target_os = "linux")]
    if let Ok(cpuinfo) = fs::read_to_string("/proc/cpuinfo") {
        for line in cpuinfo.lines() {
            if line.to_lowercase().starts_with("model name") {
                if let Some((_, val)) = line.split_once(':') {
                    return val
                        .replace("(R)", "")
                        .replace("(TM)", "")
                        .replace("CPU", "")
                        .trim()
                        .to_string();
                }
            }
        }
    }
    sys.cpus()
        .first()
        .map(|c| c.brand().trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "CPU".to_string())
}

fn read_disks(disks: &Disks) -> Vec<DiskInfo> {
    #[cfg(target_os = "linux")]
    let ignored = ["tmpfs", "devtmpfs", "squashfs", "proc", "sysfs", "cgroup2"];
    #[cfg(target_os = "windows")]
    let ignored: [&str; 0] = [];
    let mut seen_devices: HashSet<String> = HashSet::new();
    let mut list: Vec<DiskInfo> = Vec::new();

    for disk in disks {
        let fstype = disk.file_system().to_string_lossy().into_owned();
        let mount = disk.mount_point().to_string_lossy().into_owned();
        #[cfg(target_os = "windows")]
        let mount = if mount.len() > 3 {
            mount.trim_end_matches('\\').to_string()
        } else {
            mount
        };
        let device = disk.name().to_string_lossy().into_owned();
        #[cfg(target_os = "windows")]
        let device = if device.is_empty() {
            mount.clone()
        } else {
            device
        };

        if ignored.contains(&fstype.as_str()) || mount.starts_with("/boot") {
            continue;
        }
        #[cfg(target_os = "windows")]
        if mount.is_empty() {
            continue;
        }
        let key = {
            #[cfg(target_os = "windows")]
            {
                mount.clone()
            }
            #[cfg(target_os = "linux")]
            {
                device.clone()
            }
        };
        if !seen_devices.insert(key) {
            continue;
        }
        let total = disk.total_space();
        if total == 0 {
            continue;
        }
        let available = disk.available_space();
        let used = total.saturating_sub(available);
        let percent = (used as f64 / total as f64 * 100.0) as f32;

        list.push(DiskInfo {
            mountpoint: mount,
            device,
            fstype,
            total,
            used,
            percent,
        });
    }

    list.sort_by(|a, b| {
        let rank = |disk: &DiskInfo| {
            #[cfg(target_os = "windows")]
            {
                std::env::var("SystemDrive")
                    .map(|drive| !disk.mountpoint.eq_ignore_ascii_case(&drive))
                    .unwrap_or(false)
            }
            #[cfg(target_os = "linux")]
            {
                disk.mountpoint != "/"
            }
        };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.mountpoint.cmp(&b.mountpoint))
    });
    list
}

#[cfg(target_os = "linux")]
#[cfg(target_os = "linux")]
fn read_proc_disk_sectors() -> Option<(u64, u64)> {
    let text = fs::read_to_string("/proc/diskstats").ok()?;
    let mut read_sectors: u64 = 0;
    let mut write_sectors: u64 = 0;

    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 14 {
            continue;
        }
        let dev = parts[2];
        // Nur ganze Block-Devices (nvme0n1, sda, vda), keine loop/ram/Partitionen doppelt zählen
        if dev.starts_with("loop") || dev.starts_with("ram") {
            continue;
        }
        let is_whole_disk = if dev.starts_with("nvme") || dev.starts_with("mmcblk") {
            !dev.contains('p')
                || dev
                    .rsplit_once('p')
                    .map(|(_, suffix)| !suffix.chars().all(|c| c.is_ascii_digit()))
                    .unwrap_or(true)
        } else {
            !dev.chars()
                .last()
                .map(|c| c.is_ascii_digit())
                .unwrap_or(false)
        };
        if !is_whole_disk {
            continue;
        }
        if let (Ok(r), Ok(w)) = (parts[5].parse::<u64>(), parts[9].parse::<u64>()) {
            read_sectors = read_sectors.saturating_add(r);
            write_sectors = write_sectors.saturating_add(w);
        }
    }
    Some((read_sectors, write_sectors))
}

#[cfg(target_os = "linux")]
fn read_sysfs_number(path: &Path) -> Option<f64> {
    fs::read_to_string(path).ok()?.trim().parse::<f64>().ok()
}

#[cfg(target_os = "linux")]
fn read_hwmon_number(device_path: &Path, filename: &str) -> Option<f64> {
    let hwmon_dir = device_path.join("hwmon");
    let mut entries: Vec<PathBuf> = fs::read_dir(hwmon_dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    for dir in entries {
        if let Some(val) = read_sysfs_number(&dir.join(filename)) {
            return Some(val);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn read_active_clock(path: &Path) -> Option<f64> {
    let text = fs::read_to_string(path).ok()?;
    for line in text.lines() {
        if !line.contains('*') {
            continue;
        }
        for token in line.split_whitespace() {
            let trimmed = token.trim_end_matches("Mhz").trim_end_matches("MHz");
            if trimmed.len() < token.len() {
                if let Ok(val) = trimmed.parse::<f64>() {
                    return Some(val);
                }
            }
        }
    }
    None
}

fn read_nvidia_gpu() -> std::io::Result<Option<GpuReading>> {
    let out = Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,memory.total,memory.used,utilization.gpu,temperature.gpu,clocks.gr,clocks.mem,power.draw",
            "--format=csv,noheader,nounits",
        ])
        .output()?;
    if !out.status.success() {
        return Ok(None);
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut rows = stdout.lines().filter(|line| !line.trim().is_empty());
    let single_gpu = rows.clone().count() == 1;
    Ok(rows.find_map(parse_nvidia_gpu_line).map(|info| GpuReading {
        source: GpuSource::Nvidia,
        process_capacity: (single_gpu && info.vram_total > 0).then_some(info.vram_total),
        info,
    }))
}

fn parse_nvidia_gpu_line(line: &str) -> Option<GpuInfo> {
    let parts: Vec<_> = line.split(',').map(str::trim).collect();
    if parts.len() < 5 || parts[0].is_empty() {
        return None;
    }
    let mib = |i: usize| parts[i].parse::<u64>().ok()?.checked_mul(1024 * 1024);
    let finite = |i: usize| {
        parts
            .get(i)
            .and_then(|s| parse_optional_f32(s))
            .filter(|n| n.is_finite())
    };
    let gpu = GpuInfo {
        name: parts[0].to_owned(),
        vram_total: mib(1).unwrap_or(0), // intern: 0 = keine positive Kapazität
        vram_used: mib(2),
        utilization: finite(3).filter(|n| *n >= 0.0),
        temperature: finite(4),
        core_clock_mhz: finite(5),
        memory_clock_mhz: finite(6),
        power_watts: finite(7),
        fan_rpm: None,
        voltage_mv: None,
    };
    (gpu.vram_total > 0
        || gpu.vram_used.is_some()
        || gpu.utilization.is_some()
        || gpu.temperature.is_some()
        || gpu.core_clock_mhz.is_some()
        || gpu.memory_clock_mhz.is_some()
        || gpu.power_watts.is_some())
    .then_some(gpu)
}

fn read_nvidia_vram_processes() -> Option<Vec<VramProcessInfo>> {
    let out = Command::new("nvidia-smi")
        .args([
            "--query-compute-apps=pid,used_memory",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut usage: HashMap<u32, u64> = HashMap::new();
    for line in stdout.lines() {
        let parts: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
        if parts.len() >= 2 {
            if let (Ok(pid), Ok(mib)) = (parts[0].parse::<u32>(), parts[1].parse::<u64>()) {
                *usage.entry(pid).or_default() += mib * 1024 * 1024;
            }
        }
    }
    let mut list: Vec<VramProcessInfo> = usage
        .into_iter()
        .map(|(pid, vram_used)| {
            let name = process_name_by_pid(pid);
            VramProcessInfo {
                pid,
                name,
                vram_used,
            }
        })
        .collect();
    list.sort_by(|a, b| {
        b.vram_used
            .cmp(&a.vram_used)
            .then_with(|| a.pid.cmp(&b.pid))
    });
    Some(list)
}

#[cfg(any(target_os = "linux", test))]
fn drm_bytes(raw: &str) -> Option<u64> {
    let mut fields = raw.split_whitespace();
    let amount = fields.next()?.parse::<u64>().ok()?;
    let unit = match fields.next().unwrap_or("B").to_ascii_lowercase().as_str() {
        "b" => 1,
        "kb" => 1000,
        "kib" => 1024,
        "mb" => 1_000_000,
        "mib" => 1024 * 1024,
        "gb" => 1_000_000_000,
        "gib" => 1024 * 1024 * 1024,
        _ => return None,
    };
    Some(amount.saturating_mul(unit))
}

#[cfg(any(target_os = "linux", test))]
pub fn parse_fdinfo_vram_bytes(text: &str) -> (Option<String>, u64) {
    let mut allocated = None;
    let mut legacy = None;
    let mut client = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match key.trim() {
            "drm-total-vram" => allocated = drm_bytes(value),
            "drm-memory-vram" => legacy = drm_bytes(value),
            "drm-client-id" if !value.trim().is_empty() => client = Some(value.trim().to_owned()),
            _ => {}
        }
    }
    // Zugeordneter Speicher pro Client. Der ältere AMD-Zähler kann bei
    // Speicherverlagerungen sogar größer als die gesamte Karte werden.
    (client, allocated.or(legacy).unwrap_or_default())
}

#[cfg(target_os = "linux")]
pub fn read_amd_vram_fdinfo(proc_root: &Path) -> Vec<VramProcessInfo> {
    let mut usage: HashMap<u32, u64> = HashMap::new();
    let entries = match fs::read_dir(proc_root) {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };

    for entry in entries.flatten() {
        let name = entry.file_name();
        let pid_str = name.to_string_lossy();
        let pid = match pid_str.parse::<u32>() {
            Ok(p) => p,
            Err(_) => continue,
        };
        let fdinfo_dir = entry.path().join("fdinfo");
        let fds = match fs::read_dir(&fdinfo_dir) {
            Ok(d) => d,
            Err(_) => continue,
        };

        let mut seen_clients: HashSet<String> = HashSet::new();
        let mut total_bytes: u64 = 0;

        let fd_dir = entry.path().join("fd");
        for fd in fds.flatten() {
            // Der Inhalt fremder Pipes, Sockets und Dateien ist für DRM irrelevant.
            if let Ok(target) = fs::read_link(fd_dir.join(fd.file_name())) {
                if !target.starts_with("/dev/dri") {
                    continue;
                }
            }
            let Ok(text) = fs::read_to_string(fd.path()) else {
                continue;
            };
            if !text.contains("drm-memory-vram:") && !text.contains("drm-total-vram:") {
                continue;
            }
            let (client_id, vram_bytes) = parse_fdinfo_vram_bytes(&text);
            if let Some(cid) = client_id {
                if !seen_clients.insert(cid) {
                    continue;
                }
            }
            total_bytes = total_bytes.saturating_add(vram_bytes);
        }

        if total_bytes > 0 {
            usage.insert(pid, total_bytes);
        }
    }

    let mut list: Vec<VramProcessInfo> = usage
        .into_iter()
        .map(|(pid, vram_used)| {
            let proc_dir = proc_root.join(pid.to_string());
            let name = resolve_proc_name(&proc_dir);
            VramProcessInfo {
                pid,
                name,
                vram_used,
            }
        })
        .collect();
    list.sort_by(|a, b| {
        b.vram_used
            .cmp(&a.vram_used)
            .then_with(|| a.pid.cmp(&b.pid))
    });
    list
}

#[cfg(target_os = "linux")]
pub fn resolve_proc_name(proc_dir: &Path) -> String {
    let comm = fs::read_to_string(proc_dir.join("comm"))
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty());

    let Some(comm) = comm else {
        return "Unbekannt".to_string();
    };

    if comm.len() >= 15 {
        if let Some(full) = fs::read_link(proc_dir.join("exe"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .filter(|n| n.starts_with(&comm) && n.len() <= 64)
        {
            return full;
        }
        if let Ok(bytes) = fs::read(proc_dir.join("cmdline")) {
            if let Some(argv0) = bytes.split(|&b| b == 0).next().filter(|s| !s.is_empty()) {
                let argv0_str = String::from_utf8_lossy(argv0);
                let base = Path::new(argv0_str.as_ref())
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if base.starts_with(&comm) && base.len() <= 64 {
                    return base;
                }
            }
        }
    }

    comm
}

#[cfg(target_os = "linux")]
fn process_name_by_pid(pid: u32) -> String {
    resolve_proc_name(&Path::new("/proc").join(pid.to_string()))
}

#[cfg(target_os = "windows")]
fn process_name_by_pid(pid: u32) -> String {
    windows::process_name(pid)
}

pub fn normalize_sensor_label(raw_label: &str) -> Option<(String, String)> {
    let trimmed = raw_label.trim();
    if trimmed.is_empty() {
        return None;
    }

    let (sensor_name, raw_sub) = if let Some((prefix, rest)) = trimmed.split_once(' ') {
        (prefix, rest.trim())
    } else {
        (trimmed, "")
    };

    let format_gpu_sub = |sub: &str| -> String {
        match sub.to_lowercase().as_str() {
            "edge" => "Edge".to_string(),
            "junction" => "Junction".to_string(),
            "mem" => "VRAM".to_string(),
            "" => String::new(),
            _ => sub.to_string(),
        }
    };

    // sysinfo übergibt je nach hwmon-Treiber nur das Label ohne Chipnamen.
    if matches!(trimmed, "Tctl" | "Tdie")
        || trimmed.starts_with("Package id ")
        || trimmed.starts_with("Tccd")
        || trimmed.starts_with("Core ")
    {
        return Some(("CPU".to_string(), trimmed.to_string()));
    }
    if trimmed == "Composite" {
        return Some(("NVMe".to_owned(), trimmed.to_owned()));
    }
    if trimmed.contains("k10temp") || trimmed.contains("coretemp") {
        if !trimmed.contains("Tctl")
            && !trimmed.contains("Package id 0")
            && !trimmed.contains("Core 0")
        {
            return None;
        }
        return Some(("CPU".to_string(), raw_sub.to_string()));
    }

    if trimmed.contains("amdgpu") {
        return Some(("GPU".to_string(), format_gpu_sub(raw_sub)));
    }

    if matches!(trimmed.to_lowercase().as_str(), "edge" | "junction" | "mem") {
        return Some(("GPU".to_string(), format_gpu_sub(trimmed)));
    }

    if trimmed.contains("nvme") {
        if !trimmed.contains("Composite") && trimmed != "nvme" {
            return None;
        }
        return Some(("NVMe".to_string(), raw_sub.to_string()));
    }

    let sub = if raw_sub.eq_ignore_ascii_case(sensor_name) {
        String::new()
    } else {
        raw_sub.to_string()
    };
    Some((sensor_name.to_string(), sub))
}

fn read_temperatures(components: &Components) -> Vec<TemperatureInfo> {
    let mut temps: Vec<TemperatureInfo> = Vec::new();
    for comp in components {
        let Some(current) = comp.temperature() else {
            continue;
        };
        if !(-20.0..=150.0).contains(&current) {
            continue;
        }
        let Some((display, label)) = normalize_sensor_label(comp.label()) else {
            continue;
        };

        temps.push(TemperatureInfo {
            name: display,
            label,
            current,
        });
    }

    temps.sort_by_key(|t| {
        (
            match t.name.as_str() {
                "CPU" => 0,
                "GPU" => 1,
                "NVMe" => 2,
                _ => 5,
            },
            !matches!(t.label.as_str(), "Tctl" | "Package id 0" | "Edge"),
            t.label.clone(),
        )
    });
    temps
}

fn parse_optional_f32(value: &str) -> Option<f32> {
    let cleaned = value.trim();
    if cleaned.is_empty()
        || cleaned.eq_ignore_ascii_case("N/A")
        || cleaned.eq_ignore_ascii_case("[N/A]")
        || cleaned.eq_ignore_ascii_case("NOT SUPPORTED")
        || cleaned.eq_ignore_ascii_case("[NOT SUPPORTED]")
    {
        return None;
    }
    cleaned.parse::<f32>().ok()
}

#[derive(Clone, Debug)]
pub struct ProcessDetails {
    pub cmdline: String,
    pub state: String,
    pub threads: String,
    pub memory_bytes: Option<u64>,
}

#[cfg(target_os = "linux")]
pub fn read_process_details(pid: u32) -> ProcessDetails {
    let cmd_path = format!("/proc/{pid}/cmdline");
    let cmdline = fs::read(&cmd_path)
        .ok()
        .map(|bytes| {
            bytes
                .split(|&b| b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "–".to_string());

    let mut state = "–".to_string();
    let mut threads = "–".to_string();
    let mut memory_bytes = None;
    if let Ok(status) = fs::read_to_string(format!("/proc/{pid}/status")) {
        for line in status.lines() {
            if let Some(val) = line.strip_prefix("State:") {
                state = val.trim().to_string();
            } else if let Some(val) = line.strip_prefix("Threads:") {
                threads = val.trim().to_string();
            } else if let Some(val) = line.strip_prefix("VmRSS:") {
                if let Some(kb_str) = val.split_whitespace().next() {
                    if let Ok(kb) = kb_str.parse::<u64>() {
                        memory_bytes = Some(kb.saturating_mul(1024));
                    }
                }
            }
        }
    }

    ProcessDetails {
        cmdline,
        state,
        threads,
        memory_bytes,
    }
}

#[cfg(target_os = "windows")]
pub fn read_process_details(pid: u32) -> ProcessDetails {
    windows::read_process_details(pid)
}

#[cfg(target_os = "linux")]
pub fn send_process_signal(pid: u32, force_kill: bool) -> Result<(), String> {
    let sig = if force_kill { "-KILL" } else { "-TERM" };
    let out = Command::new("kill")
        .args([sig, &pid.to_string()])
        .output()
        .map_err(|e| format!("Fehler beim Ausführen von kill: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() {
            "Prozess konnte nicht beendet werden".to_string()
        } else {
            err
        })
    }
}

#[cfg(target_os = "windows")]
pub fn send_process_signal(pid: u32, force_kill: bool) -> Result<(), String> {
    windows::send_process_signal(pid, force_kill)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_collector_has_core_metrics() {
        let mut collector = Collector::new(ProcessData::CpuRam);
        let snapshot = collector.collect(ProcessData::CpuRam);
        assert!(!snapshot.cpu_per_core.is_empty());
        assert!(snapshot.ram_total > 0);
        assert!(!snapshot.disks.is_empty());
        assert!(!snapshot.processes.is_empty());
    }

    #[test]
    fn nvidia_process_query_stays_enabled_when_telemetry_is_missing() {
        let mut available = NvidiaQueryState::default();
        let reading = Ok(parse_nvidia_gpu_line("Test GPU, N/A, N/A, N/A, N/A"));
        assert!(available.observe_telemetry(reading).is_none());
        assert!(available.can_query());
        assert!(available
            .observe_telemetry::<GpuInfo>(Err(std::io::ErrorKind::NotFound.into()))
            .is_none());
        assert!(!available.can_query());
    }

    #[test]
    fn process_capacity_requires_a_matching_single_gpu_source() {
        assert_eq!(
            process_capacity(Some((GpuSource::Drm, Some(8192))), GpuSource::Nvidia),
            None
        );
        assert_eq!(
            process_capacity(Some((GpuSource::Nvidia, Some(16384))), GpuSource::Drm),
            None
        );
        assert_eq!(
            process_capacity(Some((GpuSource::Nvidia, Some(16384))), GpuSource::Nvidia),
            Some(16384)
        );
        assert_eq!(
            process_capacity(Some((GpuSource::Nvidia, None)), GpuSource::Nvidia),
            None
        );
        assert_eq!(process_capacity(None, GpuSource::Nvidia), None);
    }

    #[test]
    fn nvidia_without_telemetry_allows_drm_fallback() {
        assert!(parse_nvidia_gpu_line("Test GPU, N/A, N/A, N/A, N/A, N/A, N/A, N/A").is_none());
        assert!(parse_nvidia_gpu_line("Test GPU, 0, N/A, NaN, NaN, NaN, N/A, NaN").is_none());
        assert!(parse_nvidia_gpu_line("Test GPU, N/A, 0, 0, N/A").is_some());
    }

    #[test]
    fn nvidia_missing_metrics_are_not_zero() {
        let missing = parse_nvidia_gpu_line("Test GPU, 1024, N/A, [N/A], 42").unwrap();
        assert_eq!(missing.vram_used, None);
        assert_eq!(missing.utilization, None);
        let zero = parse_nvidia_gpu_line("Test GPU, 1024, 0, 0, 42").unwrap();
        assert_eq!(zero.vram_used, Some(0));
        assert_eq!(zero.utilization, Some(0.0));
        assert_eq!(zero.vram_total, 1024 * 1024 * 1024);
        assert_eq!(
            parse_nvidia_gpu_line("Test GPU, 0, 0, NaN, 42")
                .unwrap()
                .utilization,
            None
        );
    }

    #[test]
    fn vram_prefers_client_allocation_and_keeps_real_zero() {
        assert_eq!(
            parse_fdinfo_vram_bytes("drm-memory-vram: 14 GiB\ndrm-total-vram: 240 MiB").1,
            240 * 1024 * 1024
        );
        assert_eq!(
            parse_fdinfo_vram_bytes("drm-total-vram: 0\ndrm-memory-vram: 20 MiB").1,
            0
        );
        assert_eq!(
            parse_fdinfo_vram_bytes("drm-total-vram: ?\ndrm-memory-vram: 2 MiB").1,
            2 * 1024 * 1024
        );
    }

    #[test]
    fn hwmon_raw_cpu_and_nvme_labels_are_recognized() {
        for raw in ["Tctl", "Package id 0", "Tccd1", "Tdie"] {
            assert_eq!(
                normalize_sensor_label(raw),
                Some(("CPU".to_string(), raw.to_string()))
            );
        }
        assert_eq!(normalize_sensor_label("Composite").unwrap().0, "NVMe");
    }

    #[test]
    fn test_parse_fdinfo_vram_units() {
        let text = "drm-client-id:\t42\ndrm-memory-vram:\t1536 KiB\n";
        let (cid, bytes) = parse_fdinfo_vram_bytes(text);
        assert_eq!(cid.as_deref(), Some("42"));
        assert_eq!(bytes, 1536 * 1024);

        let text_mib = "drm-memory-vram:\t512 MiB\n";
        let (cid2, bytes2) = parse_fdinfo_vram_bytes(text_mib);
        assert_eq!(cid2, None);
        assert_eq!(bytes2, 512 * 1024 * 1024);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_read_amd_vram_fdinfo_deduplicates_client_id() {
        let tmp = std::env::temp_dir().join(format!("sd_fdinfo_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let fd_dir = tmp.join("4242").join("fdinfo");
        fs::create_dir_all(&fd_dir).unwrap();
        fs::write(tmp.join("4242").join("comm"), "ollama\n").unwrap();
        fs::write(
            fd_dir.join("3"),
            "drm-client-id:\t7\ndrm-memory-vram:\t100 MiB\n",
        )
        .unwrap();
        // Gleiche drm-client-id -> darf nicht doppelt gezählt werden
        fs::write(
            fd_dir.join("4"),
            "drm-client-id:\t7\ndrm-memory-vram:\t100 MiB\n",
        )
        .unwrap();
        // Andere drm-client-id -> wird addiert
        fs::write(
            fd_dir.join("5"),
            "drm-client-id:\t8\ndrm-memory-vram:\t50 MiB\n",
        )
        .unwrap();

        let result = read_amd_vram_fdinfo(&tmp);
        let _ = fs::remove_dir_all(&tmp);

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].pid, 4242);
        assert_eq!(result[0].name, "ollama");
        assert_eq!(result[0].vram_used, 150 * 1024 * 1024);
    }

    #[test]
    fn test_normalize_sensor_label_no_duplicates() {
        assert_eq!(
            normalize_sensor_label("mem"),
            Some(("GPU".to_string(), "VRAM".to_string()))
        );
        assert_eq!(
            normalize_sensor_label("junction"),
            Some(("GPU".to_string(), "Junction".to_string()))
        );
        assert_eq!(
            normalize_sensor_label("edge"),
            Some(("GPU".to_string(), "Edge".to_string()))
        );
        assert_eq!(
            normalize_sensor_label("amdgpu edge"),
            Some(("GPU".to_string(), "Edge".to_string()))
        );
        assert_eq!(
            normalize_sensor_label("k10temp Tctl"),
            Some(("CPU".to_string(), "Tctl".to_string()))
        );
        assert_eq!(
            normalize_sensor_label("acpitz"),
            Some(("acpitz".to_string(), String::new()))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_resolve_proc_name_expands_truncated_comm() {
        let tmp = std::env::temp_dir().join(format!("sd_proc_name_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        fs::write(tmp.join("comm"), "system-dashboar\n").unwrap();
        fs::write(
            tmp.join("cmdline"),
            b"/usr/local/bin/system-dashboard\0--flag\0",
        )
        .unwrap();

        assert_eq!(resolve_proc_name(&tmp), "system-dashboard");
        let _ = fs::remove_dir_all(&tmp);
    }
}

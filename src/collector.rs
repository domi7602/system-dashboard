use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use sysinfo::{Components, Disks, Networks, ProcessesToUpdate, System};

use crate::model::{
    DiskInfo, GpuInfo, ProcessInfo, Snapshot, TemperatureInfo, VramProcessInfo,
};

pub struct CollectorHandle {
    pub latest: Arc<Mutex<Option<Snapshot>>>,
    paused: Arc<AtomicBool>,
    interval_ms: Arc<AtomicU64>,
    running: Arc<AtomicBool>,
}

impl CollectorHandle {
    pub fn start(ctx: egui::Context, initial_interval_secs: f32) -> Self {
        let latest = Arc::new(Mutex::new(None));
        let paused = Arc::new(AtomicBool::new(false));
        let interval_ms = Arc::new(AtomicU64::new((initial_interval_secs * 1000.0) as u64));
        let running = Arc::new(AtomicBool::new(true));

        let latest_bg = Arc::clone(&latest);
        let paused_bg = Arc::clone(&paused);
        let interval_bg = Arc::clone(&interval_ms);
        let running_bg = Arc::clone(&running);

        thread::spawn(move || {
            let mut collector = LinuxCollector::new();
            // Kurzer Warmup für genaue CPU- und Raten-Deltas
            thread::sleep(Duration::from_millis(200));

            while running_bg.load(Ordering::Relaxed) {
                let tick_start = Instant::now();
                if !paused_bg.load(Ordering::Relaxed) {
                    let snapshot = collector.collect();
                    if let Ok(mut guard) = latest_bg.lock() {
                        *guard = Some(snapshot);
                    }
                    ctx.request_repaint();
                }

                let target_ms = interval_bg.load(Ordering::Relaxed).max(250);
                let elapsed = tick_start.elapsed();
                let target = Duration::from_millis(target_ms);
                if elapsed < target {
                    let mut remaining = target - elapsed;
                    while remaining > Duration::ZERO && running_bg.load(Ordering::Relaxed) {
                        let step = remaining.min(Duration::from_millis(100));
                        thread::sleep(step);
                        remaining = remaining.saturating_sub(step);
                    }
                }
            }
        });

        Self {
            latest,
            paused,
            interval_ms,
            running,
        }
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    pub fn set_interval_secs(&self, secs: f32) {
        self.interval_ms
            .store((secs.max(0.25) * 1000.0) as u64, Ordering::Relaxed);
    }
}

impl Drop for CollectorHandle {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
    }
}

struct LinuxCollector {
    sys: System,
    disks: Disks,
    networks: Networks,
    components: Components,
    last_time: Instant,
    last_disk_sectors: Option<(u64, u64)>,
    gpu_name_cache: HashMap<PathBuf, String>,
    cpu_model_cache: String,
    has_nvidia: Option<bool>,
}

impl LinuxCollector {
    fn new() -> Self {
        let mut sys = System::new_all();
        sys.refresh_all();
        let disks = Disks::new_with_refreshed_list();
        let networks = Networks::new_with_refreshed_list();
        let components = Components::new_with_refreshed_list();
        let cpu_model_cache = read_cpu_model_short(&sys);
        let last_disk_sectors = read_proc_disk_sectors();

        Self {
            sys,
            disks,
            networks,
            components,
            last_time: Instant::now(),
            last_disk_sectors,
            gpu_name_cache: HashMap::new(),
            cpu_model_cache,
            has_nvidia: None,
        }
    }

    fn collect(&mut self) -> Snapshot {
        let now = Instant::now();
        let dt = now.duration_since(self.last_time).as_secs_f64().max(0.05);
        self.last_time = now;

        self.sys.refresh_cpu_all();
        self.sys.refresh_memory();
        self.sys.refresh_processes(ProcessesToUpdate::All, true);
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
        let temperatures = read_temperatures(&self.components);

        let num_cpus = self.sys.cpus().len().max(1) as f32;
        let mut processes: Vec<ProcessInfo> = self
            .sys
            .processes()
            .iter()
            .map(|(pid, proc_)| {
                let mem_bytes = proc_.memory();
                let mem_pct = if ram_total > 0 {
                    (mem_bytes as f64 / ram_total as f64 * 100.0) as f32
                } else {
                    0.0
                };
                // sysinfo cpu_usage() kann auf Multi-Core >100% sein; auf Gesamtsystem oder 0..100*cores normieren
                let cpu_pct = (proc_.cpu_usage() / num_cpus).clamp(0.0, 100.0);
                ProcessInfo {
                    pid: pid.as_u32(),
                    name: proc_.name().to_string_lossy().into_owned(),
                    cpu_percent: cpu_pct,
                    memory_percent: mem_pct,
                    memory_bytes: mem_bytes,
                }
            })
            .collect();
        processes.sort_by(|a, b| {
            b.cpu_percent
                .partial_cmp(&a.cpu_percent)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let vram_processes = self.read_vram_processes();

        Snapshot {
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
            gpu,
            temperatures,
            net_down,
            net_up,
            net_total_down,
            net_total_up,
            processes,
            vram_processes,
            uptime: System::uptime(),
        }
    }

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

    fn read_gpu(&mut self) -> Option<GpuInfo> {
        if self.has_nvidia != Some(false) {
            if let Some(gpu) = read_nvidia_gpu() {
                self.has_nvidia = Some(true);
                return Some(gpu);
            }
            if self.has_nvidia.is_none() {
                self.has_nvidia = Some(false);
            }
        }
        self.read_drm_gpu(Path::new("/sys/class/drm"))
    }

    fn read_drm_gpu(&mut self, drm_root: &Path) -> Option<GpuInfo> {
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

        let (vram_total, _card_idx, device_path) = candidates.into_iter().next()?;
        let vram_used = read_sysfs_number(&device_path.join("mem_info_vram_used")).unwrap_or(0.0) as u64;
        let utilization = read_sysfs_number(&device_path.join("gpu_busy_percent")).unwrap_or(0.0) as f32;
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

        Some(GpuInfo {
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
        })
    }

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

    fn read_vram_processes(&self) -> Vec<VramProcessInfo> {
        if self.has_nvidia == Some(true) {
            if let Some(list) = read_nvidia_vram_processes(&self.sys) {
                return list;
            }
        }
        read_amd_vram_fdinfo(Path::new("/proc"))
    }
}

fn read_cpu_model_short(sys: &System) -> String {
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
    let ignored = ["tmpfs", "devtmpfs", "squashfs", "proc", "sysfs", "cgroup2"];
    let mut seen_devices: HashSet<String> = HashSet::new();
    let mut list: Vec<DiskInfo> = Vec::new();

    for disk in disks {
        let fstype = disk.file_system().to_string_lossy().into_owned();
        let mount = disk.mount_point().to_string_lossy().into_owned();
        let device = disk.name().to_string_lossy().into_owned();

        if ignored.contains(&fstype.as_str()) || mount.starts_with("/boot") {
            continue;
        }
        if !seen_devices.insert(device.clone()) {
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

    list.sort_by(|a, b| (a.mountpoint != "/").cmp(&(b.mountpoint != "/")).then_with(|| a.mountpoint.cmp(&b.mountpoint)));
    list.truncate(3);
    list
}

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
            !dev.chars().last().map(|c| c.is_ascii_digit()).unwrap_or(false)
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

fn read_sysfs_number(path: &Path) -> Option<f64> {
    fs::read_to_string(path).ok()?.trim().parse::<f64>().ok()
}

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

fn read_nvidia_gpu() -> Option<GpuInfo> {
    let out = Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,memory.total,memory.used,utilization.gpu,temperature.gpu,clocks.gr,clocks.mem,power.draw",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout.lines().next()?;
    let parts: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
    if parts.len() < 5 {
        return None;
    }
    let total_mib = parts[1].parse::<u64>().ok()?;
    let used_mib = parts[2].parse::<u64>().ok()?;
    Some(GpuInfo {
        name: parts[0].to_string(),
        vram_total: total_mib * 1024 * 1024,
        vram_used: used_mib * 1024 * 1024,
        utilization: parse_optional_f32(parts[3]).unwrap_or(0.0),
        temperature: parse_optional_f32(parts[4]),
        core_clock_mhz: parts.get(5).and_then(|s| parse_optional_f32(s)),
        memory_clock_mhz: parts.get(6).and_then(|s| parse_optional_f32(s)),
        power_watts: parts.get(7).and_then(|s| parse_optional_f32(s)),
        fan_rpm: None,
        voltage_mv: None,
    })
}

fn read_nvidia_vram_processes(sys: &System) -> Option<Vec<VramProcessInfo>> {
    let out = Command::new("nvidia-smi")
        .args(["--query-compute-apps=pid,used_memory", "--format=csv,noheader,nounits"])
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
            let name = sys
                .process(sysinfo::Pid::from_u32(pid))
                .map(|p| p.name().to_string_lossy().into_owned())
                .unwrap_or_else(|| "Unbekannt".to_string());
            VramProcessInfo {
                pid,
                name,
                vram_used,
            }
        })
        .collect();
    list.sort_by(|a, b| b.vram_used.cmp(&a.vram_used).then_with(|| a.pid.cmp(&b.pid)));
    Some(list)
}

pub fn parse_fdinfo_vram_bytes(text: &str) -> (Option<String>, u64) {
    let mut vram_bytes = 0u64;
    let mut client_id: Option<String> = None;

    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("drm-memory-vram:") {
            let mut parts = rest.split_whitespace();
            if let Some(num_str) = parts.next() {
                if let Ok(amount) = num_str.parse::<u64>() {
                    let unit = parts.next().unwrap_or("b").to_lowercase();
                    let factor: u64 = match unit.as_str() {
                        "" | "b" => 1,
                        "kb" => 1000,
                        "kib" => 1024,
                        "mb" => 1000 * 1000,
                        "mib" => 1024 * 1024,
                        "gb" => 1000 * 1000 * 1000,
                        "gib" => 1024 * 1024 * 1024,
                        _ => 1,
                    };
                    vram_bytes = amount.saturating_mul(factor);
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("drm-client-id:") {
            let id = rest.trim();
            if !id.is_empty() {
                client_id = Some(id.to_string());
            }
        }
    }

    (client_id, vram_bytes)
}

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

        for fd in fds.flatten() {
            let Ok(text) = fs::read_to_string(fd.path()) else {
                continue;
            };
            if !text.contains("drm-memory-vram:") {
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
    list.sort_by(|a, b| b.vram_used.cmp(&a.vram_used).then_with(|| a.pid.cmp(&b.pid)));
    list
}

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

    temps.sort_by_key(|t| match t.name.as_str() {
        "CPU" => 0,
        "GPU" => 1,
        "NVMe" => 2,
        _ => 5,
    });
    temps.truncate(5);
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

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn test_resolve_proc_name_expands_truncated_comm() {
        let tmp = std::env::temp_dir().join(format!("sd_proc_name_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        fs::write(tmp.join("comm"), "system-dashboar\n").unwrap();
        fs::write(tmp.join("cmdline"), b"/usr/local/bin/system-dashboard\0--flag\0").unwrap();

        assert_eq!(resolve_proc_name(&tmp), "system-dashboard");
        let _ = fs::remove_dir_all(&tmp);
    }
}

use std::cmp::Ordering;

#[derive(Clone, Debug)]
pub struct DiskInfo {
    pub mountpoint: String,
    pub device: String,
    pub fstype: String,
    pub total: u64,
    pub used: u64,
    pub percent: f32,
}

#[derive(Clone, Debug)]
pub struct GpuInfo {
    pub name: String,
    pub vram_total: u64,
    pub vram_used: Option<u64>,
    pub utilization: Option<f32>,
    pub temperature: Option<f32>,
    pub core_clock_mhz: Option<f32>,
    pub memory_clock_mhz: Option<f32>,
    pub power_watts: Option<f32>,
    pub fan_rpm: Option<f32>,
    pub voltage_mv: Option<f32>,
}

#[derive(Clone, Debug)]
pub struct TemperatureInfo {
    pub name: String,
    pub label: String,
    pub current: f32,
}

#[derive(Clone, Debug)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    pub cpu_percent: f32,
    pub memory_percent: f32,
    pub memory_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct VramProcessInfo {
    pub pid: u32,
    pub name: String,
    pub vram_used: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ProcessData {
    None,
    CpuRam,
    Vram,
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub process_data: ProcessData,
    pub measured_at: std::time::Instant,
    pub cpu_total: f32,
    pub cpu_per_core: Vec<f32>,
    pub cpu_model: String,
    pub ram_percent: f32,
    pub ram_used: u64,
    pub ram_total: u64,
    pub ram_available: u64,
    pub swap_percent: f32,
    pub swap_used: u64,
    pub swap_total: u64,
    pub disks: Vec<DiskInfo>,
    pub disk_read_rate: f64,
    pub disk_write_rate: f64,
    pub gpu: Option<GpuInfo>,
    pub temperatures: Vec<TemperatureInfo>,
    pub net_down: f64,
    pub net_up: f64,
    pub net_total_down: u64,
    pub net_total_up: u64,
    pub processes: Vec<ProcessInfo>,
    pub vram_processes: Vec<VramProcessInfo>,
    pub vram_process_capacity: Option<u64>,
    pub uptime: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ProcessSortKey {
    Pid,
    Name,
    Primary,
    Secondary,
}

pub fn ellipsize(text: &str, max_chars: usize) -> String {
    if max_chars <= 1 {
        return "…".to_string();
    }
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let prefix: String = text.chars().take(max_chars - 1).collect();
    format!("{prefix}…")
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut val = bytes as f64;
    let mut idx = 0;
    while val >= 1024.0 && idx + 1 < UNITS.len() {
        val /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{bytes} B")
    } else {
        format!("{val:.1} {}", UNITS[idx])
    }
}

pub fn format_rate(bytes_per_sec: f64) -> String {
    format!("{}/s", format_bytes(bytes_per_sec.max(0.0) as u64))
}

pub fn format_duration(seconds: u64) -> String {
    let days = seconds / 86400;
    let hours = (seconds % 86400) / 3600;
    let minutes = (seconds % 3600) / 60;
    let mut parts = Vec::new();
    if days > 0 {
        parts.push(format!("{days}d"));
    }
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if minutes > 0 || parts.is_empty() {
        parts.push(format!("{minutes}m"));
    }
    parts.join(" ")
}

pub fn vram_percent(used: Option<u64>, total: u64) -> Option<f32> {
    if total == 0 {
        return None;
    }
    Some((used? as f64 / total as f64 * 100.0).clamp(0.0, 100.0) as f32)
}

pub fn compute_sparkline_scale(values: &[f32], auto_scale: bool, min_scale: f32) -> f32 {
    if !auto_scale {
        return 100.0;
    }
    let peak = values.iter().copied().fold(0.0_f32, f32::max);
    (peak * 1.15).max(min_scale)
}

pub fn filter_and_sort_processes<'a>(
    processes: &'a [ProcessInfo],
    query: &str,
    sort_key: ProcessSortKey,
    descending: bool,
) -> Vec<&'a ProcessInfo> {
    let needle = query.trim().to_lowercase();
    let mut list: Vec<_> = processes
        .iter()
        .filter(|p| {
            needle.is_empty()
                || p.name.to_lowercase().contains(&needle)
                || p.pid.to_string().contains(&needle)
        })
        .collect();

    list.sort_by(|a, b| {
        let ord = match sort_key {
            ProcessSortKey::Pid => a.pid.cmp(&b.pid),
            ProcessSortKey::Name => a
                .name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.pid.cmp(&b.pid)),
            ProcessSortKey::Secondary => a
                .memory_percent
                .partial_cmp(&b.memory_percent)
                .unwrap_or(Ordering::Equal)
                .then_with(|| {
                    a.cpu_percent
                        .partial_cmp(&b.cpu_percent)
                        .unwrap_or(Ordering::Equal)
                })
                .then_with(|| b.pid.cmp(&a.pid)),
            ProcessSortKey::Primary => a
                .cpu_percent
                .partial_cmp(&b.cpu_percent)
                .unwrap_or(Ordering::Equal)
                .then_with(|| {
                    a.memory_percent
                        .partial_cmp(&b.memory_percent)
                        .unwrap_or(Ordering::Equal)
                })
                .then_with(|| b.pid.cmp(&a.pid)),
        };
        if descending {
            ord.reverse()
        } else {
            ord
        }
    });
    list
}

pub fn filter_and_sort_vram_processes<'a>(
    processes: &'a [VramProcessInfo],
    query: &str,
    sort_key: ProcessSortKey,
    descending: bool,
) -> Vec<&'a VramProcessInfo> {
    let needle = query.trim().to_lowercase();
    let mut list: Vec<_> = processes
        .iter()
        .filter(|p| {
            needle.is_empty()
                || p.name.to_lowercase().contains(&needle)
                || p.pid.to_string().contains(&needle)
        })
        .collect();

    list.sort_by(|a, b| {
        let ord = match sort_key {
            ProcessSortKey::Pid => a.pid.cmp(&b.pid),
            ProcessSortKey::Name => a
                .name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.pid.cmp(&b.pid)),
            ProcessSortKey::Primary | ProcessSortKey::Secondary => a
                .vram_used
                .cmp(&b.vram_used)
                .then_with(|| b.pid.cmp(&a.pid)),
        };
        if descending {
            ord.reverse()
        } else {
            ord
        }
    });
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vram_percent_requires_used_and_capacity() {
        assert_eq!(vram_percent(None, 100), None);
        assert_eq!(vram_percent(Some(0), 0), None);
        assert_eq!(vram_percent(Some(0), 100), Some(0.0));
        assert_eq!(vram_percent(Some(25), 100), Some(25.0));
        assert_eq!(vram_percent(Some(110), 100), Some(100.0));
    }

    #[test]
    fn test_format_bytes_and_rate() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(1024 * 1024 * 5), "5.0 MiB");
        assert_eq!(format_rate(2048.0), "2.0 KiB/s");
        assert_eq!(format_duration(90), "1m");
        assert_eq!(format_duration(3665), "1h 1m");
    }

    #[test]
    fn test_ellipsize() {
        assert_eq!(ellipsize("firefox", 10), "firefox");
        assert_eq!(ellipsize("very-long-process-name", 8), "very-lo…");
        assert_eq!(ellipsize("ümläut-test", 5), "ümlä…");
    }

    #[test]
    fn test_sparkline_scale() {
        assert_eq!(
            compute_sparkline_scale(&[10.0, 50.0], false, 65536.0),
            100.0
        );
        assert_eq!(compute_sparkline_scale(&[], true, 65536.0), 65536.0);
        assert!((compute_sparkline_scale(&[100_000.0], true, 65536.0) - 115_000.0).abs() < 1.0);
    }

    #[test]
    fn test_filter_and_sort_processes() {
        let procs = vec![
            ProcessInfo {
                pid: 100,
                name: "python3".into(),
                cpu_percent: 12.0,
                memory_percent: 4.0,
                memory_bytes: 100_000,
            },
            ProcessInfo {
                pid: 200,
                name: "firefox".into(),
                cpu_percent: 42.0,
                memory_percent: 18.0,
                memory_bytes: 500_000,
            },
            ProcessInfo {
                pid: 150,
                name: "cargo".into(),
                cpu_percent: 42.0,
                memory_percent: 6.0,
                memory_bytes: 200_000,
            },
        ];

        let by_cpu = filter_and_sort_processes(&procs, "", ProcessSortKey::Primary, true);
        assert_eq!(
            by_cpu.iter().map(|p| p.pid).collect::<Vec<_>>(),
            vec![200, 150, 100]
        );

        let filtered = filter_and_sort_processes(&procs, "15", ProcessSortKey::Pid, true);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].name, "cargo");
    }

    #[test]
    fn test_filter_and_sort_vram_processes() {
        let procs = vec![
            VramProcessInfo {
                pid: 10,
                name: "Xorg".into(),
                vram_used: 200_000_000,
            },
            VramProcessInfo {
                pid: 20,
                name: "llama-server".into(),
                vram_used: 8_000_000_000,
            },
        ];

        let sorted = filter_and_sort_vram_processes(&procs, "llama", ProcessSortKey::Primary, true);
        assert_eq!(sorted.len(), 1);
        assert_eq!(sorted[0].pid, 20);
    }
}

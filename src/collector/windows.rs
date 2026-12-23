//! Windows-spezifische Systemquellen. Die gemeinsame Sammlung bleibt in collector.rs.
use std::cmp::Reverse;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::slice;
use std::time::{Duration, Instant};

use serde::Deserialize;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use windows::{
    core::{HSTRING, PCWSTR, PWSTR},
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE},
        Storage::FileSystem::GetVolumeNameForVolumeMountPointW,
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
        },
        System::Performance::{
            PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
            PdhGetFormattedCounterArrayW, PdhOpenQueryW, PDH_CSTATUS_VALID_DATA,
            PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
        },
        System::Threading::CREATE_NO_WINDOW,
    },
};
use wmi::WMIConnection;

use super::{GpuReading, GpuSource, ProcessDetails};
use crate::model::{GpuInfo, TemperatureInfo};

pub(super) struct WindowsSystem {
    adapter: Option<DxgiAdapter>,
    gpu_usage: PdhGpuQuery,
    thermal: ThermalReader,
}

impl WindowsSystem {
    pub(super) fn new() -> Self {
        let adapter = read_dxgi_adapter();
        let gpu_usage = PdhGpuQuery::new(
            adapter
                .as_ref()
                .map(|adapter| adapter.luid_key.clone())
                .unwrap_or_default(),
        );
        Self {
            adapter,
            gpu_usage,
            thermal: ThermalReader::new(),
        }
    }

    pub(super) fn read_gpu(&mut self) -> Option<GpuReading> {
        let adapter = self.adapter.clone()?;
        Some(GpuReading {
            source: GpuSource::WindowsDxgi,
            process_capacity: (adapter.vram_total > 0).then_some(adapter.vram_total),
            info: GpuInfo {
                name: adapter.name,
                vram_total: adapter.vram_total,
                vram_used: None,
                utilization: self.gpu_usage.sample(),
                temperature: None,
                core_clock_mhz: None,
                memory_clock_mhz: None,
                power_watts: None,
                fan_rpm: None,
                voltage_mv: None,
            },
        })
    }

    pub(super) fn read_thermal_zones(&mut self) -> Vec<TemperatureInfo> {
        self.thermal.read()
    }
}

#[derive(Clone)]
struct DxgiAdapter {
    name: String,
    vram_total: u64,
    luid_key: String,
}

fn read_dxgi_adapter() -> Option<DxgiAdapter> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1().ok()? };
    let mut adapters = Vec::new();
    for index in 0..16 {
        let adapter = match unsafe { factory.EnumAdapters1(index) } {
            Ok(adapter) => adapter,
            Err(_) => break,
        };
        let desc = unsafe { adapter.GetDesc1().ok()? };
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            continue;
        }
        let len = desc
            .Description
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..len])
            .trim()
            .to_string();
        if name.is_empty() {
            continue;
        }
        adapters.push(DxgiAdapter {
            name,
            vram_total: desc.DedicatedVideoMemory as u64,
            luid_key: format!(
                "luid_0x{:08x}_0x{:08x}",
                desc.AdapterLuid.HighPart as u32, desc.AdapterLuid.LowPart
            ),
        });
    }
    adapters.sort_by_key(|adapter| Reverse(adapter.vram_total));
    adapters.into_iter().next()
}

struct PdhGpuQuery {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
    luid_key: String,
    disabled: bool,
    primed: bool,
}

impl PdhGpuQuery {
    fn new(luid_key: String) -> Self {
        let mut query = PDH_HQUERY::default();
        let mut counter = PDH_HCOUNTER::default();
        let mut disabled = luid_key.is_empty();
        if !disabled && unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } == 0 {
            let path = HSTRING::from(r"\GPU Engine(*)\Utilization Percentage");
            if unsafe { PdhAddEnglishCounterW(query, &path, 0, &mut counter) } == 0 {
                disabled = false;
            }
        }
        Self {
            query,
            counter,
            luid_key,
            disabled,
            primed: false,
        }
    }

    fn sample(&mut self) -> Option<f32> {
        if self.disabled {
            return None;
        }
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            self.disabled = true;
            return None;
        }
        if !self.primed {
            self.primed = true;
            return None;
        }

        let mut buffer_size = 0u32;
        let mut item_count = 0u32;
        let status = unsafe {
            PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut buffer_size,
                &mut item_count,
                None,
            )
        };
        if status != PDH_MORE_DATA && status != 0 {
            return None;
        }
        if item_count == 0 || buffer_size == 0 {
            return None;
        }

        // PDH schreibt variable UTF-16-Instanznamen hinter das Array.
        let mut storage = vec![0u64; (buffer_size as usize).div_ceil(size_of::<u64>())];
        let items_ptr = storage.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        let status = unsafe {
            PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut buffer_size,
                &mut item_count,
                Some(items_ptr),
            )
        };
        if status != 0 {
            return None;
        }
        let items = unsafe { slice::from_raw_parts(items_ptr, item_count as usize) };
        let total = items
            .iter()
            .filter(|item| item.FmtValue.CStatus == PDH_CSTATUS_VALID_DATA)
            .filter(|item| {
                unsafe { wide_name(item.szName) }
                    .to_ascii_lowercase()
                    .contains(&self.luid_key)
            })
            .map(|item| unsafe { item.FmtValue.Anonymous.doubleValue })
            .filter(|value| value.is_finite())
            .sum::<f64>();
        Some(total.clamp(0.0, 100.0) as f32)
    }
}

impl Drop for PdhGpuQuery {
    fn drop(&mut self) {
        if !self.query.is_invalid() {
            unsafe {
                PdhCloseQuery(self.query);
            }
        }
    }
}

unsafe fn wide_name(value: PWSTR) -> String {
    if value.0.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while unsafe { *value.0.add(len) } != 0 {
        len += 1;
    }
    String::from_utf16_lossy(unsafe { slice::from_raw_parts(value.0, len) })
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AcpiThermalZone {
    current_temperature: u32,
    instance_name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ThermalZoneInformation {
    instance_name: String,
    temperature: Option<u32>,
    high_precision_temperature: Option<f64>,
}

struct ThermalReader {
    acpi: Option<WMIConnection>,
    performance: Option<WMIConnection>,
    cached: Vec<TemperatureInfo>,
    last_refresh: Option<Instant>,
}

impl ThermalReader {
    fn new() -> Self {
        Self {
            acpi: WMIConnection::with_namespace_path("ROOT\\wmi").ok(),
            performance: WMIConnection::new().ok(),
            cached: Vec::new(),
            last_refresh: None,
        }
    }

    fn read(&mut self) -> Vec<TemperatureInfo> {
        if self
            .last_refresh
            .is_some_and(|last| last.elapsed() < Duration::from_secs(5))
        {
            return self.cached.clone();
        }
        self.last_refresh = Some(Instant::now());
        let mut temperatures = Vec::new();
        if let Some(connection) = &self.acpi {
            if let Ok(zones) = connection.raw_query::<AcpiThermalZone>(
                "SELECT CurrentTemperature, InstanceName FROM MSAcpi_ThermalZoneTemperature",
            ) {
                for zone in zones {
                    if let Some(current) = decikelvin_to_celsius(zone.current_temperature) {
                        temperatures.push(TemperatureInfo {
                            name: "ACPI".to_string(),
                            label: zone.instance_name,
                            current,
                        });
                    }
                }
            }
        }

        if temperatures.is_empty() {
            if let Some(connection) = &self.performance {
                if let Ok(zones) = connection.raw_query::<ThermalZoneInformation>(
                    "SELECT InstanceName, Temperature, HighPrecisionTemperature FROM Win32_PerfFormattedData_Counters_ThermalZoneInformation",
                ) {
                    for zone in zones {
                        let celsius = zone
                            .high_precision_temperature
                            .and_then(high_precision_kelvin_to_celsius)
                            .or_else(|| zone.temperature.and_then(|value| kelvin_to_celsius(value as f64)));
                        if let Some(current) = celsius {
                            temperatures.push(TemperatureInfo {
                                name: "Thermal Zone".to_string(),
                                label: zone.instance_name,
                                current,
                            });
                        }
                    }
                }
            }
        }

        temperatures.sort_by(|a, b| a.label.cmp(&b.label));
        temperatures.dedup_by(|a, b| a.label == b.label);
        self.cached = temperatures.clone();
        temperatures
    }
}

fn decikelvin_to_celsius(value: u32) -> Option<f32> {
    let celsius = value as f64 / 10.0 - 273.15;
    valid_temperature(celsius)
}

fn kelvin_to_celsius(value: f64) -> Option<f32> {
    valid_temperature(value - 273.15)
}

fn high_precision_kelvin_to_celsius(value: f64) -> Option<f32> {
    valid_temperature(value / 10.0 - 273.15)
}

fn valid_temperature(value: f64) -> Option<f32> {
    (-20.0..=150.0)
        .contains(&value)
        .then_some(value as f32)
        .filter(|value| value.is_finite())
}

pub(super) fn volume_key(path: &Path) -> Option<String> {
    let mut mount_point: Vec<u16> = path.as_os_str().encode_wide().collect();
    if mount_point.last().copied() != Some('\\' as u16) {
        mount_point.push('\\' as u16);
    }
    mount_point.push(0);
    let mut volume_name = [0u16; 260];
    unsafe {
        GetVolumeNameForVolumeMountPointW(PCWSTR(mount_point.as_ptr()), &mut volume_name).ok()?;
    }
    let len = volume_name
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(volume_name.len());
    Some(String::from_utf16_lossy(&volume_name[..len]).to_ascii_lowercase())
}

pub(super) fn process_name(pid: u32) -> String {
    let mut system = System::new();
    let pid = Pid::from_u32(pid);
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().without_tasks(),
    );
    system
        .process(pid)
        .map(|process| process.name().to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Unbekannt".to_string())
}

pub(super) fn read_process_details(pid: u32) -> ProcessDetails {
    let mut system = System::new();
    let pid = Pid::from_u32(pid);
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_cmd(UpdateKind::Always)
            .with_memory(),
    );
    let Some(process) = system.process(pid) else {
        return ProcessDetails {
            cmdline: "–".to_string(),
            state: "–".to_string(),
            threads: "–".to_string(),
            memory_bytes: None,
        };
    };

    let cmdline = process
        .cmd()
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" ");
    ProcessDetails {
        cmdline: if cmdline.is_empty() {
            "–".to_string()
        } else {
            cmdline
        },
        state: format!("{:?}", process.status()),
        threads: count_threads(pid.as_u32())
            .map(|count| count.to_string())
            .unwrap_or_else(|| "–".to_string()),
        memory_bytes: Some(process.memory()),
    }
}

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0).ok();
        }
    }
}

fn count_threads(pid: u32) -> Option<u32> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).ok()? };
    let _guard = HandleGuard(snapshot);
    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    let mut count = 0u32;
    unsafe {
        Thread32First(snapshot, &mut entry).ok()?;
        loop {
            if entry.th32OwnerProcessID == pid {
                count += 1;
            }
            if Thread32Next(snapshot, &mut entry).is_err() {
                break;
            }
        }
    }
    Some(count)
}

pub(super) fn send_process_signal(pid: u32, force_kill: bool) -> Result<(), String> {
    let mut command = std::process::Command::new("taskkill.exe");
    command.arg("/PID").arg(pid.to_string());
    if force_kill {
        command.arg("/F");
    }
    command.creation_flags(CREATE_NO_WINDOW.0);
    let output = command
        .output()
        .map_err(|error| format!("Fehler beim Ausführen von taskkill: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Err(if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        "Prozess konnte nicht beendet werden".to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temperature_conversions_reject_invalid_values() {
        assert_eq!(decikelvin_to_celsius(3000), Some(26.85));
        assert_eq!(kelvin_to_celsius(300.0), Some(26.85));
        assert!((high_precision_kelvin_to_celsius(3031.0).unwrap() - 29.95).abs() < 0.01);
        assert_eq!(decikelvin_to_celsius(0), None);
        assert_eq!(kelvin_to_celsius(f64::NAN), None);
    }

    #[test]
    fn current_process_details_are_available() {
        let details = read_process_details(std::process::id());
        assert_ne!(details.cmdline, "–");
        assert!(details.memory_bytes.unwrap_or(0) > 0);
        assert_ne!(details.threads, "–");
    }

    #[test]
    fn force_terminates_only_the_disposable_test_process() {
        let mut child = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"])
            .spawn()
            .unwrap();
        let result = send_process_signal(child.id(), true);
        if result.is_err() {
            let _ = child.kill();
        }
        result.unwrap();
        assert!(child.wait().is_ok());
    }
}

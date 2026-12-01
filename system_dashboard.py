#!/usr/bin/env python3
"""Live-Systemdashboard für Linux mit Tkinter und psutil."""

from __future__ import annotations

import glob
import logging
import os
import platform
import queue
import re
import shutil
import subprocess
import threading
import time
from collections import deque
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path

import psutil
import tkinter as tk
from tkinter import ttk


logger = logging.getLogger("system_dashboard")
if not logger.handlers:
    _log_handler = logging.StreamHandler()
    _log_handler.setFormatter(logging.Formatter("%(asctime)s [%(levelname)s] %(name)s: %(message)s"))
    logger.addHandler(_log_handler)
logger.setLevel(logging.DEBUG if os.environ.get("DASHBOARD_DEBUG") == "1" else logging.WARNING)


# ----------------------------- Datenmodell -----------------------------


@dataclass(slots=True)
class DiskInfo:
    mountpoint: str
    device: str
    fstype: str
    total: int
    used: int
    percent: float


@dataclass(slots=True)
class GPUInfo:
    name: str
    vram_total: int
    vram_used: int
    utilization: float
    temperature: float | None
    core_clock_mhz: float | None = None
    memory_clock_mhz: float | None = None
    power_watts: float | None = None
    fan_rpm: float | None = None
    voltage_mv: float | None = None


@dataclass(slots=True)
class TemperatureInfo:
    name: str
    label: str
    current: float
    high: float | None
    critical: float | None


@dataclass(slots=True)
class ProcessInfo:
    pid: int
    name: str
    cpu_percent: float
    memory_percent: float
    memory_bytes: int = 0


@dataclass(slots=True)
class VRAMProcessInfo:
    pid: int
    name: str
    vram_used: int


@dataclass(slots=True)
class Snapshot:
    timestamp: float
    cpu_total: float
    cpu_per_core: list[float]
    ram_percent: float
    ram_used: int
    ram_total: int
    ram_available: int
    swap_percent: float
    swap_used: int
    swap_total: int
    disks: list[DiskInfo]
    disk_read_rate: float
    disk_write_rate: float
    gpu: GPUInfo | None
    temperatures: list[TemperatureInfo]
    net_down: float
    net_up: float
    net_total_down: int
    net_total_up: int
    processes: list[ProcessInfo]
    vram_processes: list[VRAMProcessInfo]
    uptime: int


# ----------------------------- Hilfsfunktionen -----------------------------


_FDINFO_VRAM_RE = re.compile(r"^drm-memory-vram:\s*(\d+)\s*([KMG]?i?B)?\b", re.MULTILINE | re.IGNORECASE)
_FDINFO_CLIENT_RE = re.compile(r"^drm-client-id:\s*(\S+)", re.MULTILINE)
_VRAM_UNIT_FACTORS = {
    "": 1,
    "b": 1,
    "kb": 1000,
    "kib": 1024,
    "mb": 1000**2,
    "mib": 1024**2,
    "gb": 1000**3,
    "gib": 1024**3,
}


def _parse_optional_float(value: str) -> float | None:
    cleaned = value.strip()
    if not cleaned or cleaned.upper() in {"N/A", "[N/A]", "NOT SUPPORTED", "[NOT SUPPORTED]"}:
        return None
    try:
        return float(cleaned)
    except ValueError:
        return None


def parse_fdinfo_vram_bytes(text: str) -> tuple[str | None, int]:
    """Extrahiert (drm-client-id, VRAM-Bytes) aus einer /proc/<pid>/fdinfo-Datei."""
    match = _FDINFO_VRAM_RE.search(text)
    if not match:
        return None, 0
    amount = int(match.group(1))
    unit = (match.group(2) or "b").lower()
    factor = _VRAM_UNIT_FACTORS.get(unit, 1)
    client_match = _FDINFO_CLIENT_RE.search(text)
    client_id = client_match.group(1) if client_match else None
    return client_id, amount * factor


def read_amd_vram_fdinfo(proc_root: str = "/proc") -> list[VRAMProcessInfo]:
    """Liest AMD-VRAM-Nutzung pro Prozess rootless über /proc/<pid>/fdinfo aus."""
    usage: dict[int, int] = {}
    names: dict[int, str] = {}

    try:
        entries = os.listdir(proc_root)
    except OSError:
        return []

    for entry in entries:
        if not entry.isdigit():
            continue
        pid = int(entry)
        fdinfo_dir = os.path.join(proc_root, entry, "fdinfo")
        try:
            fds = os.listdir(fdinfo_dir)
        except OSError:
            continue

        seen_clients: set[str] = set()
        total_bytes = 0
        for fd in fds:
            try:
                with open(os.path.join(fdinfo_dir, fd), "r", encoding="utf-8", errors="ignore") as file:
                    text = file.read()
            except OSError:
                continue

            if "drm-memory-vram:" not in text:
                continue

            client_id, vram_bytes = parse_fdinfo_vram_bytes(text)
            if client_id is not None:
                if client_id in seen_clients:
                    continue
                seen_clients.add(client_id)
            total_bytes += vram_bytes

        if total_bytes > 0:
            usage[pid] = total_bytes
            comm_path = os.path.join(proc_root, entry, "comm")
            try:
                with open(comm_path, "r", encoding="utf-8", errors="ignore") as comm_file:
                    names[pid] = comm_file.read().strip() or "Unbekannt"
            except OSError:
                names[pid] = "Unbekannt"

    processes = [
        VRAMProcessInfo(pid=pid, name=names.get(pid, "Unbekannt"), vram_used=size)
        for pid, size in usage.items()
    ]
    processes.sort(key=lambda item: (item.vram_used, -item.pid), reverse=True)
    return processes


def filter_and_sort_processes(
    processes: Sequence[ProcessInfo],
    query: str = "",
    sort_key: str = "cpu",
    descending: bool = True,
) -> list[ProcessInfo]:
    """Filtert Prozesse nach Name/PID und sortiert deterministisch."""
    needle = query.strip().lower()
    if needle:
        filtered = [
            proc
            for proc in processes
            if needle in proc.name.lower() or needle in str(proc.pid)
        ]
    else:
        filtered = list(processes)

    if sort_key == "pid":
        key_fn = lambda item: item.pid
    elif sort_key == "name":
        key_fn = lambda item: (item.name.lower(), item.pid)
    elif sort_key == "ram":
        key_fn = lambda item: (item.memory_percent, item.cpu_percent, -item.pid)
    else:
        key_fn = lambda item: (item.cpu_percent, item.memory_percent, -item.pid)

    filtered.sort(key=key_fn, reverse=descending)
    return filtered


def filter_and_sort_vram_processes(
    processes: Sequence[VRAMProcessInfo],
    query: str = "",
    sort_key: str = "vram",
    descending: bool = True,
) -> list[VRAMProcessInfo]:
    """Filtert VRAM-Prozesse nach Name/PID und sortiert deterministisch."""
    needle = query.strip().lower()
    if needle:
        filtered = [
            proc
            for proc in processes
            if needle in proc.name.lower() or needle in str(proc.pid)
        ]
    else:
        filtered = list(processes)

    if sort_key == "pid":
        key_fn = lambda item: item.pid
    elif sort_key == "name":
        key_fn = lambda item: (item.name.lower(), item.pid)
    else:
        key_fn = lambda item: (item.vram_used, -item.pid)

    filtered.sort(key=key_fn, reverse=descending)
    return filtered


def compute_sparkline_scale(
    values: Sequence[float],
    auto_scale: bool = False,
    min_scale: float = 65536.0,
) -> float:
    """Berechnet die Obergrenze der Y-Achse für Sparklines."""
    if not auto_scale:
        return 100.0
    peak = max((float(v) for v in values), default=0.0)
    return max(min_scale, peak * 1.15)


# ----------------------------- Sammler -----------------------------


class SystemCollector(threading.Thread):
    """Sammelt Systemwerte in einem Hintergrund-Thread."""

    _gpu_name_cache: dict[str, str] = {}

    def __init__(self, interval: float = 1.0) -> None:
        super().__init__(daemon=True, name="system-collector")
        self.interval = max(0.25, float(interval))
        self._interval_lock = threading.Lock()
        self._stop_event = threading.Event()
        self._paused_event = threading.Event()
        self._wakeup_event = threading.Event()
        self._queue: queue.Queue[Snapshot] = queue.Queue(maxsize=2)
        self._previous_net = psutil.net_io_counters()
        self._previous_net_time = time.monotonic()
        self._previous_disk_io = self._safe_disk_io_counters()
        self._previous_disk_time = time.monotonic()
        self._previous_process_cpu: dict[int, tuple[float, float]] = {}
        self._vram_cache: list[VRAMProcessInfo] = []
        self._last_vram_read = 0.0
        self._sudo_vram_disabled = False
        self._last_error_log = 0.0

        # Erster Aufruf initialisiert die Messbasis und wird verworfen.
        psutil.cpu_percent(interval=None)
        psutil.cpu_percent(interval=None, percpu=True)

    @staticmethod
    def _safe_disk_io_counters():
        try:
            return psutil.disk_io_counters()
        except (OSError, RuntimeError):
            return None

    def stop(self) -> None:
        self._stop_event.set()
        self._wakeup_event.set()

    def set_interval(self, interval: float) -> None:
        with self._interval_lock:
            self.interval = max(0.25, float(interval))
        self._wakeup_event.set()

    def get_interval(self) -> float:
        with self._interval_lock:
            return self.interval

    def set_paused(self, paused: bool) -> None:
        if paused:
            self._paused_event.set()
        else:
            self._reset_baselines()
            self._paused_event.clear()
        self._wakeup_event.set()

    def is_paused(self) -> bool:
        return self._paused_event.is_set()

    def _reset_baselines(self) -> None:
        now = time.monotonic()
        self._previous_net = psutil.net_io_counters()
        self._previous_net_time = now
        self._previous_disk_io = self._safe_disk_io_counters()
        self._previous_disk_time = now
        self._previous_process_cpu = {}
        psutil.cpu_percent(interval=None)
        psutil.cpu_percent(interval=None, percpu=True)

    def get_snapshot(self, block: bool = False) -> Snapshot | None:
        try:
            timeout = max(0.05, self.get_interval() * 2) if block else 0.001
            return self._queue.get(block=block, timeout=timeout)
        except queue.Empty:
            return None

    @staticmethod
    def _read_disks() -> list[DiskInfo]:
        disks: list[DiskInfo] = []
        seen_devices: set[str] = set()
        ignored_types = {"tmpfs", "devtmpfs", "squashfs", "proc", "sysfs", "cgroup2"}

        try:
            partitions = psutil.disk_partitions(all=False)
        except (OSError, PermissionError):
            return disks

        for partition in partitions:
            if partition.fstype in ignored_types or partition.mountpoint.startswith("/boot"):
                continue
            if partition.device in seen_devices:
                continue
            try:
                usage = psutil.disk_usage(partition.mountpoint)
            except (OSError, PermissionError):
                continue

            seen_devices.add(partition.device)
            disks.append(
                DiskInfo(
                    mountpoint=partition.mountpoint,
                    device=partition.device,
                    fstype=partition.fstype,
                    total=usage.total,
                    used=usage.used,
                    percent=usage.percent,
                )
            )

        # Die Systempartition zuerst, danach maximal zwei weitere.
        disks.sort(key=lambda disk: (disk.mountpoint != "/", disk.mountpoint))
        return disks[:3]

    @staticmethod
    def _read_sysfs_number(path: str) -> float | None:
        try:
            with open(path, "r", encoding="utf-8") as file:
                return float(file.read().strip())
        except (OSError, ValueError):
            return None

    @classmethod
    def _read_hwmon_number(cls, device_path: str, filename: str) -> float | None:
        for path in sorted(glob.glob(os.path.join(device_path, "hwmon", "hwmon*", filename))):
            value = cls._read_sysfs_number(path)
            if value is not None:
                return value
        return None

    @staticmethod
    def _read_active_clock(path: str) -> float | None:
        try:
            with open(path, "r", encoding="utf-8") as file:
                for line in file:
                    if "*" not in line:
                        continue
                    match = re.search(r"(\d+(?:\.\d+)?)\s*MHz", line, re.IGNORECASE)
                    if match:
                        return float(match.group(1))
        except OSError:
            pass
        return None

    @classmethod
    def _resolve_drm_gpu_name(cls, device_path: str, vendor: str) -> str:
        cached = cls._gpu_name_cache.get(device_path)
        if cached is not None:
            return cached

        for filename in ("product_name", "marketing_name"):
            try:
                text = Path(device_path, filename).read_text(encoding="utf-8").strip()
                if text:
                    cls._gpu_name_cache[device_path] = text
                    return text
            except OSError:
                pass

        pci_slot = ""
        try:
            for line in Path(device_path, "uevent").read_text(encoding="utf-8").splitlines():
                if line.startswith("PCI_SLOT_NAME="):
                    pci_slot = line.split("=", 1)[1].strip()
                    break
        except OSError:
            pass

        name: str | None = None
        if pci_slot:
            lspci = shutil.which("lspci")
            if lspci:
                try:
                    result = subprocess.run(
                        [lspci, "-s", pci_slot],
                        capture_output=True,
                        text=True,
                        timeout=1.5,
                        check=True,
                    )
                    line = result.stdout.strip().splitlines()[0]
                    if ":" in line:
                        desc = line.split(": ", 1)[-1]
                        desc = re.sub(r"\s*\(rev [^)]+\)\s*$", "", desc).strip()
                        desc = desc.replace("Advanced Micro Devices, Inc. [AMD/ATI] ", "AMD ")
                        if desc and not re.search(r"\bDevice\s+[0-9a-fA-F]{4}\b", desc):
                            name = desc
                except (OSError, subprocess.SubprocessError, IndexError):
                    pass

        if name is None and vendor == "0x1002":
            glxinfo = shutil.which("glxinfo")
            if glxinfo:
                try:
                    result = subprocess.run(
                        [glxinfo, "-B"],
                        capture_output=True,
                        text=True,
                        timeout=1.5,
                        check=True,
                    )
                    for line in result.stdout.splitlines():
                        stripped = line.strip()
                        if stripped.startswith("Device:"):
                            raw = stripped.split(":", 1)[1].strip()
                            arch_match = re.search(r"\b(gfx\w+)\b", raw, re.IGNORECASE)
                            base = re.sub(r"\s*\([^)]*\)", "", raw).strip()
                            if base and arch_match:
                                name = f"{base} ({arch_match.group(1)})"
                            elif base:
                                name = base
                            break
                except (OSError, subprocess.SubprocessError):
                    pass

        if not name:
            if vendor == "0x1002":
                name = "AMD Radeon GPU"
            elif vendor == "0x10de":
                name = "NVIDIA GPU"
            elif vendor == "0x8086":
                name = "Intel GPU"
            else:
                name = "Linux GPU"

        cls._gpu_name_cache[device_path] = name
        return name

    @classmethod
    def _read_gpu(cls, drm_root: str = "/sys/class/drm") -> GPUInfo | None:
        """Liest NVIDIA über nvidia-smi und AMD/DRM über das Linux-sysfs aus."""
        nvidia_smi = shutil.which("nvidia-smi")
        if nvidia_smi:
            try:
                result = subprocess.run(
                    [
                        nvidia_smi,
                        "--query-gpu=name,memory.total,memory.used,utilization.gpu,temperature.gpu,clocks.gr,clocks.mem,power.draw",
                        "--format=csv,noheader,nounits",
                    ],
                    capture_output=True,
                    text=True,
                    timeout=1.5,
                    check=True,
                )
                line = result.stdout.strip().splitlines()[0]
                parts = [part.strip() for part in line.split(",")]
                if len(parts) >= 5 and parts[1].isdigit() and parts[2].isdigit():
                    return GPUInfo(
                        name=parts[0],
                        vram_total=int(parts[1]) * 1024 * 1024,
                        vram_used=int(parts[2]) * 1024 * 1024,
                        utilization=_parse_optional_float(parts[3]) or 0.0,
                        temperature=_parse_optional_float(parts[4]),
                        core_clock_mhz=_parse_optional_float(parts[5]) if len(parts) > 5 else None,
                        memory_clock_mhz=_parse_optional_float(parts[6]) if len(parts) > 6 else None,
                        power_watts=_parse_optional_float(parts[7]) if len(parts) > 7 else None,
                    )
            except (OSError, subprocess.SubprocessError, IndexError, ValueError):
                pass

        candidates: list[tuple[int, int, str]] = []
        for device_path in glob.glob(os.path.join(drm_root, "card*", "device")):
            card_name = os.path.basename(os.path.dirname(device_path))
            if not card_name.startswith("card") or not card_name[4:].isdigit():
                continue
            total = cls._read_sysfs_number(os.path.join(device_path, "mem_info_vram_total"))
            if total and total > 0:
                candidates.append((int(total), int(card_name[4:]), device_path))

        # Dedizierte GPU mit größtem VRAM bevorzugen; bei Gleichstand niedrigster Card-Index.
        candidates.sort(key=lambda item: (-item[0], item[1]))

        for total, _card_index, device_path in candidates:
            used = cls._read_sysfs_number(os.path.join(device_path, "mem_info_vram_used")) or 0.0
            utilization = cls._read_sysfs_number(os.path.join(device_path, "gpu_busy_percent")) or 0.0
            temperature = cls._read_sysfs_number(os.path.join(device_path, "temp1_input"))
            if temperature is None:
                temperature = cls._read_hwmon_number(device_path, "temp1_input")
            if temperature is not None:
                temperature /= 1000.0

            vendor = ""
            try:
                with open(os.path.join(device_path, "vendor"), "r", encoding="utf-8") as file:
                    vendor = file.read().strip().lower()
            except OSError:
                pass

            name = cls._resolve_drm_gpu_name(device_path, vendor)

            core_clock = cls._read_active_clock(os.path.join(device_path, "pp_dpm_sclk"))
            memory_clock = cls._read_active_clock(os.path.join(device_path, "pp_dpm_mclk"))

            hwmon_core = cls._read_hwmon_number(device_path, "freq1_input")
            hwmon_memory = cls._read_hwmon_number(device_path, "freq2_input")
            if core_clock is None and hwmon_core is not None:
                core_clock = hwmon_core / 1_000_000.0
            if memory_clock is None and hwmon_memory is not None:
                memory_clock = hwmon_memory / 1_000_000.0

            power_microwatts = cls._read_hwmon_number(device_path, "power1_average")
            fan_rpm = cls._read_hwmon_number(device_path, "fan1_input")
            voltage_mv = cls._read_hwmon_number(device_path, "in0_input")

            return GPUInfo(
                name=name,
                vram_total=total,
                vram_used=int(used),
                utilization=utilization,
                temperature=temperature,
                core_clock_mhz=core_clock,
                memory_clock_mhz=memory_clock,
                power_watts=power_microwatts / 1_000_000.0 if power_microwatts is not None else None,
                fan_rpm=fan_rpm,
                voltage_mv=voltage_mv,
            )

        return None

    @staticmethod
    def _read_temperatures() -> list[TemperatureInfo]:
        try:
            sensors = psutil.sensors_temperatures(fahrenheit=False)
        except (AttributeError, OSError):
            return []

        priorities = {"CPU": 0, "GPU": 1, "NVMe": 2}
        display_names = {
            "k10temp": "CPU",
            "coretemp": "CPU",
            "amdgpu": "GPU",
            "nvme": "NVMe",
        }
        temperatures: list[TemperatureInfo] = []

        for sensor_name, entries in sensors.items():
            for entry in entries:
                if sensor_name == "nvme" and entry.label not in ("", "Composite"):
                    continue
                if sensor_name in ("k10temp", "coretemp") and entry.label not in (
                    "Tctl",
                    "Package id 0",
                    "Core 0",
                    "",
                ):
                    continue
                current = float(entry.current)
                if not -20.0 <= current <= 150.0:
                    continue
                high = float(entry.high) if entry.high is not None and entry.high < 1000 else None
                critical = (
                    float(entry.critical)
                    if entry.critical is not None and entry.critical < 1000
                    else None
                )
                temperatures.append(
                    TemperatureInfo(
                        name=display_names.get(sensor_name, sensor_name),
                        label=entry.label or sensor_name,
                        current=current,
                        high=high,
                        critical=critical,
                    )
                )

        temperatures.sort(key=lambda item: priorities.get(item.name, 5))
        return temperatures[:5]

    @staticmethod
    def _parse_amdgpu_gem_info(text: str) -> list[VRAMProcessInfo]:
        usage: dict[int, int] = {}
        names: dict[int, str] = {}
        pid: int | None = None
        for line in text.splitlines():
            pid_match = re.match(r"pid\s+(\d+) command (.*):", line)
            if pid_match:
                pid = int(pid_match.group(1))
                names[pid] = pid_match.group(2)
                continue

            object_match = re.match(r"\s*0x[0-9a-fA-F]+:\s+(\d+) byte (.*)", line)
            if object_match and pid is not None:
                flags = object_match.group(2).split()
                if flags and flags[0] == "VRAM":
                    usage[pid] = usage.get(pid, 0) + int(object_match.group(1))

        processes = [
            VRAMProcessInfo(pid=pid, name=names.get(pid, "Unbekannt"), vram_used=size)
            for pid, size in usage.items()
        ]
        processes.sort(key=lambda item: (item.vram_used, -item.pid), reverse=True)
        return processes

    def _read_vram_processes(
        self,
        drm_root: str = "/sys/class/drm",
        debug_dri_root: str = "/sys/kernel/debug/dri",
        proc_root: str = "/proc",
    ) -> list[VRAMProcessInfo]:
        """Liest die größten VRAM-Nutzer aus (NVIDIA, debugfs oder rootless fdinfo)."""
        now = time.monotonic()
        if now - self._last_vram_read < 2.0:
            return self._vram_cache
        self._last_vram_read = now

        nvidia_smi = shutil.which("nvidia-smi")
        if nvidia_smi:
            try:
                result = subprocess.run(
                    [
                        nvidia_smi,
                        "--query-compute-apps=pid,process_name,used_gpu_memory",
                        "--format=csv,noheader,nounits",
                    ],
                    capture_output=True,
                    text=True,
                    timeout=1.5,
                    check=True,
                )
                processes: list[VRAMProcessInfo] = []
                for line in result.stdout.strip().splitlines():
                    parts = [part.strip() for part in line.split(",")]
                    if len(parts) >= 3 and parts[0].isdigit() and parts[2].isdigit():
                        processes.append(
                            VRAMProcessInfo(
                                pid=int(parts[0]),
                                name=parts[1],
                                vram_used=int(parts[2]) * 1024 * 1024,
                            )
                        )
                processes.sort(key=lambda item: (item.vram_used, -item.pid), reverse=True)
                self._vram_cache = processes
                return self._vram_cache
            except (OSError, subprocess.SubprocessError, ValueError):
                self._vram_cache = []
                return self._vram_cache

        debug_paths: list[str] = []
        for device_path in sorted(glob.glob(os.path.join(drm_root, "card*", "device"))):
            card_name = os.path.basename(os.path.dirname(device_path))
            if not card_name.startswith("card") or not card_name[4:].isdigit():
                continue
            if not os.path.exists(os.path.join(device_path, "mem_info_vram_total")):
                continue
            card_index = card_name[4:]
            debug_paths.append(os.path.join(debug_dri_root, card_index, "amdgpu_gem_info"))

        # 1) Direktes Lesen von debugfs (ohne sudo), falls berechtigt.
        direct_texts: list[str] = []
        permission_denied = False
        for debug_path in debug_paths:
            try:
                direct_texts.append(Path(debug_path).read_text(encoding="utf-8"))
            except PermissionError:
                permission_denied = True
            except OSError:
                continue

        if direct_texts:
            combined = "\n".join(direct_texts)
            self._vram_cache = self._parse_amdgpu_gem_info(combined)
            return self._vram_cache

        # 2) Rootless-Fallback über /proc/<pid>/fdinfo (kein sudo nötig).
        fdinfo_processes = read_amd_vram_fdinfo(proc_root=proc_root)
        if fdinfo_processes:
            self._vram_cache = fdinfo_processes
            return self._vram_cache

        # 3) Maximal einmaliger sudo -n Versuch, falls debugfs gesperrt und fdinfo leer.
        if permission_denied and not self._sudo_vram_disabled:
            sudo = shutil.which("sudo")
            if not sudo:
                self._sudo_vram_disabled = True
            else:
                sudo_texts: list[str] = []
                for debug_path in debug_paths:
                    try:
                        result = subprocess.run(
                            [sudo, "-n", "cat", debug_path],
                            capture_output=True,
                            text=True,
                            timeout=1.5,
                            check=True,
                        )
                        sudo_texts.append(result.stdout)
                    except (OSError, subprocess.SubprocessError):
                        self._sudo_vram_disabled = True
                        logger.info(
                            "sudo -n für %s nicht verfügbar; wiederholte sudo-Abfragen deaktiviert.",
                            debug_path,
                        )
                        break
                if sudo_texts:
                    self._vram_cache = self._parse_amdgpu_gem_info("\n".join(sudo_texts))
                    return self._vram_cache

        self._vram_cache = []
        return self._vram_cache

    def _read_processes(self, now: float) -> list[ProcessInfo]:
        current: dict[int, tuple[str, float, int, float, float]] = {}
        current_cpu: dict[int, tuple[float, float]] = {}

        attributes = ["pid", "name", "memory_percent", "memory_info", "cpu_times"]
        for process in psutil.process_iter(attrs=attributes, ad_value=None):
            try:
                info = process.info
                pid = info.get("pid")
                if pid is None:
                    continue

                name = info.get("name") or "Unbekannt"
                memory_percent = float(info.get("memory_percent") or 0.0)
                mem_info = info.get("memory_info")
                memory_bytes = int(mem_info.rss) if mem_info else 0
                cpu_times = info.get("cpu_times")
                cpu_seconds = (
                    float(cpu_times.user + cpu_times.system) if cpu_times else 0.0
                )
                current[pid] = (name, memory_percent, memory_bytes, cpu_seconds, now)
                current_cpu[pid] = (cpu_seconds, now)
            except (psutil.NoSuchProcess, psutil.AccessDenied, psutil.ZombieProcess):
                continue
            except (OSError, TypeError, ValueError):
                continue

        processes: list[ProcessInfo] = []
        for pid, (name, memory_percent, memory_bytes, cpu_seconds, _) in current.items():
            previous = self._previous_process_cpu.get(pid)
            if previous is None:
                cpu_percent = 0.0
            else:
                previous_seconds, previous_time = previous
                elapsed = max(now - previous_time, 0.001)
                cpu_percent = max(0.0, (cpu_seconds - previous_seconds) / elapsed * 100.0)
            processes.append(
                ProcessInfo(
                    pid=pid,
                    name=name,
                    cpu_percent=cpu_percent,
                    memory_percent=memory_percent,
                    memory_bytes=memory_bytes,
                )
            )

        self._previous_process_cpu = current_cpu
        processes.sort(key=lambda item: (item.cpu_percent, item.memory_percent), reverse=True)
        return processes

    def _collect(self) -> Snapshot:
        now = time.monotonic()
        cpu_total = psutil.cpu_percent(interval=None)
        cpu_per_core = psutil.cpu_percent(interval=None, percpu=True)

        memory = psutil.virtual_memory()
        swap = psutil.swap_memory()

        net = psutil.net_io_counters()
        elapsed = max(now - self._previous_net_time, 0.001)
        net_down = max(0.0, (net.bytes_recv - self._previous_net.bytes_recv) / elapsed)
        net_up = max(0.0, (net.bytes_sent - self._previous_net.bytes_sent) / elapsed)
        self._previous_net = net
        self._previous_net_time = now

        disk_io = self._safe_disk_io_counters()
        disk_read_rate = 0.0
        disk_write_rate = 0.0
        if disk_io is not None and self._previous_disk_io is not None:
            disk_elapsed = max(now - self._previous_disk_time, 0.001)
            disk_read_rate = max(0.0, (disk_io.read_bytes - self._previous_disk_io.read_bytes) / disk_elapsed)
            disk_write_rate = max(0.0, (disk_io.write_bytes - self._previous_disk_io.write_bytes) / disk_elapsed)
        self._previous_disk_io = disk_io
        self._previous_disk_time = now

        return Snapshot(
            timestamp=time.time(),
            cpu_total=cpu_total,
            cpu_per_core=list(cpu_per_core),
            ram_percent=memory.percent,
            ram_used=memory.used,
            ram_total=memory.total,
            ram_available=memory.available,
            swap_percent=swap.percent,
            swap_used=swap.used,
            swap_total=swap.total,
            disks=self._read_disks(),
            disk_read_rate=disk_read_rate,
            disk_write_rate=disk_write_rate,
            gpu=self._read_gpu(),
            temperatures=self._read_temperatures(),
            net_down=net_down,
            net_up=net_up,
            net_total_down=net.bytes_recv,
            net_total_up=net.bytes_sent,
            processes=self._read_processes(now),
            vram_processes=self._read_vram_processes(),
            uptime=int(time.time() - psutil.boot_time()),
        )

    def run(self) -> None:
        while not self._stop_event.is_set():
            if self._paused_event.is_set():
                self._wakeup_event.wait(0.25)
                self._wakeup_event.clear()
                continue

            started = time.monotonic()
            try:
                snapshot = self._collect()
                if self._queue.full():
                    try:
                        self._queue.get_nowait()
                    except queue.Empty:
                        pass
                self._queue.put_nowait(snapshot)
            except Exception:
                now = time.monotonic()
                if now - self._last_error_log >= 30.0:
                    self._last_error_log = now
                    logger.exception("Fehler beim Sammeln der Systemdaten")

            delay = self.get_interval() - (time.monotonic() - started)
            if delay > 0:
                self._wakeup_event.wait(delay)
                self._wakeup_event.clear()


# ----------------------------- Formatierung -----------------------------


def format_bytes(value: float, decimals: int = 1) -> str:
    """Formatiert Bytes in menschenlesbare Einheiten."""
    units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"]
    amount = float(max(value, 0.0))
    unit = units[0]
    for unit in units:
        if amount < 1024.0 or unit == units[-1]:
            break
        amount /= 1024.0
    if unit == "B":
        return f"{int(amount)} {unit}"
    return f"{amount:.{decimals}f} {unit}"


def format_rate(value: float) -> str:
    return f"{format_bytes(value)}/s"


def format_duration(seconds: int) -> str:
    days, remainder = divmod(max(seconds, 0), 86400)
    hours, remainder = divmod(remainder, 3600)
    minutes, _ = divmod(remainder, 60)
    if days:
        return f"{days}d {hours}h {minutes}m"
    if hours:
        return f"{hours}h {minutes}m"
    return f"{minutes}m"


def linux_distribution() -> str:
    try:
        release = platform.freedesktop_os_release()
        return release.get("PRETTY_NAME") or release.get("NAME", platform.system())
    except (AttributeError, OSError):
        return platform.platform()


# ----------------------------- GUI -----------------------------


BG = "#080c14"
CARD = "#0f1623"
CARD_ALT = "#161f30"
CARD_HOVER = "#1e293b"
BORDER = "#1e293b"
BORDER_LIGHT = "#2d3b55"
TEXT = "#f1f5f9"
MUTED = "#94a3b8"
SUBTLE = "#64748b"
CYAN = "#38bdf8"
GREEN = "#34d399"
ORANGE = "#fbbf24"
PURPLE = "#a78bfa"
RED = "#fb7185"
FONT = "DejaVu Sans"
MONO_FONT = "DejaVu Sans Mono"


def _blend_color(color: str, background: str, factor: float) -> str:
    def rgb(hex_color: str) -> tuple[int, int, int]:
        return tuple(int(hex_color[index : index + 2], 16) for index in (1, 3, 5))

    foreground = rgb(color)
    back = rgb(background)
    mixed = tuple(round(a * factor + b * (1 - factor)) for a, b in zip(foreground, back))
    return "#" + "".join(f"{channel:02x}" for channel in mixed)


def _draw_rounded_rect(
    canvas: tk.Canvas,
    x1: float,
    y1: float,
    x2: float,
    y2: float,
    radius: float,
    **kwargs,
) -> int:
    """Zeichnet ein abgerundetes Rechteck auf einem Tkinter-Canvas."""
    r = max(0.0, min(radius, (x2 - x1) / 2.0, (y2 - y1) / 2.0))
    points = [
        x1 + r, y1,
        x1 + r, y1,
        x2 - r, y1,
        x2 - r, y1,
        x2, y1,
        x2, y1 + r,
        x2, y1 + r,
        x2, y2 - r,
        x2, y2 - r,
        x2, y2,
        x2 - r, y2,
        x2 - r, y2,
        x1 + r, y2,
        x1 + r, y2,
        x1, y2,
        x1, y2 - r,
        x1, y2 - r,
        x1, y1 + r,
        x1, y1 + r,
        x1, y1,
    ]
    return canvas.create_polygon(points, smooth=True, **kwargs)


class RoundedCard(tk.Frame):
    """Moderne Karte mit abgerundeten Ecken, dezentem Rahmen und Akzent-Indikator."""

    def __init__(
        self,
        parent: tk.Misc,
        title: str,
        accent: str = CYAN,
        radius: int = 12,
    ) -> None:
        super().__init__(parent, bg=BG)
        self._radius = radius
        self._bg_canvas = tk.Canvas(self, bg=BG, highlightthickness=0, bd=0)
        self._bg_canvas.place(x=0, y=0, relwidth=1, relheight=1)
        tk.Misc.lower(self._bg_canvas)
        self.bind("<Configure>", self._redraw_bg)

        self.header = tk.Frame(self, bg=CARD)
        self.header.pack(fill="x", padx=16, pady=(13, 6))

        dot_canvas = tk.Canvas(self.header, width=10, height=16, bg=CARD, highlightthickness=0, bd=0)
        dot_canvas.pack(side="left", padx=(0, 8))
        _draw_rounded_rect(dot_canvas, 1, 2, 5, 14, 2, fill=accent, outline="")

        tk.Label(
            self.header,
            text=title,
            bg=CARD,
            fg=MUTED,
            font=(FONT, 9, "bold"),
            anchor="w",
        ).pack(side="left")

        self.body = tk.Frame(self, bg=CARD)
        self.body.pack(fill="both", expand=True, padx=16, pady=(0, 14))

    def _redraw_bg(self, event: tk.Event | None = None) -> None:
        w = event.width if event else self.winfo_width()
        h = event.height if event else self.winfo_height()
        if w < 4 or h < 4:
            return
        self._bg_canvas.delete("all")
        _draw_rounded_rect(
            self._bg_canvas,
            1,
            1,
            w - 2,
            h - 2,
            self._radius,
            fill=CARD,
            outline=BORDER,
            width=1,
        )


class ModernBar(tk.Canvas):
    """Schlanker, abgerundeter Fortschrittsbalken mit optionaler Schwellwert-Farbe."""

    def __init__(
        self,
        parent: tk.Misc,
        color: str = CYAN,
        height: int = 8,
        bg: str = CARD,
        track_color: str = BORDER,
        auto_color: bool = False,
    ) -> None:
        super().__init__(parent, height=height, bg=bg, highlightthickness=0, bd=0)
        self.color = color
        self.track_color = track_color
        self.auto_color = auto_color
        self._value = 0.0
        self.bind("<Configure>", lambda _event: self._draw())

    def set_value(self, value: float, color: str | None = None) -> None:
        self._value = max(0.0, min(100.0, float(value)))
        if color is not None:
            self.color = color
        self._draw()

    def _active_color(self) -> str:
        if not self.auto_color:
            return self.color
        if self._value >= 90.0:
            return RED
        if self._value >= 70.0:
            return ORANGE
        return self.color

    def _draw_capsule(self, x1: float, y1: float, x2: float, y2: float, color: str) -> None:
        h = y2 - y1
        if x2 - x1 <= h:
            self.create_oval(x1, y1, x1 + h, y2, fill=color, outline="")
            return
        self.create_oval(x1, y1, x1 + h, y2, fill=color, outline="")
        self.create_oval(x2 - h, y1, x2, y2, fill=color, outline="")
        self.create_rectangle(x1 + h / 2.0, y1, x2 - h / 2.0, y2, fill=color, outline="")

    def _draw(self) -> None:
        self.delete("all")
        w = max(self.winfo_width(), 20)
        h = max(self.winfo_height(), 4)
        self._draw_capsule(0, 0, w - 1, h - 1, self.track_color)
        if self._value > 0:
            fill_w = max(h, (w - 1) * (self._value / 100.0))
            fill_w = min(fill_w, w - 1)
            self._draw_capsule(0, 0, fill_w, h - 1, self._active_color())


class ArcGauge(tk.Canvas):
    """Moderner 240-Grad-Kreisbogen für CPU- und RAM-Auslastung."""

    def __init__(
        self,
        parent: tk.Misc,
        color: str = CYAN,
        subtitle: str = "",
        size: int = 104,
        bg: str = CARD,
        auto_color: bool = True,
    ) -> None:
        super().__init__(parent, width=size, height=size, bg=bg, highlightthickness=0, bd=0)
        self.color = color
        self.subtitle = subtitle
        self.size = size
        self.auto_color = auto_color
        self._value: float | None = None
        self._draw()

    def set_value(self, value: float | None) -> None:
        self._value = None if value is None else max(0.0, min(100.0, float(value)))
        self._draw()

    def _active_color(self) -> str:
        if self._value is None:
            return SUBTLE
        if not self.auto_color:
            return self.color
        if self._value >= 90.0:
            return RED
        if self._value >= 75.0:
            return ORANGE
        return self.color

    def _draw(self) -> None:
        self.delete("all")
        pad = 9
        box = (pad, pad, self.size - pad, self.size - pad)
        # 240 Grad Bogen von 210° (unten links) im Uhrzeigersinn (-240°)
        self.create_arc(
            *box,
            start=210,
            extent=-240,
            style="arc",
            outline=CARD_ALT,
            width=8,
        )
        if self._value is not None and self._value > 0:
            extent = -240.0 * (self._value / 100.0)
            self.create_arc(
                *box,
                start=210,
                extent=extent,
                style="arc",
                outline=self._active_color(),
                width=8,
            )

        center = self.size / 2
        val_text = f"{self._value:.1f}%" if self._value is not None else "–"
        self.create_text(
            center,
            center - 4,
            text=val_text,
            fill=TEXT,
            font=(FONT, 15, "bold"),
        )
        if self.subtitle:
            self.create_text(
                center,
                center + 16,
                text=self.subtitle,
                fill=MUTED,
                font=(FONT, 7, "bold"),
            )


class SegmentedControl(tk.Frame):
    """Kompakter Pill-Umschalter mit Hover-Effekt und aktiver Hervorhebung."""

    def __init__(
        self,
        parent: tk.Misc,
        options: Sequence[tuple[object, str]],
        selected: object,
        on_change: Callable[[object], None],
        bg: str = CARD_ALT,
        active_bg: str = CARD_HOVER,
        active_fg: str = CYAN,
        font_size: int = 8,
        padx: int = 9,
        pady: int = 3,
    ) -> None:
        super().__init__(parent, bg=bg, highlightbackground=BORDER, highlightthickness=1)
        self._buttons: dict[object, tk.Label] = {}
        self._selected = selected
        self._on_change = on_change
        self._bg = bg
        self._active_bg = active_bg
        self._active_fg = active_fg

        for key, label in options:
            btn = tk.Label(
                self,
                text=label,
                bg=active_bg if key == selected else bg,
                fg=active_fg if key == selected else MUTED,
                font=(FONT, font_size, "bold"),
                cursor="hand2",
                padx=padx,
                pady=pady,
            )
            btn.pack(side="left", padx=1, pady=1)
            btn.bind("<Button-1>", lambda _e, k=key: self.select(k))
            btn.bind("<Enter>", lambda _e, k=key: self._on_hover(k, True))
            btn.bind("<Leave>", lambda _e, k=key: self._on_hover(k, False))
            self._buttons[key] = btn

    def _on_hover(self, key: object, entering: bool) -> None:
        if key == self._selected:
            return
        btn = self._buttons.get(key)
        if btn:
            btn.configure(
                bg=_blend_color(self._active_bg, self._bg, 0.5) if entering else self._bg,
                fg=TEXT if entering else MUTED,
            )

    def select(self, key: object, notify: bool = True) -> None:
        self._selected = key
        for k, btn in self._buttons.items():
            active = k == key
            btn.configure(
                bg=self._active_bg if active else self._bg,
                fg=self._active_fg if active else MUTED,
            )
        if notify:
            self._on_change(key)


class Sparkline(tk.Canvas):
    """Interaktiver Live-Graph mit Hover-Fadenkreuz, Flächengradient und Statistiken."""

    def __init__(
        self,
        parent: tk.Misc,
        color: str,
        maximum: int = 60,
        label: str = "",
        auto_scale: bool = False,
        min_scale: float = 65536.0,
        value_formatter: Callable[[float], str] | None = None,
        **kwargs,
    ) -> None:
        super().__init__(parent, bg=CARD, highlightthickness=0, **kwargs)
        self.color = color
        self.maximum = maximum
        self.label = label
        self.auto_scale = auto_scale
        self.min_scale = min_scale
        self.value_formatter = value_formatter or (lambda v: f"{v:.1f} %")
        self.values: deque[float] = deque(maxlen=maximum)
        self._hover_idx: int | None = None
        self.bind("<Configure>", lambda _event: self.draw())
        self.bind("<Motion>", self._on_motion)
        self.bind("<Leave>", self._on_leave)

    def _on_motion(self, event: tk.Event) -> None:
        if len(self.values) < 2:
            return
        width = max(self.winfo_width(), 120)
        pad_x = 8
        plot_w = max(width - 2 * pad_x, 1)
        rel = max(0.0, min(1.0, (event.x - pad_x) / plot_w))
        idx = round(rel * (len(self.values) - 1))
        if idx != self._hover_idx:
            self._hover_idx = idx
            self.draw()

    def _on_leave(self, _event: tk.Event) -> None:
        if self._hover_idx is not None:
            self._hover_idx = None
            self.draw()

    def add(self, value: float) -> None:
        val = float(value)
        if not self.auto_scale:
            val = max(0.0, min(100.0, val))
        else:
            val = max(0.0, val)
        self.values.append(val)
        self.draw()

    def set_series(
        self,
        values: Sequence[float],
        color: str,
        label: str,
        auto_scale: bool = False,
        min_scale: float = 65536.0,
        value_formatter: Callable[[float], str] | None = None,
    ) -> None:
        self.color = color
        self.label = label
        self.auto_scale = auto_scale
        self.min_scale = min_scale
        self.value_formatter = value_formatter or (lambda v: f"{v:.1f} %")
        self.values = deque(values, maxlen=self.maximum)
        self.draw()

    def draw(self) -> None:
        self.delete("all")
        width = max(self.winfo_width(), 120)
        height = max(self.winfo_height(), 64)
        pad_x = 8
        top_pad = 24
        bottom_pad = 6
        plot_height = max(height - top_pad - bottom_pad, 20)

        _draw_rounded_rect(
            self,
            0,
            0,
            width - 1,
            height - 1,
            8,
            fill=_blend_color(CARD_ALT, CARD, 0.45),
            outline=BORDER,
            width=1,
        )

        scale = compute_sparkline_scale(
            self.values,
            auto_scale=self.auto_scale,
            min_scale=self.min_scale,
        )

        latest_text = self.value_formatter(self.values[-1]) if self.values else "–"
        title_text = f"●  {self.label}   {latest_text}" if self.label else latest_text
        self.create_text(
            pad_x + 2,
            12,
            text=title_text,
            anchor="w",
            fill=self.color,
            font=(FONT, 8, "bold"),
        )
        if self.values:
            avg_val = sum(self.values) / len(self.values)
            max_label = (
                f"Ø {self.value_formatter(avg_val)}  ·  Skala {self.value_formatter(scale)}"
                if self.auto_scale
                else f"Ø {self.value_formatter(avg_val)}  ·  100 %"
            )
        else:
            max_label = f"Skala {self.value_formatter(scale)}" if self.auto_scale else "100 %"
        self.create_text(
            width - pad_x - 2,
            12,
            text=max_label,
            anchor="e",
            fill=MUTED,
            font=(FONT, 7),
        )

        for fraction in (0.25, 0.5, 0.75):
            y = top_pad + plot_height * fraction
            self.create_line(
                pad_x,
                y,
                width - pad_x,
                y,
                fill=BORDER,
                width=1,
                dash=(2, 4),
            )

        if len(self.values) < 2:
            return

        points: list[float] = []
        coords: list[tuple[float, float, float]] = []
        count = len(self.values)
        for index, value in enumerate(self.values):
            x = pad_x + (width - 2 * pad_x) * index / max(count - 1, 1)
            clamped = max(0.0, min(value, scale))
            y = height - bottom_pad - plot_height * clamped / scale
            points.extend((x, y))
            coords.append((x, y, value))

        self.create_polygon(
            [pad_x, height - bottom_pad, *points, width - pad_x, height - bottom_pad],
            fill=self._blend(color=self.color, background=CARD, factor=0.18),
            outline="",
        )
        self.create_line(points, fill=self.color, width=2, smooth=True)

        if self._hover_idx is not None and 0 <= self._hover_idx < len(coords):
            hx, hy, hval = coords[self._hover_idx]
            self.create_line(hx, top_pad, hx, height - bottom_pad, fill=BORDER_LIGHT, width=1, dash=(2, 2))
            self.create_oval(hx - 4, hy - 4, hx + 4, hy + 4, fill=self.color, outline=TEXT, width=1.5)
            tip_text = self.value_formatter(hval)
            tip_w = max(56, len(tip_text) * 7 + 14)
            tip_x = min(max(hx - tip_w / 2, pad_x), width - pad_x - tip_w)
            tip_y = max(top_pad, hy - 22)
            _draw_rounded_rect(
                self, tip_x, tip_y, tip_x + tip_w, tip_y + 17, 5, fill=CARD_HOVER, outline=self.color, width=1
            )
            self.create_text(
                tip_x + tip_w / 2,
                tip_y + 8.5,
                text=tip_text,
                fill=TEXT,
                font=(FONT, 7, "bold"),
            )

    @staticmethod
    def _blend(color: str, background: str, factor: float) -> str:
        return _blend_color(color, background, factor)


@dataclass(slots=True)
class ProcessListRow:
    pid: str
    name: str
    primary_text: str
    primary_percent: float
    primary_color: str
    secondary_text: str = ""
    secondary_percent: float = 0.0
    secondary_color: str = MUTED


class ProcessList(tk.Frame):
    """Kompakte, selbst gezeichnete Prozessliste mit fixiertem, sortierbarem Header."""

    HEADER_HEIGHT = 28
    ROW_HEIGHT = 34

    def __init__(
        self,
        parent: tk.Misc,
        primary_title: str,
        primary_color: str,
        primary_key: str = "primary",
        secondary_title: str = "",
        secondary_color: str = MUTED,
        secondary_key: str = "secondary",
        sort_key: str = "primary",
        sort_descending: bool = True,
        on_sort: Callable[[str, bool], None] | None = None,
        on_row_click: Callable[[ProcessListRow], None] | None = None,
    ) -> None:
        super().__init__(parent, bg=CARD)
        self.primary_title = primary_title
        self.primary_color = primary_color
        self.primary_key = primary_key
        self.secondary_title = secondary_title
        self.secondary_color = secondary_color
        self.secondary_key = secondary_key
        self.sort_key = sort_key
        self.sort_descending = sort_descending
        self.on_sort = on_sort
        self.on_row_click = on_row_click
        self.rows: list[ProcessListRow] = []
        self._hover_index: int | None = None
        self._header_hitboxes: list[tuple[float, float, str]] = []

        self.header_canvas = tk.Canvas(
            self,
            bg=CARD_ALT,
            height=self.HEADER_HEIGHT,
            highlightthickness=0,
            bd=0,
            cursor="hand2",
        )
        self.header_canvas.pack(side="top", fill="x")

        body = tk.Frame(self, bg=CARD)
        body.pack(side="top", fill="both", expand=True)

        self.canvas = tk.Canvas(
            body,
            bg=CARD,
            highlightthickness=0,
            bd=0,
            cursor="hand2" if on_row_click else "",
        )
        self.scrollbar = ttk.Scrollbar(body, orient="vertical", command=self.canvas.yview)
        self.canvas.configure(yscrollcommand=self.scrollbar.set)
        self.canvas.pack(side="left", fill="both", expand=True)
        self.scrollbar.pack(side="right", fill="y")

        self.header_canvas.bind("<Configure>", lambda _event: self._redraw_header())
        self.header_canvas.bind("<Button-1>", self._on_header_click)
        self.canvas.bind("<Configure>", lambda _event: self.redraw())
        self.canvas.bind("<Motion>", self._on_motion)
        self.canvas.bind("<Leave>", self._on_leave)
        self.canvas.bind("<Button-1>", self._on_row_click)
        self.canvas.bind("<MouseWheel>", self._on_mousewheel)
        self.canvas.bind("<Button-4>", lambda _event: self.canvas.yview_scroll(-1, "units"))
        self.canvas.bind("<Button-5>", lambda _event: self.canvas.yview_scroll(1, "units"))

    def set_sort(self, sort_key: str, descending: bool) -> None:
        self.sort_key = sort_key
        self.sort_descending = descending
        self._redraw_header()

    def set_rows(self, rows: list[ProcessListRow]) -> None:
        self.rows = rows
        self.redraw()

    def _layout_metrics(self, width: int) -> tuple[int, int, int, int]:
        secondary_width = 96 if self.secondary_title else 0
        primary_right = width - secondary_width - 14
        secondary_right = width - 14
        name_x = 76
        name_width = max(primary_right - name_x - 18, 80)
        return name_x, name_width, primary_right, secondary_right

    def _on_header_click(self, event: tk.Event) -> None:
        for left, right, key in self._header_hitboxes:
            if left <= event.x <= right:
                if self.sort_key == key:
                    self.sort_descending = not self.sort_descending
                else:
                    self.sort_key = key
                    self.sort_descending = key not in ("name", "pid")
                self._redraw_header()
                if self.on_sort:
                    self.on_sort(self.sort_key, self.sort_descending)
                return

    def _on_motion(self, event: tk.Event) -> None:
        index = int(self.canvas.canvasy(event.y) // self.ROW_HEIGHT)
        new_hover = index if 0 <= index < len(self.rows) else None
        if new_hover != self._hover_index:
            self._hover_index = new_hover
            self._redraw_rows()

    def _on_leave(self, _event: tk.Event) -> None:
        if self._hover_index is not None:
            self._hover_index = None
            self._redraw_rows()

    def _on_row_click(self, event: tk.Event) -> None:
        if not self.on_row_click:
            return
        index = int(self.canvas.canvasy(event.y) // self.ROW_HEIGHT)
        if 0 <= index < len(self.rows):
            self.on_row_click(self.rows[index])

    def _on_mousewheel(self, event: tk.Event) -> None:
        self.canvas.yview_scroll(int(-event.delta / 120), "units")

    @staticmethod
    def _ellipsize(text: str, max_characters: int) -> str:
        if max_characters <= 1 or len(text) <= max_characters:
            return text
        return text[: max_characters - 1] + "…"

    def _header_label(self, text: str, key: str) -> str:
        if self.sort_key != key:
            return text
        arrow = "▼" if self.sort_descending else "▲"
        return f"{text} {arrow}"

    def _redraw_header(self) -> None:
        self.header_canvas.delete("all")
        width = max(self.canvas.winfo_width(), self.header_canvas.winfo_width() - 16, 320)
        total_width = max(self.header_canvas.winfo_width(), width)
        name_x, _name_width, primary_right, secondary_right = self._layout_metrics(width)

        self.header_canvas.create_rectangle(0, 0, total_width, self.HEADER_HEIGHT, fill=CARD_ALT, outline="")
        self.header_canvas.create_text(
            14,
            self.HEADER_HEIGHT / 2,
            text=self._header_label("PID", "pid"),
            anchor="w",
            fill=CYAN if self.sort_key == "pid" else MUTED,
            font=(FONT, 8, "bold"),
        )
        self.header_canvas.create_text(
            name_x,
            self.HEADER_HEIGHT / 2,
            text=self._header_label("PROZESS", "name"),
            anchor="w",
            fill=CYAN if self.sort_key == "name" else MUTED,
            font=(FONT, 8, "bold"),
        )
        self.header_canvas.create_text(
            primary_right,
            self.HEADER_HEIGHT / 2,
            text=self._header_label(self.primary_title, self.primary_key),
            anchor="e",
            fill=CYAN if self.sort_key == self.primary_key else MUTED,
            font=(FONT, 8, "bold"),
        )

        self._header_hitboxes = [
            (0, name_x - 6, "pid"),
            (name_x - 6, primary_right - 78, "name"),
            (primary_right - 78, primary_right + 10, self.primary_key),
        ]

        if self.secondary_title:
            self.header_canvas.create_text(
                secondary_right,
                self.HEADER_HEIGHT / 2,
                text=self._header_label(self.secondary_title, self.secondary_key),
                anchor="e",
                fill=CYAN if self.sort_key == self.secondary_key else MUTED,
                font=(FONT, 8, "bold"),
            )
            self._header_hitboxes.append((primary_right + 10, total_width, self.secondary_key))

        self.header_canvas.create_line(
            0,
            self.HEADER_HEIGHT - 1,
            total_width,
            self.HEADER_HEIGHT - 1,
            fill=BORDER,
            width=1,
        )

    def redraw(self) -> None:
        self._redraw_header()
        self._redraw_rows()

    def _redraw_rows(self) -> None:
        self.canvas.delete("all")
        width = max(self.canvas.winfo_width(), 320)
        row_count = max(len(self.rows), 1)
        total_height = row_count * self.ROW_HEIGHT
        self.canvas.configure(scrollregion=(0, 0, width, total_height))

        name_x, name_width, primary_right, secondary_right = self._layout_metrics(width)

        if not self.rows:
            self.canvas.create_text(
                width / 2,
                self.ROW_HEIGHT / 2,
                text="Keine passenden Daten verfügbar",
                anchor="center",
                fill=MUTED,
                font=(FONT, 9),
            )
            return

        for index, row in enumerate(self.rows):
            y = index * self.ROW_HEIGHT
            center_y = y + self.ROW_HEIGHT / 2
            background = _blend_color(CARD_ALT, CARD, 0.55) if index % 2 == 0 else CARD
            if self._hover_index == index:
                background = CARD_HOVER

            self.canvas.create_rectangle(
                0,
                y,
                width,
                y + self.ROW_HEIGHT,
                fill=background,
                outline="",
            )
            _draw_rounded_rect(
                self.canvas,
                3,
                y + 8,
                6,
                y + self.ROW_HEIGHT - 8,
                1.5,
                fill=row.primary_color,
                outline="",
            )
            self.canvas.create_line(
                0,
                y + self.ROW_HEIGHT,
                width,
                y + self.ROW_HEIGHT,
                fill=BORDER,
                width=1,
            )

            self.canvas.create_text(
                14,
                center_y,
                text=row.pid,
                anchor="w",
                fill=MUTED,
                font=(MONO_FONT, 8),
            )
            max_characters = max(int(name_width / 7.2), 8)
            self.canvas.create_text(
                name_x,
                center_y,
                text=self._ellipsize(row.name, max_characters),
                anchor="w",
                fill=TEXT,
                font=(FONT, 9, "bold"),
            )

            # Hauptwert und Mini-Balken
            self.canvas.create_text(
                primary_right,
                y + 12,
                text=row.primary_text,
                anchor="e",
                fill=row.primary_color,
                font=(MONO_FONT, 8, "bold"),
            )
            bar_width = 56
            bar_x = primary_right - bar_width
            _draw_rounded_rect(
                self.canvas,
                bar_x,
                y + 23,
                primary_right,
                y + 27,
                2,
                fill=CARD_ALT,
                outline="",
            )
            fill_width = bar_width * max(0.0, min(100.0, row.primary_percent)) / 100.0
            if fill_width >= 2:
                _draw_rounded_rect(
                    self.canvas,
                    bar_x,
                    y + 23,
                    bar_x + max(4.0, fill_width),
                    y + 27,
                    2,
                    fill=row.primary_color,
                    outline="",
                )

            if self.secondary_title:
                self.canvas.create_text(
                    secondary_right,
                    y + 12,
                    text=row.secondary_text,
                    anchor="e",
                    fill=row.secondary_color,
                    font=(MONO_FONT, 8, "bold"),
                )
                bar_x = secondary_right - bar_width
                _draw_rounded_rect(
                    self.canvas,
                    bar_x,
                    y + 23,
                    secondary_right,
                    y + 27,
                    2,
                    fill=CARD_ALT,
                    outline="",
                )
                fill_width = bar_width * max(0.0, min(100.0, row.secondary_percent)) / 100.0
                if fill_width >= 2:
                    _draw_rounded_rect(
                        self.canvas,
                        bar_x,
                        y + 23,
                        bar_x + max(4.0, fill_width),
                        y + 27,
                        2,
                        fill=row.secondary_color,
                        outline="",
                    )


class DashboardApp:
    INTERVAL_OPTIONS = (0.5, 1.0, 2.0, 5.0)
    MAX_PROCESS_ROWS = 25

    def __init__(self, root: tk.Tk) -> None:
        self.root = root
        self.root.title("Linux System Dashboard")
        self.root.geometry("1320x920")
        self.root.minsize(1100, 780)
        self.root.configure(bg=BG)

        icon_path = Path(__file__).resolve().parent / "assets" / "icon.png"
        if icon_path.exists():
            self._icon_image = tk.PhotoImage(file=str(icon_path))
            self.root.iconphoto(True, self._icon_image)
        else:
            self._icon_image = None

        self.collector = SystemCollector(interval=1.0)
        self.latest_snapshot: Snapshot | None = None
        self._paused = False
        self._selected_interval = 1.0
        self._history_mode = "cpu_ram"
        self._history: dict[str, deque[float]] = {
            key: deque(maxlen=60) for key in ("cpu", "ram", "gpu", "vram", "net_down", "net_up")
        }
        self._active_process_tab = "cpu"
        self._cpu_sort: tuple[str, bool] = ("cpu", True)
        self._vram_sort: tuple[str, bool] = ("vram", True)
        self.process_search_var = tk.StringVar()
        self._toast_until = 0.0
        self._toast_text = ""

        self._core_widgets: list[tuple[tk.Label, ModernBar]] = []
        self._disk_widgets: list[dict[str, object]] = []

        self._configure_styles()
        self._build_header()
        self._build_layout()
        self._build_process_table()
        self._build_statusbar()

        self.process_search_var.trace_add("write", lambda *_args: self._refresh_process_views())
        self.root.bind("<space>", self._on_space_key)
        self.root.bind("<Control-f>", self._focus_search)
        self.root.bind("<slash>", self._on_slash_key)
        self.root.bind("<Escape>", self._on_escape_key)
        self.root.bind("1", lambda e: self._on_hotkey_history(e, "cpu_ram"))
        self.root.bind("2", lambda e: self._on_hotkey_history(e, "gpu_vram"))
        self.root.bind("3", lambda e: self._on_hotkey_history(e, "network"))
        self.root.protocol("WM_DELETE_WINDOW", self.on_close)
        self.collector.start()
        self.root.after(50, self.poll_collector)

    @staticmethod
    def _configure_styles() -> None:
        style = ttk.Style()
        style.theme_use("clam")

        style.configure("TFrame", background=BG)
        style.configure("Card.TFrame", background=CARD)
        style.configure("CardAlt.TFrame", background=CARD_ALT)
        style.configure("Header.TFrame", background=BG)
        style.configure("TLabel", background=CARD, foreground=TEXT, font=(FONT, 10))
        style.configure("Muted.TLabel", background=CARD, foreground=MUTED, font=(FONT, 9))

        style.configure(
            "Vertical.TScrollbar",
            background=BORDER_LIGHT,
            troughcolor=CARD,
            bordercolor=CARD,
            arrowcolor=MUTED,
        )

    def _card(self, parent: tk.Misc, title: str, accent: str = CYAN) -> RoundedCard:
        return RoundedCard(parent, title=title, accent=accent, radius=12)

    def _build_header(self) -> None:
        header = tk.Frame(self.root, bg=BG)
        header.pack(fill="x", padx=22, pady=(16, 12))

        left_box = tk.Frame(header, bg=BG)
        left_box.pack(side="left")

        title_row = tk.Frame(left_box, bg=BG)
        title_row.pack(anchor="w")

        tk.Label(
            title_row,
            text="System Dashboard",
            bg=BG,
            fg=TEXT,
            font=(FONT, 15, "bold"),
        ).pack(side="left")

        host_pill = tk.Frame(title_row, bg=CARD_ALT, highlightbackground=BORDER, highlightthickness=1)
        host_pill.pack(side="left", padx=(12, 0))
        tk.Label(
            host_pill,
            text=f"{platform.node()}  ·  {linux_distribution()}",
            bg=CARD_ALT,
            fg=MUTED,
            font=(FONT, 8, "bold"),
            padx=10,
            pady=3,
        ).pack()

        right_box = tk.Frame(header, bg=BG)
        right_box.pack(side="right")

        self.status_pill = tk.Frame(
            right_box,
            bg=_blend_color(GREEN, BG, 0.14),
            highlightbackground=_blend_color(GREEN, BG, 0.35),
            highlightthickness=1,
        )
        self.status_pill.pack(side="left", padx=(0, 10))
        self.status_label = tk.Label(
            self.status_pill,
            text="●  Verbinde …",
            bg=_blend_color(GREEN, BG, 0.14),
            fg=MUTED,
            font=(FONT, 8, "bold"),
            padx=10,
            pady=4,
        )
        self.status_label.pack()

        interval_wrap = tk.Frame(right_box, bg=BG)
        interval_wrap.pack(side="left", padx=(0, 10))
        tk.Label(
            interval_wrap,
            text="Intervall",
            bg=BG,
            fg=SUBTLE,
            font=(FONT, 8, "bold"),
        ).pack(side="left", padx=(0, 6))
        self.interval_control = SegmentedControl(
            interval_wrap,
            options=[(sec, f"{sec:g}s") for sec in self.INTERVAL_OPTIONS],
            selected=self._selected_interval,
            on_change=lambda val: self._select_interval(float(val)),
            padx=8,
            pady=3,
        )
        self.interval_control.pack(side="left")

        self.pause_button = tk.Label(
            right_box,
            text="❚❚  Pause",
            bg=CARD_ALT,
            fg=TEXT,
            font=(FONT, 8, "bold"),
            cursor="hand2",
            padx=12,
            pady=5,
            highlightbackground=BORDER_LIGHT,
            highlightthickness=1,
        )
        self.pause_button.pack(side="left")
        self.pause_button.bind("<Button-1>", lambda _event: self._toggle_pause())
        self.pause_button.bind("<Enter>", lambda _e: self.pause_button.configure(bg=CARD_HOVER))
        self.pause_button.bind("<Leave>", lambda _e: self.pause_button.configure(bg=CARD_ALT))

    def _focus_search(self, _event: tk.Event | None = None) -> str:
        self.search_entry.focus_set()
        self.search_entry.select_range(0, "end")
        return "break"

    def _on_slash_key(self, event: tk.Event) -> str | None:
        if isinstance(self.root.focus_get(), tk.Entry):
            return None
        return self._focus_search(event)

    def _on_escape_key(self, _event: tk.Event) -> None:
        if self.process_search_var.get():
            self.process_search_var.set("")
        self.root.focus_set()

    def _on_hotkey_history(self, _event: tk.Event, mode: str) -> None:
        if isinstance(self.root.focus_get(), tk.Entry):
            return
        self.history_control.select(mode, notify=True)

    def _on_space_key(self, _event: tk.Event) -> None:
        if isinstance(self.root.focus_get(), tk.Entry):
            return
        self._toggle_pause()

    def _toggle_pause(self) -> None:
        self._paused = not self._paused
        self.collector.set_paused(self._paused)
        if self._paused:
            pill_bg = _blend_color(ORANGE, BG, 0.14)
            pill_border = _blend_color(ORANGE, BG, 0.35)
            self.status_pill.configure(bg=pill_bg, highlightbackground=pill_border)
            self.status_label.configure(text="❚❚  Pausiert", bg=pill_bg, fg=ORANGE)
            self.pause_button.configure(text="▶  Weiter", fg=GREEN)
        else:
            pill_bg = _blend_color(GREEN, BG, 0.14)
            pill_border = _blend_color(GREEN, BG, 0.35)
            self.status_pill.configure(bg=pill_bg, highlightbackground=pill_border)
            self.status_label.configure(text="●  Live", bg=pill_bg, fg=GREEN)
            self.pause_button.configure(text="❚❚  Pause", fg=TEXT)

    def _select_interval(self, seconds: float) -> None:
        self._selected_interval = seconds
        self.collector.set_interval(seconds)

    def _build_layout(self) -> None:
        content = tk.Frame(self.root, bg=BG)
        content.pack(fill="both", expand=True, padx=22, pady=(0, 12))
        content.columnconfigure(0, weight=13, uniform="main")
        content.columnconfigure(1, weight=7, minsize=390, uniform="main")
        content.rowconfigure(0, weight=1)

        left = tk.Frame(content, bg=BG)
        left.grid(row=0, column=0, sticky="nsew", padx=(0, 8))
        right = tk.Frame(content, bg=BG)
        right.grid(row=0, column=1, sticky="nsew", padx=(8, 0))

        left.columnconfigure(0, weight=3, uniform="top_cards")
        left.columnconfigure(1, weight=2, uniform="top_cards")
        left.rowconfigure(0, weight=0)
        left.rowconfigure(1, weight=1)
        left.rowconfigure(2, weight=2)

        # CPU
        self.cpu_card = self._card(left, "PROZESSOR", CYAN)
        self.cpu_card.grid(row=0, column=0, sticky="nsew", padx=(0, 5))
        cpu_content = self.cpu_card.body
        cpu_content.columnconfigure(1, weight=1)

        self.cpu_gauge = ArcGauge(cpu_content, color=CYAN, subtitle="CPU", size=92)
        self.cpu_gauge.grid(row=0, column=0, rowspan=2, sticky="w", padx=(0, 12))

        self.cpu_model_label = tk.Label(
            cpu_content,
            text=self._cpu_model_short(),
            bg=CARD,
            fg=TEXT,
            font=(FONT, 9, "bold"),
            justify="left",
            anchor="sw",
            wraplength=260,
        )
        self.cpu_model_label.grid(row=0, column=1, sticky="sw", pady=(12, 2))
        self.cpu_cores_count = tk.Label(
            cpu_content,
            text=f"{psutil.cpu_count(logical=True) or 1} logische Kerne",
            bg=CARD,
            fg=MUTED,
            font=(FONT, 8),
            anchor="nw",
        )
        self.cpu_cores_count.grid(row=1, column=1, sticky="nw")

        tk.Label(cpu_content, text="AUSLASTUNG PRO KERN", bg=CARD, fg=SUBTLE, font=(FONT, 7, "bold")).grid(
            row=2, column=0, columnspan=2, sticky="w", pady=(8, 5)
        )
        self.cores_frame = tk.Frame(cpu_content, bg=CARD)
        self.cores_frame.grid(row=3, column=0, columnspan=2, sticky="ew")

        # RAM
        self.ram_card = self._card(left, "ARBEITSSPEICHER", GREEN)
        self.ram_card.grid(row=0, column=1, sticky="nsew", padx=(5, 0))
        ram_content = self.ram_card.body
        ram_content.columnconfigure(1, weight=1)

        self.ram_gauge = ArcGauge(ram_content, color=GREEN, subtitle="RAM", size=92)
        self.ram_gauge.grid(row=0, column=0, rowspan=2, sticky="w", padx=(0, 12))

        self.ram_absolute = tk.Label(
            ram_content,
            text="–",
            bg=CARD,
            fg=TEXT,
            font=(MONO_FONT, 11, "bold"),
            anchor="sw",
            justify="left",
        )
        self.ram_absolute.grid(row=0, column=1, sticky="sw", pady=(12, 2))

        self.ram_detail = tk.Label(
            ram_content,
            text="Verfügbar: –",
            bg=CARD,
            fg=MUTED,
            font=(FONT, 8),
            anchor="nw",
            justify="left",
        )
        self.ram_detail.grid(row=1, column=1, sticky="nw")

        self.swap_label = tk.Label(
            ram_content,
            text="Swap: –",
            bg=CARD,
            fg=MUTED,
            font=(FONT, 8),
        )
        self.swap_label.grid(row=2, column=0, columnspan=2, sticky="w", pady=(12, 5))
        self.swap_bar = ModernBar(ram_content, color=PURPLE, height=7, auto_color=True)
        self.swap_bar.grid(row=3, column=0, columnspan=2, sticky="ew")

        # Verlauf
        self.history_card = self._card(left, "LIVE-VERLAUF · 60 MESSPUNKTE", PURPLE)
        self.history_card.grid(row=1, column=0, columnspan=2, sticky="nsew", pady=(10, 0))
        self.history_control = SegmentedControl(
            self.history_card.header,
            options=[
                ("cpu_ram", "CPU & RAM"),
                ("gpu_vram", "GPU & VRAM"),
                ("network", "Netzwerk"),
            ],
            selected=self._history_mode,
            on_change=lambda key: self._select_history_mode(str(key)),
            padx=8,
            pady=2,
        )
        self.history_control.pack(side="right")

        history_content = self.history_card.body
        history_content.columnconfigure(0, weight=1)
        history_content.rowconfigure(0, weight=1)
        history_content.rowconfigure(1, weight=1)

        self.top_chart = Sparkline(history_content, CYAN, label="CPU", height=80)
        self.top_chart.grid(row=0, column=0, sticky="nsew", pady=(2, 4))
        self.bottom_chart = Sparkline(history_content, GREEN, label="RAM", height=80)
        self.bottom_chart.grid(row=1, column=0, sticky="nsew", pady=(4, 0))

        # Prozesse
        self.process_card = self._card(left, "PROZESSE", ORANGE)
        self.process_card.grid(row=2, column=0, columnspan=2, sticky="nsew", pady=(10, 0))
        self.process_content = self.process_card.body

        # Festplatten
        self.disk_card = self._card(right, "FESTPLATTEN", ORANGE)
        self.disk_card.pack(fill="x")
        self.disk_content = self.disk_card.body
        self.disk_content.columnconfigure(0, weight=1)

        self.disk_partitions_frame = tk.Frame(self.disk_content, bg=CARD)
        self.disk_partitions_frame.grid(row=0, column=0, sticky="ew")
        self.disk_partitions_frame.columnconfigure(0, weight=1)

        disk_io_frame = tk.Frame(self.disk_content, bg=CARD)
        disk_io_frame.grid(row=1, column=0, sticky="ew", pady=(4, 0))
        disk_io_frame.columnconfigure(0, weight=1)
        disk_io_frame.columnconfigure(1, weight=1)

        read_box = tk.Frame(disk_io_frame, bg=CARD_ALT, highlightbackground=BORDER, highlightthickness=1)
        read_box.grid(row=0, column=0, sticky="nsew", padx=(0, 5))
        write_box = tk.Frame(disk_io_frame, bg=CARD_ALT, highlightbackground=BORDER, highlightthickness=1)
        write_box.grid(row=0, column=1, sticky="nsew", padx=(5, 0))
        tk.Label(read_box, text="↓ LESEN", bg=CARD_ALT, fg=SUBTLE, font=(FONT, 7, "bold")).pack(
            anchor="w", padx=10, pady=(6, 1)
        )
        self.disk_read_label = tk.Label(read_box, text="–", bg=CARD_ALT, fg=ORANGE, font=(MONO_FONT, 10, "bold"))
        self.disk_read_label.pack(anchor="w", padx=10, pady=(0, 6))
        tk.Label(write_box, text="↑ SCHREIBEN", bg=CARD_ALT, fg=SUBTLE, font=(FONT, 7, "bold")).pack(
            anchor="w", padx=10, pady=(6, 1)
        )
        self.disk_write_label = tk.Label(write_box, text="–", bg=CARD_ALT, fg=PURPLE, font=(MONO_FONT, 10, "bold"))
        self.disk_write_label.pack(anchor="w", padx=10, pady=(0, 6))

        # Netzwerk
        self.network_card = self._card(right, "NETZWERK", CYAN)
        self.network_card.pack(fill="x", pady=(10, 0))
        network_content = self.network_card.body
        network_content.columnconfigure(0, weight=1)
        network_content.columnconfigure(1, weight=1)

        down_box = tk.Frame(network_content, bg=CARD_ALT, highlightbackground=BORDER, highlightthickness=1)
        down_box.grid(row=0, column=0, sticky="nsew", padx=(0, 5))
        up_box = tk.Frame(network_content, bg=CARD_ALT, highlightbackground=BORDER, highlightthickness=1)
        up_box.grid(row=0, column=1, sticky="nsew", padx=(5, 0))
        tk.Label(down_box, text="↓ DOWNLOAD", bg=CARD_ALT, fg=SUBTLE, font=(FONT, 7, "bold")).pack(
            anchor="w", padx=10, pady=(8, 2)
        )
        self.net_down_label = tk.Label(down_box, text="–", bg=CARD_ALT, fg=CYAN, font=(MONO_FONT, 11, "bold"))
        self.net_down_label.pack(anchor="w", padx=10, pady=(0, 8))
        tk.Label(up_box, text="↑ UPLOAD", bg=CARD_ALT, fg=SUBTLE, font=(FONT, 7, "bold")).pack(
            anchor="w", padx=10, pady=(8, 2)
        )
        self.net_up_label = tk.Label(up_box, text="–", bg=CARD_ALT, fg=GREEN, font=(MONO_FONT, 11, "bold"))
        self.net_up_label.pack(anchor="w", padx=10, pady=(0, 8))

        self.net_total_label = tk.Label(
            network_content,
            text="Gesamt: ↓ –    ↑ –",
            bg=CARD,
            fg=MUTED,
            font=(FONT, 8),
        )
        self.net_total_label.grid(row=1, column=0, columnspan=2, sticky="w", pady=(8, 0))

        # Grafikkarte
        self.gpu_card = self._card(right, "GRAFIKKARTE", RED)
        self.gpu_card.pack(fill="x", pady=(10, 0))
        gpu_content = self.gpu_card.body
        gpu_content.columnconfigure(0, weight=1)
        gpu_content.columnconfigure(1, weight=0)

        self.gpu_name = tk.Label(
            gpu_content,
            text="Keine kompatible GPU erkannt",
            bg=CARD,
            fg=MUTED,
            font=(FONT, 8, "bold"),
            anchor="w",
            justify="left",
            wraplength=340,
        )
        self.gpu_name.grid(row=0, column=0, columnspan=2, sticky="ew")

        self.vram_value = tk.Label(
            gpu_content,
            text="–",
            bg=CARD,
            fg=TEXT,
            font=(MONO_FONT, 12, "bold"),
            anchor="w",
        )
        self.vram_value.grid(row=1, column=0, sticky="w", padx=(0, 8), pady=(6, 0))
        self.gpu_temp_value = tk.Label(
            gpu_content,
            text="–",
            bg=CARD,
            fg=RED,
            font=(MONO_FONT, 11, "bold"),
            anchor="e",
        )
        self.gpu_temp_value.grid(row=1, column=1, sticky="e", pady=(6, 0))

        self.vram_bar = ModernBar(gpu_content, color=RED, height=8, auto_color=True)
        self.vram_bar.grid(row=2, column=0, columnspan=2, sticky="ew", pady=(7, 0))
        self.gpu_detail = tk.Label(
            gpu_content,
            text="VRAM: –    GPU: –",
            bg=CARD,
            fg=MUTED,
            font=(FONT, 8),
        )
        self.gpu_detail.grid(row=3, column=0, columnspan=2, sticky="w", pady=(7, 0))
        self.gpu_metrics_label = tk.Label(
            gpu_content,
            text="GPU –    VRAM –\n– W    – RPM    – mV",
            bg=CARD,
            fg=SUBTLE,
            font=(MONO_FONT, 8),
            justify="left",
        )
        self.gpu_metrics_label.grid(row=4, column=0, columnspan=2, sticky="w", pady=(5, 0))

        # Systeminformationen
        self.system_card = self._card(right, "SYSTEM & SENSOREN", PURPLE)
        self.system_card.pack(fill="both", expand=True, pady=(10, 0))
        system_content = self.system_card.body
        system_content.columnconfigure(0, weight=1)
        self.system_labels: dict[str, tk.Label] = {}

        system_rows = [
            ("Betriebssystem", linux_distribution()),
            ("Kernel", platform.release()),
            ("Laufzeit", "–"),
        ]
        for index, (key, value) in enumerate(system_rows):
            tk.Label(system_content, text=key, bg=CARD, fg=MUTED, font=(FONT, 8)).grid(
                row=index, column=0, sticky="w", pady=2
            )
            label = tk.Label(
                system_content,
                text=value,
                bg=CARD,
                fg=TEXT,
                font=(FONT, 8, "bold"),
                anchor="e",
                justify="right",
                wraplength=220,
            )
            label.grid(row=index, column=1, sticky="e", padx=(10, 0), pady=2)
            self.system_labels[key] = label

        tk.Frame(system_content, bg=BORDER, height=1).grid(
            row=3, column=0, columnspan=2, sticky="ew", pady=8
        )
        tk.Label(
            system_content,
            text="TEMPERATUREN",
            bg=CARD,
            fg=SUBTLE,
            font=(FONT, 7, "bold"),
        ).grid(row=4, column=0, columnspan=2, sticky="w", pady=(0, 4))

        self.temperature_widgets: list[tuple[tk.Label, tk.Label]] = []
        for index in range(5):
            name_label = tk.Label(system_content, text="", bg=CARD, fg=MUTED, font=(FONT, 8))
            name_label.grid(row=5 + index, column=0, sticky="w", pady=1)
            value_label = tk.Label(
                system_content,
                text="",
                bg=CARD_ALT,
                fg=TEXT,
                font=(MONO_FONT, 8, "bold"),
                anchor="e",
                padx=7,
                pady=1,
            )
            value_label.grid(row=5 + index, column=1, sticky="e", padx=(10, 0), pady=1)
            self.temperature_widgets.append((name_label, value_label))

    def _select_history_mode(self, mode: str) -> None:
        self._history_mode = mode
        self._redraw_history_charts()

    def _redraw_history_charts(self) -> None:
        if self._history_mode == "cpu_ram":
            self.top_chart.set_series(self._history["cpu"], CYAN, label="CPU", auto_scale=False)
            self.bottom_chart.set_series(self._history["ram"], GREEN, label="RAM", auto_scale=False)
        elif self._history_mode == "gpu_vram":
            self.top_chart.set_series(self._history["gpu"], ORANGE, label="GPU", auto_scale=False)
            self.bottom_chart.set_series(self._history["vram"], RED, label="VRAM", auto_scale=False)
        else:
            self.top_chart.set_series(
                self._history["net_down"],
                CYAN,
                label="Download",
                auto_scale=True,
                min_scale=65536.0,
                value_formatter=format_rate,
            )
            self.bottom_chart.set_series(
                self._history["net_up"],
                GREEN,
                label="Upload",
                auto_scale=True,
                min_scale=65536.0,
                value_formatter=format_rate,
            )

    @staticmethod
    def _cpu_model_short() -> str:
        try:
            with open("/proc/cpuinfo", "r", encoding="utf-8") as cpuinfo:
                for line in cpuinfo:
                    if line.lower().startswith("model name"):
                        model = line.split(":", 1)[1].strip()
                        return model.replace("(R)", "").replace("(TM)", "").replace("CPU", "").strip()
        except OSError:
            pass
        return platform.processor() or "CPU"

    def _build_process_table(self) -> None:
        self.process_count_label = tk.Label(
            self.process_card.header,
            text="TOP 25",
            bg=CARD,
            fg=MUTED,
            font=(MONO_FONT, 8, "bold"),
        )
        self.process_count_label.pack(side="right")

        self.process_tab_bar = tk.Frame(self.process_content, bg=CARD)
        self.process_tab_bar.pack(fill="x", pady=(0, 8))

        self.process_tab_control = SegmentedControl(
            self.process_tab_bar,
            options=[
                ("cpu", "CPU-Prozesse"),
                ("vram", "VRAM-Prozesse"),
            ],
            selected=self._active_process_tab,
            on_change=lambda key: self._select_process_tab(str(key)),
            padx=12,
            pady=4,
        )
        self.process_tab_control.pack(side="left")

        search_box = tk.Frame(
            self.process_tab_bar,
            bg=CARD_ALT,
            highlightbackground=BORDER,
            highlightthickness=1,
        )
        search_box.pack(side="right", fill="y")
        tk.Label(search_box, text="⌕", bg=CARD_ALT, fg=MUTED, font=(FONT, 9)).pack(
            side="left", padx=(8, 4)
        )
        self.search_entry = tk.Entry(
            search_box,
            textvariable=self.process_search_var,
            bg=CARD_ALT,
            fg=TEXT,
            insertbackground=CYAN,
            relief="flat",
            width=20,
            font=(FONT, 8),
        )
        self.search_entry.pack(side="left", pady=3)
        clear_btn = tk.Label(
            search_box,
            text="×",
            bg=CARD_ALT,
            fg=MUTED,
            font=(FONT, 10, "bold"),
            cursor="hand2",
            padx=6,
        )
        clear_btn.pack(side="left")
        clear_btn.bind("<Button-1>", lambda _event: self.process_search_var.set(""))
        clear_btn.bind("<Enter>", lambda _e: clear_btn.configure(fg=TEXT))
        clear_btn.bind("<Leave>", lambda _e: clear_btn.configure(fg=MUTED))

        self.process_pages = tk.Frame(self.process_content, bg=CARD, height=190)
        self.process_pages.pack(fill="both", expand=True)
        self.process_pages.pack_propagate(False)

        self.cpu_tab = tk.Frame(self.process_pages, bg=CARD)
        self.vram_tab = tk.Frame(self.process_pages, bg=CARD)

        self.process_list = ProcessList(
            self.cpu_tab,
            primary_title="CPU %",
            primary_color=CYAN,
            primary_key="cpu",
            secondary_title="RAM %",
            secondary_color=GREEN,
            secondary_key="ram",
            sort_key=self._cpu_sort[0],
            sort_descending=self._cpu_sort[1],
            on_sort=self._on_cpu_sort,
            on_row_click=self._on_process_click,
        )
        self.process_list.pack(fill="both", expand=True)

        self.vram_list = ProcessList(
            self.vram_tab,
            primary_title="VRAM (ca.)",
            primary_color=RED,
            primary_key="vram",
            secondary_title="Anteil",
            secondary_color=PURPLE,
            secondary_key="share",
            sort_key=self._vram_sort[0],
            sort_descending=self._vram_sort[1],
            on_sort=self._on_vram_sort,
            on_row_click=self._on_process_click,
        )
        self.vram_list.pack(fill="both", expand=True)

        self._select_process_tab("cpu")

    def _on_process_click(self, row: ProcessListRow) -> None:
        self.root.clipboard_clear()
        self.root.clipboard_append(row.pid)
        self._toast_text = f"✓ PID {row.pid} ({row.name}) in Zwischenablage kopiert"
        self._toast_until = time.monotonic() + 3.0
        self.footer_label.configure(text=self._toast_text, fg=CYAN)

    def _on_cpu_sort(self, key: str, descending: bool) -> None:
        self._cpu_sort = (key, descending)
        self._refresh_process_views()

    def _on_vram_sort(self, key: str, descending: bool) -> None:
        self._vram_sort = (key, descending)
        self._refresh_process_views()

    def _select_process_tab(self, selected: str) -> None:
        self._active_process_tab = selected
        self.cpu_tab.pack_forget()
        self.vram_tab.pack_forget()
        if selected == "cpu":
            self.cpu_tab.pack(fill="both", expand=True)
        else:
            self.vram_tab.pack(fill="both", expand=True)
        self._refresh_process_views()

    def _build_statusbar(self) -> None:
        statusbar = tk.Frame(self.root, bg=CARD, highlightbackground=BORDER, highlightthickness=1)
        statusbar.pack(fill="x", side="bottom")
        self.footer_label = tk.Label(
            statusbar,
            text="Live-Daten werden gesammelt …",
            bg=CARD,
            fg=MUTED,
            font=(FONT, 8),
            anchor="w",
        )
        self.footer_label.pack(fill="x", padx=22, pady=7)

    def _ensure_core_widgets(self, core_count: int) -> None:
        while len(self._core_widgets) < core_count:
            index = len(self._core_widgets)
            row = index // 4
            column = index % 4

            cell = tk.Frame(self.cores_frame, bg=CARD)
            cell.grid(row=row, column=column, sticky="ew", padx=(0, 8), pady=2)
            cell.columnconfigure(0, weight=1)

            header = tk.Frame(cell, bg=CARD)
            header.grid(row=0, column=0, sticky="ew")
            name = tk.Label(header, text=f"C{index + 1}", bg=CARD, fg=SUBTLE, font=(MONO_FONT, 7, "bold"))
            name.pack(side="left")
            value = tk.Label(header, text="–", bg=CARD, fg=TEXT, font=(MONO_FONT, 7, "bold"), anchor="e")
            value.pack(side="right")

            bar = ModernBar(cell, color=CYAN, height=5, auto_color=True)
            bar.grid(row=1, column=0, sticky="ew", pady=(2, 0))
            self._core_widgets.append((value, bar))

        for column in range(4):
            self.cores_frame.columnconfigure(column, weight=1, uniform="cores")

    def _ensure_disk_widgets(self, count: int) -> None:
        while len(self._disk_widgets) < count:
            index = len(self._disk_widgets)
            frame = tk.Frame(self.disk_partitions_frame, bg=CARD)
            frame.grid(row=index, column=0, sticky="ew", pady=(0, 9))
            frame.columnconfigure(0, weight=1)

            title = tk.Label(frame, text="–", bg=CARD, fg=TEXT, font=(FONT, 9, "bold"), anchor="w")
            title.grid(row=0, column=0, sticky="w")
            percent = tk.Label(frame, text="–", bg=CARD, fg=ORANGE, font=(MONO_FONT, 9, "bold"), anchor="e")
            percent.grid(row=0, column=1, sticky="e")

            bar = ModernBar(frame, color=ORANGE, height=7, auto_color=True)
            bar.grid(row=1, column=0, columnspan=2, sticky="ew", pady=4)

            detail = tk.Label(frame, text="–", bg=CARD, fg=SUBTLE, font=(FONT, 8), anchor="w")
            detail.grid(row=2, column=0, columnspan=2, sticky="w")

            self._disk_widgets.append(
                {"frame": frame, "title": title, "percent": percent, "bar": bar, "detail": detail}
            )

    def poll_collector(self) -> None:
        snapshot = self.collector.get_snapshot(block=False)
        if snapshot is not None and not self._paused:
            self.latest_snapshot = snapshot
            self.update_dashboard(snapshot)
        self.root.after(100, self.poll_collector)

    def _refresh_process_views(self) -> None:
        if self.latest_snapshot is None:
            return
        snapshot = self.latest_snapshot
        query = self.process_search_var.get()

        # CPU-Prozesse
        cpu_filtered = filter_and_sort_processes(
            snapshot.processes,
            query=query,
            sort_key=self._cpu_sort[0],
            descending=self._cpu_sort[1],
        )
        cpu_rows: list[ProcessListRow] = []
        for process in cpu_filtered[: self.MAX_PROCESS_ROWS]:
            cpu_color = RED if process.cpu_percent >= 50 else ORANGE if process.cpu_percent >= 20 else CYAN
            cpu_rows.append(
                ProcessListRow(
                    pid=str(process.pid),
                    name=process.name,
                    primary_text=f"{process.cpu_percent:.1f} %",
                    primary_percent=process.cpu_percent,
                    primary_color=cpu_color,
                    secondary_text=f"{process.memory_percent:.1f} %",
                    secondary_percent=process.memory_percent,
                    secondary_color=GREEN,
                )
            )
        self.process_list.set_rows(cpu_rows)

        # VRAM-Prozesse
        vram_filtered = filter_and_sort_vram_processes(
            snapshot.vram_processes,
            query=query,
            sort_key=self._vram_sort[0],
            descending=self._vram_sort[1],
        )
        vram_rows: list[ProcessListRow] = []
        total_vram = snapshot.gpu.vram_total if snapshot.gpu else 0
        for process in vram_filtered[: self.MAX_PROCESS_ROWS]:
            percent = process.vram_used / total_vram * 100.0 if total_vram else 0.0
            vram_rows.append(
                ProcessListRow(
                    pid=str(process.pid),
                    name=process.name,
                    primary_text=format_bytes(process.vram_used),
                    primary_percent=percent,
                    primary_color=RED,
                    secondary_text=f"{percent:.1f} %",
                    secondary_percent=percent,
                    secondary_color=PURPLE,
                )
            )
        self.vram_list.set_rows(vram_rows)

        # Zähler im Karten-Header
        if self._active_process_tab == "cpu":
            shown = min(len(cpu_filtered), self.MAX_PROCESS_ROWS)
            total = len(snapshot.processes)
            if query.strip():
                self.process_count_label.configure(text=f"{len(cpu_filtered)} TREFFER / {total}")
            else:
                self.process_count_label.configure(text=f"TOP {shown} / {total}")
        else:
            shown = min(len(vram_filtered), self.MAX_PROCESS_ROWS)
            total = len(snapshot.vram_processes)
            if query.strip():
                self.process_count_label.configure(text=f"{len(vram_filtered)} TREFFER / {total}")
            else:
                self.process_count_label.configure(text=f"{shown} AKTIV" if total else "KEINE")

    def update_dashboard(self, snapshot: Snapshot) -> None:
        live_bg = _blend_color(GREEN, BG, 0.14)
        live_border = _blend_color(GREEN, BG, 0.35)
        self.status_pill.configure(bg=live_bg, highlightbackground=live_border)
        self.status_label.configure(text="●  Live", bg=live_bg, fg=GREEN)

        if time.monotonic() >= self._toast_until:
            self.footer_label.configure(
                text=(
                    f"Letzte Messung: {time.strftime('%H:%M:%S', time.localtime(snapshot.timestamp))}"
                    f"   ·   Intervall: {self._selected_interval:g}s"
                    f"   ·   Leertaste: Pause   ·   / Suche   ·   1-3 Verlauf   ·   Klick: PID kopieren"
                    f"   ·   psutil {psutil.__version__}"
                ),
                fg=MUTED,
            )

        # CPU
        self.cpu_gauge.set_value(snapshot.cpu_total)
        self._ensure_core_widgets(len(snapshot.cpu_per_core))
        for value_label, bar in self._core_widgets:
            bar.set_value(0)
            value_label.configure(text="–")
        for index, usage in enumerate(snapshot.cpu_per_core):
            value_label, bar = self._core_widgets[index]
            bar.set_value(usage)
            value_label.configure(text=f"{usage:.0f}%")

        # RAM
        self.ram_gauge.set_value(snapshot.ram_percent)
        self.ram_absolute.configure(
            text=f"{format_bytes(snapshot.ram_used)} /\n{format_bytes(snapshot.ram_total)}"
        )
        self.ram_detail.configure(
            text=f"Verfügbar: {format_bytes(snapshot.ram_available)}"
        )
        self.swap_label.configure(
            text=f"Swap: {format_bytes(snapshot.swap_used)} / {format_bytes(snapshot.swap_total)}"
            f"  ({snapshot.swap_percent:.1f} %)"
        )
        self.swap_bar.set_value(snapshot.swap_percent)

        # Festplatten + Disk-I/O
        self._ensure_disk_widgets(len(snapshot.disks))
        for index, widgets in enumerate(self._disk_widgets):
            frame = widgets["frame"]
            if index >= len(snapshot.disks):
                frame.grid_remove()  # type: ignore[attr-defined]
                continue
            disk = snapshot.disks[index]
            frame.grid()  # type: ignore[attr-defined]
            dev_short = disk.device.replace("/dev/", "")
            widgets["title"].configure(text=f"{disk.mountpoint}  ·  {dev_short}")  # type: ignore[attr-defined]
            widgets["percent"].configure(text=f"{disk.percent:.1f} %")  # type: ignore[attr-defined]
            widgets["bar"].set_value(disk.percent)  # type: ignore[attr-defined]
            widgets["detail"].configure(  # type: ignore[attr-defined]
                text=f"{format_bytes(disk.used)} von {format_bytes(disk.total)} belegt  ·  {disk.fstype}"
            )
        self.disk_read_label.configure(text=format_rate(snapshot.disk_read_rate))
        self.disk_write_label.configure(text=format_rate(snapshot.disk_write_rate))

        # Grafikkarte und VRAM
        gpu_util = 0.0
        vram_percent = 0.0
        if snapshot.gpu:
            gpu = snapshot.gpu
            gpu_util = gpu.utilization
            vram_percent = gpu.vram_used / gpu.vram_total * 100.0 if gpu.vram_total else 0.0
            self.gpu_name.configure(text=gpu.name)
            self.vram_value.configure(
                text=f"{format_bytes(gpu.vram_used)} / {format_bytes(gpu.vram_total)}"
            )
            self.vram_bar.set_value(vram_percent)
            if gpu.temperature is None:
                self.gpu_temp_value.configure(text="Temp. –", fg=MUTED)
            else:
                color = RED if gpu.temperature >= 85 else ORANGE if gpu.temperature >= 70 else GREEN
                self.gpu_temp_value.configure(text=f"{gpu.temperature:.0f} °C", fg=color)
            self.gpu_detail.configure(
                text=f"VRAM: {vram_percent:.1f} %    GPU: {gpu.utilization:.0f} %"
            )
            core_clock = f"{gpu.core_clock_mhz:.0f} MHz" if gpu.core_clock_mhz is not None else "–"
            memory_clock = (
                f"{gpu.memory_clock_mhz:.0f} MHz" if gpu.memory_clock_mhz is not None else "–"
            )
            power = f"{gpu.power_watts:.1f} W" if gpu.power_watts is not None else "–"
            fan = f"{gpu.fan_rpm:.0f} RPM" if gpu.fan_rpm is not None else "–"
            voltage = f"{gpu.voltage_mv:.0f} mV" if gpu.voltage_mv is not None else "–"
            self.gpu_metrics_label.configure(
                text=f"GPU {core_clock}    VRAM {memory_clock}\n{power}    {fan}    {voltage}"
            )
        else:
            self.gpu_name.configure(text="Keine kompatible GPU erkannt")
            self.vram_value.configure(text="–")
            self.vram_bar.set_value(0)
            self.gpu_temp_value.configure(text="–", fg=MUTED)
            self.gpu_detail.configure(text="VRAM: –    GPU: –")
            self.gpu_metrics_label.configure(text="GPU –    VRAM –\n– W    – RPM    – mV")

        # Temperaturen
        for index, (name_label, value_label) in enumerate(self.temperature_widgets):
            if index >= len(snapshot.temperatures):
                name_label.grid_remove()
                value_label.grid_remove()
                continue
            sensor = snapshot.temperatures[index]
            name_label.grid(row=5 + index, column=0, sticky="w", pady=2)
            value_label.grid(row=5 + index, column=1, sticky="e", padx=(10, 0), pady=2)
            name_label.configure(text=f"{sensor.name} · {sensor.label}")
            color = RED if sensor.current >= 90 else ORANGE if sensor.current >= 75 else GREEN
            pill_bg = _blend_color(color, CARD, 0.14)
            value_label.configure(text=f"{sensor.current:.1f} °C", fg=color, bg=pill_bg)

        # Netzwerk
        self.net_down_label.configure(text=format_rate(snapshot.net_down))
        self.net_up_label.configure(text=format_rate(snapshot.net_up))
        self.net_total_label.configure(
            text=f"Gesamt: ↓ {format_bytes(snapshot.net_total_down)}    ↑ {format_bytes(snapshot.net_total_up)}"
        )

        # System
        self.system_labels["Laufzeit"].configure(text=format_duration(snapshot.uptime))

        # Verläufe fortschreiben & aktive Graphen zeichnen
        self._history["cpu"].append(max(0.0, min(100.0, snapshot.cpu_total)))
        self._history["ram"].append(max(0.0, min(100.0, snapshot.ram_percent)))
        self._history["gpu"].append(max(0.0, min(100.0, gpu_util)))
        self._history["vram"].append(max(0.0, min(100.0, vram_percent)))
        self._history["net_down"].append(max(0.0, snapshot.net_down))
        self._history["net_up"].append(max(0.0, snapshot.net_up))
        self._redraw_history_charts()

        # Prozesslisten aktualisieren
        self._refresh_process_views()

    def on_close(self) -> None:
        self.collector.stop()
        self.root.destroy()


def main() -> None:
    root = tk.Tk()
    DashboardApp(root)
    root.mainloop()


if __name__ == "__main__":
    main()

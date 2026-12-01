"""Unit-Tests für das Linux System Dashboard (headless ausführbar)."""

from __future__ import annotations

import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import system_dashboard as sd


class FormattingTests(unittest.TestCase):
    def test_format_bytes(self) -> None:
        self.assertEqual(sd.format_bytes(0), "0 B")
        self.assertEqual(sd.format_bytes(512), "512 B")
        self.assertEqual(sd.format_bytes(1024), "1.0 KiB")
        self.assertEqual(sd.format_bytes(1536), "1.5 KiB")
        self.assertEqual(sd.format_bytes(1024**3 * 2.5), "2.5 GiB")

    def test_format_rate_and_duration(self) -> None:
        self.assertEqual(sd.format_rate(2048), "2.0 KiB/s")
        self.assertEqual(sd.format_duration(90), "1m")
        self.assertEqual(sd.format_duration(3661), "1h 1m")
        self.assertEqual(sd.format_duration(90061), "1d 1h 1m")

    def test_parse_optional_float(self) -> None:
        self.assertEqual(sd._parse_optional_float("42.5"), 42.5)
        self.assertIsNone(sd._parse_optional_float("[N/A]"))
        self.assertIsNone(sd._parse_optional_float("N/A"))
        self.assertIsNone(sd._parse_optional_float(""))


class FdinfoVramTests(unittest.TestCase):
    def test_parse_fdinfo_vram_units(self) -> None:
        sample_kib = "pos:\t0\ndrm-client-id:\t42\ndrm-memory-vram:\t1024 KiB\n"
        self.assertEqual(sd.parse_fdinfo_vram_bytes(sample_kib), ("42", 1024 * 1024))

        sample_mib = "drm-client-id:\t7\ndrm-memory-vram:\t16 MiB\n"
        self.assertEqual(sd.parse_fdinfo_vram_bytes(sample_mib), ("7", 16 * 1024 * 1024))

        sample_none = "pos:\t0\nflags:\t02000002\n"
        self.assertEqual(sd.parse_fdinfo_vram_bytes(sample_none), (None, 0))

    def test_read_amd_vram_fdinfo_deduplicates_client_id(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            # PID 100: zwei FDs mit derselben drm-client-id (darf nur 1x gezählt werden)
            # + ein FD mit anderer drm-client-id
            p100 = Path(tmp, "100")
            (p100 / "fdinfo").mkdir(parents=True)
            (p100 / "comm").write_text("firefox\n", encoding="utf-8")
            (p100 / "fdinfo" / "3").write_text(
                "drm-client-id:\t10\ndrm-memory-vram:\t100 MiB\n", encoding="utf-8"
            )
            (p100 / "fdinfo" / "4").write_text(
                "drm-client-id:\t10\ndrm-memory-vram:\t100 MiB\n", encoding="utf-8"
            )
            (p100 / "fdinfo" / "5").write_text(
                "drm-client-id:\t11\ndrm-memory-vram:\t50 MiB\n", encoding="utf-8"
            )

            # PID 200: größerer VRAM-Verbraucher
            p200 = Path(tmp, "200")
            (p200 / "fdinfo").mkdir(parents=True)
            (p200 / "comm").write_text("cinnamon\n", encoding="utf-8")
            (p200 / "fdinfo" / "7").write_text(
                "drm-client-id:\t99\ndrm-memory-vram:\t512 MiB\n", encoding="utf-8"
            )

            # Nicht-PID-Verzeichnis ignorieren
            Path(tmp, "self").mkdir()

            result = sd.read_amd_vram_fdinfo(proc_root=tmp)
            self.assertEqual(len(result), 2)
            self.assertEqual(result[0].pid, 200)
            self.assertEqual(result[0].name, "cinnamon")
            self.assertEqual(result[0].vram_used, 512 * 1024 * 1024)
            self.assertEqual(result[1].pid, 100)
            self.assertEqual(result[1].name, "firefox")
            self.assertEqual(result[1].vram_used, 150 * 1024 * 1024)


class GpuDetectionAndVramCircuitBreakerTests(unittest.TestCase):
    def setUp(self) -> None:
        sd.SystemCollector._gpu_name_cache.clear()

    def test_prefers_gpu_with_largest_vram_and_caches_name(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            # card0: kleine iGPU (512 MiB)
            c0 = Path(tmp, "card0", "device")
            c0.mkdir(parents=True)
            (c0 / "mem_info_vram_total").write_text(str(512 * 1024**2), encoding="utf-8")
            (c0 / "mem_info_vram_used").write_text(str(64 * 1024**2), encoding="utf-8")
            (c0 / "gpu_busy_percent").write_text("5", encoding="utf-8")
            (c0 / "vendor").write_text("0x1002", encoding="utf-8")
            (c0 / "product_name").write_text("Integrated iGPU", encoding="utf-8")

            # card1: dedizierte GPU (16 GiB)
            c1 = Path(tmp, "card1", "device")
            (c1 / "hwmon" / "hwmon0").mkdir(parents=True)
            (c1 / "mem_info_vram_total").write_text(str(16 * 1024**3), encoding="utf-8")
            (c1 / "mem_info_vram_used").write_text(str(4 * 1024**3), encoding="utf-8")
            (c1 / "gpu_busy_percent").write_text("42", encoding="utf-8")
            (c1 / "vendor").write_text("0x1002", encoding="utf-8")
            (c1 / "product_name").write_text("AMD Radeon RX 9060 XT", encoding="utf-8")
            (c1 / "hwmon" / "hwmon0" / "temp1_input").write_text("55000", encoding="utf-8")
            (c1 / "hwmon" / "hwmon0" / "power1_average").write_text("85000000", encoding="utf-8")

            with mock.patch("shutil.which", return_value=None):
                gpu = sd.SystemCollector._read_gpu(drm_root=tmp)

            self.assertIsNotNone(gpu)
            assert gpu is not None
            self.assertEqual(gpu.name, "AMD Radeon RX 9060 XT")
            self.assertEqual(gpu.vram_total, 16 * 1024**3)
            self.assertEqual(gpu.vram_used, 4 * 1024**3)
            self.assertEqual(gpu.utilization, 42.0)
            self.assertEqual(gpu.temperature, 55.0)
            self.assertAlmostEqual(gpu.power_watts or 0.0, 85.0)
            self.assertIn(str(c1), sd.SystemCollector._gpu_name_cache)

    def test_vram_prefers_fdinfo_without_sudo_and_circuit_breaks_sudo(self) -> None:
        collector = sd.SystemCollector(interval=1.0)
        with tempfile.TemporaryDirectory() as tmp:
            drm_root = Path(tmp, "drm")
            c1 = drm_root / "card1" / "device"
            c1.mkdir(parents=True)
            (c1 / "mem_info_vram_total").write_text(str(8 * 1024**3), encoding="utf-8")

            debug_root = Path(tmp, "debug")
            (debug_root / "1").mkdir(parents=True)
            debug_file = debug_root / "1" / "amdgpu_gem_info"
            debug_file.write_text("", encoding="utf-8")

            proc_root = Path(tmp, "proc")
            proc_root.mkdir()

            def fake_which(cmd: str) -> str | None:
                return "/usr/bin/sudo" if cmd == "sudo" else None

            # Fall 1: debugfs PermissionError + fdinfo leer -> sudo wird genau 1x probiert und deaktiviert
            with (
                mock.patch("shutil.which", side_effect=fake_which),
                mock.patch.object(Path, "read_text", side_effect=PermissionError("denied")),
                mock.patch(
                    "subprocess.run",
                    side_effect=subprocess.CalledProcessError(1, ["sudo"]),
                ) as run_mock,
            ):
                collector._last_vram_read = 0.0
                first = collector._read_vram_processes(
                    drm_root=str(drm_root),
                    debug_dri_root=str(debug_root),
                    proc_root=str(proc_root),
                )
                self.assertEqual(first, [])
                self.assertEqual(run_mock.call_count, 1)
                self.assertTrue(collector._sudo_vram_disabled)

                # Zweiter Aufruf nach Ablauf des 2s-Caches darf sudo NICHT erneut aufrufen
                collector._last_vram_read = 0.0
                second = collector._read_vram_processes(
                    drm_root=str(drm_root),
                    debug_dri_root=str(debug_root),
                    proc_root=str(proc_root),
                )
                self.assertEqual(second, [])
                self.assertEqual(run_mock.call_count, 1)


class ProcessFilterSortAndSparklineTests(unittest.TestCase):
    def test_filter_and_sort_processes(self) -> None:
        procs = [
            sd.ProcessInfo(pid=101, name="python3", cpu_percent=12.5, memory_percent=2.0),
            sd.ProcessInfo(pid=202, name="Firefox", cpu_percent=45.0, memory_percent=10.5),
            sd.ProcessInfo(pid=55, name="code", cpu_percent=5.0, memory_percent=18.0),
        ]

        by_cpu = sd.filter_and_sort_processes(procs, sort_key="cpu", descending=True)
        self.assertEqual([p.pid for p in by_cpu], [202, 101, 55])

        by_ram = sd.filter_and_sort_processes(procs, sort_key="ram", descending=True)
        self.assertEqual([p.pid for p in by_ram], [55, 202, 101])

        by_name = sd.filter_and_sort_processes(procs, sort_key="name", descending=False)
        self.assertEqual([p.name for p in by_name], ["code", "Firefox", "python3"])

        filtered_name = sd.filter_and_sort_processes(procs, query="fire")
        self.assertEqual([p.pid for p in filtered_name], [202])

        filtered_pid = sd.filter_and_sort_processes(procs, query="101")
        self.assertEqual([p.pid for p in filtered_pid], [101])

    def test_filter_and_sort_vram_processes(self) -> None:
        vprocs = [
            sd.VRAMProcessInfo(pid=10, name="blender", vram_used=400),
            sd.VRAMProcessInfo(pid=20, name="cinnamon", vram_used=900),
        ]
        by_vram = sd.filter_and_sort_vram_processes(vprocs, sort_key="vram", descending=True)
        self.assertEqual([p.pid for p in by_vram], [20, 10])

        filtered = sd.filter_and_sort_vram_processes(vprocs, query="blend")
        self.assertEqual([p.pid for p in filtered], [10])

    def test_sparkline_scale(self) -> None:
        self.assertEqual(sd.compute_sparkline_scale([10, 50, 80], auto_scale=False), 100.0)
        self.assertEqual(sd.compute_sparkline_scale([], auto_scale=True, min_scale=1024.0), 1024.0)
        self.assertAlmostEqual(
            sd.compute_sparkline_scale([1000.0, 2000.0], auto_scale=True, min_scale=500.0),
            2300.0,
        )

    def test_collector_interval_and_pause_controls(self) -> None:
        collector = sd.SystemCollector(interval=1.0)
        collector.set_interval(0.1)
        self.assertEqual(collector.get_interval(), 0.25)
        collector.set_interval(2.0)
        self.assertEqual(collector.get_interval(), 2.0)

        self.assertFalse(collector.is_paused())
        collector.set_paused(True)
        self.assertTrue(collector.is_paused())
        collector.set_paused(False)
        self.assertFalse(collector.is_paused())


if __name__ == "__main__":
    unittest.main()

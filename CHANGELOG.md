# Changelog

## 0.4.0 – 2026-12-23

### Windows

- Vollständige Windows-x64-Portierung der Rust-Anwendung.
- DXGI-GPU-Erkennung, PDH-GPU-Auslastung und WMI-Thermalzonen.
- NVIDIA-Telemetrie und VRAM-Prozesse über `nvidia-smi`.
- Windows-Prozessdetails und Prozessverwaltung über `taskkill`.
- Einstellungen unter `%APPDATA%` mit atomarem Ersetzen.
- GUI-Subsystem ohne Konsolenfenster und eingebettetes Anwendungsicon.
- PowerShell-Installation mit Startmenü-Eintrag.

### Build und Release

- GitHub Actions für Windows und Linux: Format, Clippy, Tests und Release-Build.
- Portable Windows-ZIP- und Linux-TAR.GZ-Pakete mit SHA-256-Prüfdatei.
- Linux-Desktop-Eintrag und PKGBUILD auf Version 0.4.0 aktualisiert.

### Linux

- Bestehende X11-/Wayland-, sysfs-, DRM- und NVIDIA-Funktionen bleiben erhalten.

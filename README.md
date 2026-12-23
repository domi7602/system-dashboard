<p align="center"><img src="assets/icon.png" width="96" alt="System Dashboard"></p>

<h1 align="center">System Dashboard</h1>

Ein lokaler Systemmonitor in Rust mit egui für Windows, Wayland und X11. Die Oberfläche wird im Arbeitsspeicher gezeichnet. Der Desktop-Compositor kann für das Fenster weiterhin Grafikspeicher verwenden.

Status: Windows x64 und Linux Beta. Portable Pakete und Prüfdateien gibt es unter [Releases](https://github.com/domi7602/system-dashboard/releases); Änderungen stehen im [Changelog](CHANGELOG.md).

## Bedienung

- **Übersicht**: CPU, RAM, GPU und VRAM, Live-Verlauf der letzten Minute, Top-Prozesse, Netzwerk, Systemlaufwerk und Laufzeit. Klick auf eine Kennzahl öffnet die passenden Details. Die Übersicht passt ab 680 × 520 Punkten ohne Scrollen ins Fenster.
- **Prozesse**: nach CPU, RAM oder VRAM sortieren, alle Einträge nach Name oder PID filtern. Nur sichtbare Zeilen werden gezeichnet. Klick auf einen Prozess öffnet die Seitenleiste mit Befehlszeile, PID und Prozessverwaltung.
- **Hardware**: CPU-Kerne, RAM und Swap, Grafikkarte, Laufwerke, Netzwerk, Temperaturen und Systeminformationen.
- **Verlauf**: CPU & RAM, GPU & VRAM oder Download & Upload über 1, 5 oder 15 Minuten. Der Mauszeiger zeigt Einzelwerte. Spitzen und Durchschnitt basieren auf den vollständigen Messreihen. Pausen und fehlende Werte bleiben als Lücken sichtbar.
- **Einstellungen**: Graphite, Obsidian, Nord, Midnight, Forest, Crimson, Light und High Contrast. Maus über ein Theme bewegen für die Vorschau, zum Übernehmen klicken. Die Profile setzen das Messintervall: Eco (5 s), Ruhig (2 s), Balanced (1 s), Performance (0,5 s).
- **Mini-Modus**: das Fenstersymbol rechts oben oder `M` wechselt zu einer kompakten Ansicht der vier Hauptwerte.

Theme, Intervall, Diagrammgruppe, Zeitfenster und Prozess-Tab werden lokal gespeichert. Die Einstellungen der Version 0.2 werden übernommen.

## Datenerfassung

Die Anwendung verwendet lokale Systemdaten. CPU, RAM, Swap, Netzwerk, Laufwerke und Prozesse werden plattformübergreifend über `sysinfo` erfasst. Verfügbare Sensoren und Prozessdaten hängen von Hardware, Treiber und Zugriffsrechten ab.

- **Windows:** DXGI liefert GPU-Name und dedizierten VRAM, die GPU-Engine-Performancezähler von Windows die Auslastung. NVIDIA wird zusätzlich über `nvidia-smi` mit VRAM-Nutzung, Temperaturen, Takt und Leistung abgefragt. WMI-Thermalzonen werden angezeigt, sofern das System sie bereitstellt. Commandlines fremder Prozesse können ohne ausreichende Rechte leer bleiben. Disk-I/O stammt aus den Windows-Volume-Zählern.
- **Linux:** Für AMD liest das Dashboard `sysfs` und für die VRAM-Prozessansicht die DRM-Angaben in `/proc`. Für die Zuordnung zum jeweiligen Prozess hat `drm-total-vram` Vorrang vor dem älteren `drm-memory-vram`. Die zugeordnete Speichermenge kann von der momentan residenten abweichen. Bei NVIDIA nutzt es `nvidia-smi`. Von mehreren Prozessen genutzte GPU-Puffer können in mehreren Einträgen vorkommen.

Eine fehlende Messung ist kein gemessener Nullwert.

Der Hintergrundthread erfasst die Systemwerte auch während der Navigation. Prozessdaten werden nur für die gerade sichtbare Liste abgefragt. Im Mini-Modus entfallen beide Prozessabfragen. Ein längeres Intervall spart Rechenzeit, die Größe der Fensterpuffer hängt dagegen vor allem von der Pixelzahl ab.

## Tastenkürzel

| Taste | Funktion |
|---|---|
| `Strg+1` bis `Strg+5` | Übersicht, Prozesse, Hardware, Verlauf, Einstellungen |
| `Strg+F` oder `/` | Prozesssuche öffnen |
| `1` bis `3` | Diagrammgruppe auswählen |
| `Leertaste` | Messung pausieren / fortsetzen |
| `M` | Mini-Modus umschalten |
| `Esc` | Mini-Modus verlassen, Details schließen, Filter löschen oder zur Übersicht |

## Starten

### Windows (PowerShell)

```powershell
git clone https://github.com/domi7602/system-dashboard.git
cd system-dashboard
cargo run --release
```

Alternativ direkt als Binary starten:

```powershell
cargo build --locked --release
.\target\release\system-dashboard.exe
```

### Linux

```bash
git clone https://github.com/domi7602/system-dashboard.git
cd system-dashboard
./run.sh
```

`run.sh` baut beim ersten Start automatisch die Release-Binary und startet sie danach direkt. Alternativ:

```bash
cargo run --release
```

## Als App installieren

### Windows

Die Release-Binary ist eigenständig und startet ohne Konsolenfenster. Für eine Installation im aktuellen Benutzerkonto inklusive Startmenü-Eintrag:

```powershell
cargo build --locked --release
.\scripts\install-windows.ps1
```

Optional zusätzlich mit Desktop-Verknüpfung:

```powershell
.\scripts\install-windows.ps1 -Desktop
```

Die Installation kopiert die EXE nach `%LOCALAPPDATA%\Programs\SystemDashboard` und legt den Startmenü-Eintrag **System Dashboard** an. Einstellungen liegen unter `%APPDATA%\system-dashboard\app.ron`. Für Prozess-Commandlines und das Beenden fremder Prozesse können Administratorrechte erforderlich sein.

### Linux

Primär systemweit nach `/usr/local/bin` – dieser Pfad ist immer im PATH:

```bash
cargo build --locked --release
sudo install -Dm755 target/release/system-dashboard /usr/local/bin/system-dashboard
install -Dm644 assets/icon.png "$HOME/.local/share/icons/hicolor/256x256/apps/system-dashboard.png"
install -Dm644 system-dashboard.desktop "$HOME/.local/share/applications/system-dashboard.desktop"
update-desktop-database "$HOME/.local/share/applications"
```

Alternativ ohne sudo nach `~/.local/bin`. Dann muss `~/.local/bin` im PATH der Sitzung liegen (z. B. in `~/.profile` oder `~/.config/environment.d/`), sonst findet die Desktop-Datei die Binary nicht:

```bash
install -Dm755 target/release/system-dashboard "$HOME/.local/bin/system-dashboard"
```

Danach ist das Dashboard im Anwendungsmenü und über `system-dashboard` startbar.

## Voraussetzungen

- Rust ab Version 1.92 (`rustc` / `cargo` über [rustup](https://rustup.rs))
- **Windows 10/11 x64:** Visual Studio Build Tools mit MSVC-Toolchain; CMake und Ninja werden nicht benötigt
- **Linux:** X11- oder Wayland-Desktop; Arch/CachyOS-Build-Abhängigkeiten: `sudo pacman -S --needed base-devel libxkbcommon wayland libx11 libxcursor libxrandr libxi`
- Optional zur Laufzeit: `nvidia-smi` im `PATH` (NVIDIA-GPU), pciutils/mesa-utils unter Linux, Noto Sans oder DejaVu Sans
- Python-Variante zusätzlich: `tk` (Tkinter) und `psutil` (`pip install -r requirements.txt`); ohne `tk` schlägt der Import mit `libtk8.6.so` fehl.

## Tests

```powershell
# Windows
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked --release
```

```bash
# Linux
cargo test --locked
```

## Projektstruktur

- [src/](src/): Rust-Anwendung mit egui, winit und Software-Renderer (softbuffer).
- [src/collector/windows.rs](src/collector/windows.rs): Windows-Quellen für DXGI, PDH, WMI, Prozessdetails und `taskkill`.
- [tests/](tests/): vorhandene Tests.
- [assets/](assets/): Anwendungsressourcen.
- [system_dashboard.py](system_dashboard.py): zusätzlich vorhandene Python-Implementierung; nicht der Einstiegspunkt des Rust-Startskripts.

Nach Quellcodeänderungen `cargo build --release` ausführen, da das Startskript eine vorhandene Binary wiederverwendet.

## Fehlerbehebung und Sicherheit

Fehlende GPU-Werte: Prüfe auf AMD-Systemen die Verfügbarkeit der sysfs-Sensoren und auf NVIDIA-Systemen, ob `nvidia-smi` funktioniert. Unter Windows liefert DXGI keine GPU-Temperatur; diese bleibt leer, sofern NVIDIA-SMI oder ein anderer Treiberdienst sie nicht bereitstellt. Nicht jeder Treiber liefert alle Messgrößen.

Die Prozessverwaltung kann laufende Anwendungen beenden; zuerst reguläres Beenden versuchen und das harte Beenden nur wenn nötig. Unter Linux werden `SIGTERM` und `SIGKILL` verwendet, unter Windows `taskkill` ohne bzw. mit `/F`. Ungespeicherte Daten können verloren gehen.

## Lizenz

MIT – siehe [LICENSE](LICENSE).

<p align="center"><img src="assets/icon.png" width="96" alt="Linux System Dashboard"></p>

<h1 align="center">Linux System Dashboard</h1>

<p align="center">Modernes, GPU-beschleunigtes Live-Dashboard für Linux mit Rust und egui.</p>

## Funktionen

- **CPU & Arbeitsspeicher**: 240°-Gauges, Auslastung pro logischem Kern, RAM und Swap
- **GPU & VRAM**: AMD (`sysfs`) und NVIDIA (`nvidia-smi`) inkl. Takt, Leistungsaufnahme, Lüfter und Spannung
- **Live-Verlauf**: CPU, RAM, GPU, VRAM und Netzwerk für die letzten 1, 5 oder 15 Minuten, mit Zeitachse, Durchschnitt, Peak und Hover-Anzeige. Fehlende GPU-/VRAM-Werte erscheinen als Lücke, nicht als Null.
- **Prozessliste**: CPU- und VRAM-Tab, Live-Filter, sortierbare Spalten, Details, `PID kopieren` sowie `SIGTERM`/`SIGKILL`
- **Festplatten & Netzwerk**: Partitionsbelegung, Disk-I/O und Download-/Upload-Raten
- **Themes & Alerts**: Obsidian, Nord und Light sowie Warnungen bei hoher Auslastung oder Temperatur
- **Ansicht merken**: Theme, Messintervall, Diagrammgruppe, Zeitfenster und Prozess-Tab werden beim Neustart wiederhergestellt.

## Starten

```bash
git clone https://github.com/domi7602/system-dashboard.git
cd system-dashboard
./run.sh
```

`run.sh` baut beim ersten Start automatisch die Release-Binary und startet sie danach direkt. Alternativ:

```bash
cargo run --release
```

## Als Benutzer-App installieren

```bash
cargo build --release
install -Dm755 target/release/system-dashboard "$HOME/.local/bin/system-dashboard"
install -Dm644 assets/icon.png "$HOME/.local/share/icons/hicolor/256x256/apps/system-dashboard.png"
install -Dm644 system-dashboard.desktop "$HOME/.local/share/applications/system-dashboard.desktop"
update-desktop-database "$HOME/.local/share/applications"
```

Danach ist das Dashboard im Anwendungsmenü und über `system-dashboard` startbar.

## Voraussetzungen

- Linux-Desktop (X11 oder Wayland mit OpenGL)
- Rust-Toolchain (`rustc` / `cargo` über [rustup](https://rustup.rs))

## Tests

```bash
cargo test
```

## Tastenkürzel

`Leertaste` Pause/Weiter · `/` oder `Ctrl+F` Suche · `Esc` schließen · `1`–`3` Verlaufsmodus

## Lizenz

MIT – siehe [LICENSE](LICENSE).

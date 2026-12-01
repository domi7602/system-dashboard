# Linux System Dashboard

Ein modernes, GPU-beschleunigtes Live-Dashboard für Linux mit **Rust** und **egui** (`eframe`).

## Funktionen

- **Prozessor & Arbeitsspeicher**: 240°-Kreisbogen-Gauges, Auslastung pro logischem Kern, RAM & Swap
- **GPU & VRAM**: AMD (`sysfs`) und NVIDIA (`nvidia-smi`), inkl. Takt, Speichertakt, Leistungsaufnahme, Lüfter und Spannung
- **Live-Verlauf**: GPU-beschleunigte Graphen mit wählbarer Historie (`60` / `120` / `300` Messpunkte), `Ø`- und `Peak`-Anzeige sowie interaktivem Hover-Fadenkreuz für **CPU & RAM**, **GPU & VRAM** und **Netzwerk**
- **Interaktive Prozessliste**: **CPU-** und **VRAM-Tab**, Live-Filter nach Name oder PID, sortierbare Spalten, Prozess-Detailleiste (Kommandozeile, Threads, Status, RAM), Kontextmenü sowie `PID kopieren` und `SIGTERM`/`SIGKILL` (mit Bestätigung)
- **Festplatten & Netzwerk**: Partitionsbelegung, Live-Disk-I/O (`/proc/diskstats`) sowie Download-/Upload-Raten
- **Themes & Alerts**: Umschaltbar zwischen **Obsidian**, **Nord** und **Light** sowie automatische Schwellwert-Warnungen bei hoher Auslastung/Temperatur
- **Tastenkürzel**: `Leertaste` (Pause/Weiter), `/` oder `Ctrl+F` (Suche), `Esc` (Suche/Auswahl schließen), `1`–`3` (Verlaufsmodus)

## Voraussetzungen

- Linux-Desktop (X11 oder Wayland mit OpenGL)
- Rust-Toolchain (`rustc` / `cargo` über [rustup](https://rustup.rs))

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

## Tests

```bash
cargo test
```

## Projektstruktur

| Pfad | Aufgabe |
| --- | --- |
| `src/collector.rs` | Systemwerte sammeln (CPU, RAM, GPU, Disk, Netzwerk) |
| `src/app.rs` | Oberfläche und Interaktion |
| `src/widgets.rs` | Eigene Gauges und Diagramme |
| `src/model.rs` | Datenmodelle |
| `system_dashboard.py` | Frühere Python-Version (psutil) als Referenz |

## Lizenz

MIT – siehe [LICENSE](LICENSE).

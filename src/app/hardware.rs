use super::*;
use egui::{ScrollArea, UiBuilder};

const DEVICES: [(Device, &str); 6] = [
    (Device::Cpu, "CPU & RAM"),
    (Device::Gpu, "Grafikkarte"),
    (Device::Drives, "Laufwerke"),
    (Device::Network, "Netzwerk"),
    (Device::Sensors, "Sensoren"),
    (Device::System, "System"),
];

impl DashboardApp {
    pub(super) fn hardware_page(&mut self, ui: &mut Ui, r: Rect, p: &Palette) {
        let toolbar = r.at(0., 0., r.width(), 50.);
        card(ui, toolbar, p);
        tabs(
            ui,
            toolbar.shrink(7.),
            "devices",
            &DEVICES,
            &mut self.device,
            p,
        );
        let body = r.at(0., 62., r.width(), r.height() - 62.);
        let Some(s) = self.latest.as_ref() else {
            center(
                ui,
                body.center(),
                "Messdaten werden gesammelt …",
                font(14.),
                p.muted,
            );
            return;
        };
        let left = body.cell(0, 2, 1, 14.);
        let right_panel = body.cell(1, 2, 1, 14.);
        match self.device {
            Device::Cpu => {
                let cores = panel(ui, left, p, Icon::Cpu, &s.cpu_model);
                text(
                    ui,
                    cores.point(0., 13.),
                    format!("{} logische Kerne", s.cpu_per_core.len()),
                    font(13.),
                    p.muted,
                );
                right(
                    ui,
                    cores.point(cores.width(), 13.),
                    format!("{:.1} %", s.cpu_total),
                    bold(15.),
                    p.metrics[0],
                );
                let grid = cores.at(0., 41., cores.width(), cores.height() - 41.);
                scroll(ui, grid, "cores", |ui| {
                    let cols = if grid.width() > 460. { 3 } else { 2 };
                    let rows = s.cpu_per_core.len().div_ceil(cols).max(1);
                    let height = (grid.height() / rows as f32).clamp(38., 80.);
                    for row in 0..rows {
                        let (line, _) = ui.allocate_exact_size(
                            vec2(ui.available_width() - 6., height),
                            egui::Sense::hover(),
                        );
                        if !ui.is_rect_visible(line) {
                            continue;
                        }
                        for col in 0..cols {
                            let idx = row * cols + col;
                            if let Some(value) = s.cpu_per_core.get(idx) {
                                let rect = line.cell(col, cols, 1, 18.);
                                let y = rect.height() / 2.;
                                text(
                                    ui,
                                    rect.point(0., y - 6.),
                                    format!("CPU {idx}"),
                                    font(12.),
                                    p.muted,
                                );
                                right(
                                    ui,
                                    rect.point(rect.width(), y - 6.),
                                    format!("{value:.0} %"),
                                    font(12.),
                                    p.text,
                                );
                                bar(
                                    ui,
                                    rect.at(0., y + 7., rect.width(), 4.),
                                    value / 100.,
                                    p.metrics[0],
                                    p,
                                );
                            }
                        }
                    }
                });
                let memory = panel(ui, right_panel, p, Icon::Ram, "Arbeitsspeicher");
                gauge(
                    ui,
                    memory.cell(0, 1, 2, 12.),
                    p,
                    "RAM",
                    s.ram_percent,
                    p.metrics[1],
                    &format!(
                        "{} von {}",
                        format_bytes(s.ram_used),
                        format_bytes(s.ram_total)
                    ),
                );
                text(
                    ui,
                    memory.point(0., memory.height() / 2. - 22.),
                    format!("{} verfügbar", format_bytes(s.ram_available)),
                    font(13.),
                    p.muted,
                );
                rule(ui, memory, memory.height() * 0.5, p);
                gauge(
                    ui,
                    memory.cell(1, 1, 2, 12.),
                    p,
                    "Swap",
                    s.swap_percent,
                    p.metrics[2],
                    &format!(
                        "{} von {}",
                        format_bytes(s.swap_used),
                        format_bytes(s.swap_total)
                    ),
                );
            }
            Device::Gpu => {
                let Some(g) = s.gpu.as_ref() else {
                    center(
                        ui,
                        body.center(),
                        "Keine GPU-Messdaten verfügbar",
                        font(15.),
                        p.muted,
                    );
                    return;
                };
                let stats = panel(ui, left, p, Icon::Gpu, &g.name);
                let opt = |v: Option<f32>, unit: &str| {
                    v.map_or_else(|| "–".into(), |x| format!("{x:.0} {unit}"))
                };
                data_rows(
                    ui,
                    stats,
                    p,
                    &[
                        ("Auslastung", opt(g.utilization, "%")),
                        ("Temperatur", opt(g.temperature, "°C")),
                        ("GPU-Takt", opt(g.core_clock_mhz, "MHz")),
                        ("VRAM-Takt", opt(g.memory_clock_mhz, "MHz")),
                        ("Leistung", opt(g.power_watts, "W")),
                        ("Lüfter", opt(g.fan_rpm, "RPM")),
                        ("Spannung", opt(g.voltage_mv, "mV")),
                    ],
                );
                let memory = panel(ui, right_panel, p, Icon::Vram, "Grafikspeicher");
                let bytes = g
                    .vram_used
                    .map_or_else(|| "Keine Messdaten".into(), format_bytes);
                if let Some(pct) = vram_percent(g.vram_used, g.vram_total) {
                    gauge(
                        ui,
                        memory,
                        p,
                        "VRAM",
                        pct,
                        p.metrics[3],
                        &format!("{bytes} von {}", format_bytes(g.vram_total)),
                    );
                } else {
                    text(ui, memory.point(0., 24.), bytes, bold(18.), p.text);
                }
                if button(
                    ui,
                    memory.at(0., memory.height() - 40., memory.width(), 40.),
                    "VRAM-Prozesse anzeigen",
                    p,
                    p.accent,
                )
                .clicked()
                {
                    self.open_list(ProcessTab::Vram);
                }
            }
            Device::Drives => {
                let area = panel(ui, body, p, Icon::Disk, "Laufwerke");
                text(
                    ui,
                    area.point(0., 16.),
                    format!(
                        "Lesen   {}       Schreiben   {}",
                        format_rate(s.disk_read_rate),
                        format_rate(s.disk_write_rate)
                    ),
                    font(14.),
                    p.muted,
                );
                if s.disks.is_empty() {
                    center(
                        ui,
                        area.center(),
                        "Keine Laufwerke verfügbar",
                        font(14.),
                        p.muted,
                    );
                }
                scroll(
                    ui,
                    area.at(0., 44., area.width(), area.height() - 44.),
                    "disks",
                    |ui| {
                        for disk in &s.disks {
                            let (row, _) = ui.allocate_exact_size(
                                vec2(ui.available_width() - 8., 95.),
                                egui::Sense::hover(),
                            );
                            if !ui.is_rect_visible(row) {
                                continue;
                            }
                            let label = format!(
                                "{}   ·   {}   ·   {}",
                                disk.mountpoint, disk.device, disk.fstype
                            );
                            fit(
                                ui,
                                row.at(0., 5., row.width() - 94., 31.),
                                &label,
                                bold(14.),
                                p.text,
                            );
                            right(
                                ui,
                                row.point(row.width(), 21.),
                                format!("{:.1} %", disk.percent),
                                bold(14.),
                                p.text,
                            );
                            bar(
                                ui,
                                row.at(0., 43., row.width(), 6.),
                                disk.percent / 100.,
                                if disk.percent >= 95. {
                                    p.danger
                                } else {
                                    p.metrics[0]
                                },
                                p,
                            );
                            text(
                                ui,
                                row.point(0., 67.),
                                format!(
                                    "{} von {} belegt",
                                    format_bytes(disk.used),
                                    format_bytes(disk.total)
                                ),
                                font(13.),
                                p.muted,
                            );
                        }
                    },
                );
            }
            Device::Network => {
                let area = panel(ui, body, p, Icon::Network, "Netzwerk");
                let lines = [4, 5].map(|i| Curve::load(&self.collector, i, 1, p));
                plot(
                    ui,
                    area.at(0., 0., area.width(), area.height() - 53.),
                    &lines,
                    1,
                    p,
                );
                rule(ui, area, area.height() - 46., p);
                text(
                    ui,
                    area.point(0., area.height() - 16.),
                    format!(
                        "Insgesamt   ↓ {}     ↑ {}",
                        format_bytes(s.net_total_down),
                        format_bytes(s.net_total_up)
                    ),
                    font(13.),
                    p.muted,
                );
                if button(
                    ui,
                    area.at(area.width() - 154., area.height() - 32., 154., 32.),
                    "Verlauf öffnen",
                    p,
                    p.accent,
                )
                .clicked()
                {
                    self.settings.history_mode = HistoryMode::Network;
                    self.page = Page::History;
                }
            }
            Device::Sensors => {
                let area = panel(ui, body, p, Icon::Thermometer, "Temperaturen");
                if s.temperatures.is_empty() {
                    center(
                        ui,
                        area.center(),
                        "Keine Sensoren verfügbar",
                        font(14.),
                        p.muted,
                    );
                }
                scroll(ui, area, "temps", |ui| {
                    for t in &s.temperatures {
                        let (line, _) = ui.allocate_exact_size(
                            vec2(ui.available_width() - 8., 49.),
                            egui::Sense::hover(),
                        );
                        let label = if t.label.is_empty() || t.name.eq_ignore_ascii_case(&t.label) {
                            t.name.clone()
                        } else {
                            format!("{}  ·  {}", t.name, t.label)
                        };
                        let col = if t.current >= 90. {
                            p.danger
                        } else if t.current >= 75. {
                            p.metrics[3]
                        } else {
                            p.metrics[1]
                        };
                        fit(
                            ui,
                            line.at(0., 0., line.width() * 0.48, line.height()),
                            &label,
                            font(14.),
                            p.text,
                        );
                        bar(
                            ui,
                            line.at(line.width() * 0.5, 22., line.width() * 0.50 - 98., 5.),
                            t.current / 100.,
                            col,
                            p,
                        );
                        right(
                            ui,
                            line.right_center(),
                            format!("{:.1} °C", t.current),
                            bold(14.),
                            col,
                        );
                    }
                });
            }
            Device::System => {
                let area = panel(ui, body, p, Icon::Host, "Systeminformationen");
                data_rows(
                    ui,
                    area,
                    p,
                    &[
                        ("Rechner", self.host.clone()),
                        ("Betriebssystem", self.os.clone()),
                        ("Kernel", self.kernel.clone()),
                        ("Prozessor", s.cpu_model.clone()),
                        (
                            "Grafikkarte",
                            s.gpu
                                .as_ref()
                                .map(|g| g.name.clone())
                                .unwrap_or_else(|| "–".into()),
                        ),
                        ("Laufzeit", format_duration(s.uptime)),
                        (
                            "Dashboard",
                            format!("Version {}", env!("CARGO_PKG_VERSION")),
                        ),
                    ],
                );
            }
        }
    }
}

fn panel(ui: &Ui, r: Rect, p: &Palette, glyph: Icon, title: &str) -> Rect {
    card(ui, r, p);
    let d = r.shrink(18.);
    icon(ui, glyph, d.point(12., 12.), 22., p.accent);
    let label = d.at(36., 0., d.width() - 36., 26.);
    fit(ui, label, title, bold(16.), p.text);
    ui.interact(
        label,
        ui.make_persistent_id(("heading", title)),
        egui::Sense::hover(),
    )
    .on_hover_text(title);
    rule(ui, d, 42., p);
    d.at(0., 54., d.width(), d.height() - 54.)
}

fn scroll(ui: &mut Ui, r: Rect, id: &str, f: impl FnOnce(&mut Ui)) {
    let mut list = ui.new_child(UiBuilder::new().max_rect(r));
    list.spacing_mut().item_spacing.y = 0.;
    list.set_clip_rect(r);
    ScrollArea::vertical()
        .id_salt(id)
        .auto_shrink([false, false])
        .show(&mut list, f);
}

fn data_rows(ui: &Ui, r: Rect, p: &Palette, rows: &[(&str, String)]) {
    let height = (r.height() / rows.len() as f32).min(60.);
    for (i, (key, value)) in rows.iter().enumerate() {
        let row = r.at(0., i as f32 * height, r.width(), height);
        text(ui, row.left_center(), key, font(14.), p.muted);
        let available = row.at(135., 0., row.width() - 135., height);
        let v = ui
            .painter()
            .layout_no_wrap(value.clone(), bold(14.), p.text);
        if v.size().x > available.width() {
            fit(ui, available, value, bold(14.), p.text);
            ui.interact(
                row,
                ui.make_persistent_id(("value", key)),
                egui::Sense::hover(),
            )
            .on_hover_text(value);
        } else {
            right(ui, available.right_center(), value, bold(14.), p.text);
        }
    }
}

fn gauge(ui: &Ui, r: Rect, p: &Palette, label: &str, percent: f32, col: Color32, caption: &str) {
    text(ui, r.point(0., 22.), label, bold(15.), p.text);
    right(
        ui,
        r.point(r.width(), 22.),
        format!("{percent:.1} %"),
        bold(19.),
        col,
    );
    bar(ui, r.at(0., 46., r.width(), 7.), percent / 100., col, p);
    fit(
        ui,
        r.at(0., 60., r.width(), 26.),
        caption,
        font(13.),
        p.muted,
    );
}

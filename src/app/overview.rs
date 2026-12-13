use super::*;

struct Metric {
    name: &'static str,
    glyph: Icon,
    value: String,
    info: String,
    percent: Option<f32>,
    hot: bool,
}

fn metrics(data: Option<&Snapshot>) -> [Metric; 4] {
    let gpu = data.and_then(|s| s.gpu.as_ref());
    let cpu_temp = data
        .and_then(|s| s.temperatures.iter().find(|t| t.name == "CPU"))
        .map(|t| t.current);
    let load = |name, glyph, percent: Option<f32>, temp: Option<f32>| Metric {
        name,
        glyph,
        percent,
        value: percent.map_or_else(|| "–".into(), |v| format!("{v:.0} %")),
        info: temp.map_or_else(|| "–".into(), |v| format!("{v:.0} °C")),
        hot: temp.is_some_and(|v| v >= 85.),
    };
    let memory = |name, glyph, used: Option<u64>, total| Metric {
        name,
        glyph,
        percent: vram_percent(used, total),
        value: used.map_or_else(|| "–".into(), format_bytes),
        info: if total > 0 {
            format!("von {}", format_bytes(total))
        } else {
            "–".into()
        },
        hot: false,
    };
    [
        load("CPU", Icon::Cpu, data.map(|s| s.cpu_total), cpu_temp),
        memory(
            "RAM",
            Icon::Ram,
            data.map(|s| s.ram_used),
            data.map_or(0, |s| s.ram_total),
        ),
        load(
            "GPU",
            Icon::Gpu,
            gpu.and_then(|g| g.utilization),
            gpu.and_then(|g| g.temperature),
        ),
        memory(
            "VRAM",
            Icon::Vram,
            gpu.and_then(|g| g.vram_used),
            gpu.map_or(0, |g| g.vram_total),
        ),
    ]
}

impl DashboardApp {
    pub(super) fn overview(&mut self, ui: &Ui, r: Rect, p: &Palette) {
        let compact = r.height() < 480. || r.width() < 810.;
        let gap = if compact { 10. } else { 16. };
        let h = (r.height() * 0.26).clamp(104., 162.);
        let bottom = if compact { 54. } else { 72. };
        let cards = r.at(0., 0., r.width(), h);
        let middle = r.at(0., h + gap, r.width(), r.height() - h - bottom - 2. * gap);
        let chart_w = ((r.width() - gap) * 0.58).min(r.width() - gap - 274.);
        let chart = middle.at(0., 0., chart_w, middle.height());
        let top = middle.at(
            chart_w + gap,
            0.,
            middle.width() - chart_w - gap,
            middle.height(),
        );
        for (i, m) in metrics(self.latest.as_ref()).into_iter().enumerate() {
            let outer = cards.cell(i, 4, 1, gap);
            let col = p.metrics[i];
            let tip = [
                "Prozesse nach CPU-Auslastung",
                "Prozesse nach RAM-Verbrauch",
                "Grafikkarte im Detail",
                "Prozesse nach VRAM-Verbrauch",
            ][i];
            let resp = hit(ui, outer, ("metric", i)).on_hover_text(tip);
            let border = if m.hot {
                p.danger
            } else if resp.hovered() {
                col
            } else {
                p.border
            };
            ui.painter().rect(
                outer,
                12.,
                if resp.hovered() {
                    mix(col, p.card, 0.055)
                } else {
                    p.card
                },
                Stroke::new(1.0_f32, border),
                egui::StrokeKind::Inside,
            );
            let small = outer.width() < 222. || h < 128.;
            let area = outer.shrink(if small { 12. } else { 18. });
            let size = if small { 24. } else { 31. };
            let square = area.at(0., 0., size, size);
            ui.painter().rect_filled(square, 8., mix(col, p.card, 0.14));
            icon(
                ui,
                m.glyph,
                square.center(),
                if small { 16. } else { 20. },
                col,
            );
            text(
                ui,
                square.right_center() + vec2(9., 0.),
                m.name,
                bold(14.),
                p.text,
            );
            let is_memory = i % 2 == 1;
            if is_memory {
                if let Some(percent) = m.percent {
                    right(
                        ui,
                        pos2(area.right(), square.center().y),
                        if (99.0..100.0).contains(&percent) {
                            format!("{percent:.1} %")
                        } else {
                            format!("{percent:.0} %")
                        },
                        font(13.),
                        p.muted,
                    );
                }
            } else {
                if area.width() > 170. {
                    icon(
                        ui,
                        Icon::Thermometer,
                        pos2(area.right() - 55., square.center().y),
                        15.,
                        if m.hot { p.danger } else { p.muted },
                    );
                }
                right(
                    ui,
                    pos2(area.right(), square.center().y),
                    &m.info,
                    font(13.),
                    if m.hot { p.danger } else { p.muted },
                );
            }
            let y = area.top() + (area.height() + size - 7.) * 0.5;
            let value_size = if small {
                if is_memory {
                    19.
                } else {
                    23.
                }
            } else if is_memory {
                26.
            } else {
                30.
            };
            let v = text(
                ui,
                pos2(area.left(), y - if small && is_memory { 7. } else { 0. }),
                m.value,
                bold(value_size),
                p.text,
            );
            if is_memory {
                if small {
                    text(ui, pos2(area.left(), y + 10.), m.info, font(11.), p.muted);
                } else {
                    fit(
                        ui,
                        Rect::from_min_max(
                            pos2(v.right() + 7., y - 10.),
                            pos2(area.right(), y + 14.),
                        ),
                        &m.info,
                        font(12.),
                        p.muted,
                    );
                }
            }
            if let Some(pct) = m.percent {
                bar(
                    ui,
                    area.at(0., area.height() - 5., area.width(), 5.),
                    pct / 100.,
                    col,
                    p,
                );
            }
            if resp.clicked() {
                match i {
                    0 => self.open_list(ProcessTab::Cpu),
                    1 => self.open_list(ProcessTab::Ram),
                    2 => self.hardware(Device::Gpu),
                    _ => self.open_list(ProcessTab::Vram),
                }
            }
        }
        self.trends(ui, chart, p);
        self.top_processes(ui, top, p);
        self.footer(ui, r.at(0., r.height() - bottom, r.width(), bottom), p);
    }

    fn trends(&mut self, ui: &Ui, r: Rect, p: &Palette) {
        card(ui, r, p);
        let d = r.shrink(if r.width() > 520. { 18. } else { 12. });
        let wide = d.width() >= 488.;
        if wide {
            text(ui, d.point(0., 16.), "Live-Verlauf", bold(16.), p.text);
        }
        let controls = d.at(
            if wide { 120. } else { 0. },
            0.,
            d.width() - if wide { 162. } else { 42. },
            34.,
        );
        tabs(
            ui,
            controls,
            "overview-mode",
            &GROUPS,
            &mut self.settings.history_mode,
            p,
        );
        if icon_button(
            ui,
            d.at(d.width() - 34., 0., 34., 34.),
            "Großen Verlauf öffnen",
            Icon::Arrow,
            p,
        ) {
            self.page = Page::History;
        }
        let start = self.settings.history_mode as usize * 2;
        let lines = [start, start + 1].map(|i| Curve::load(&self.collector, i, 1, p));
        let offset = if d.height() > 245. { 52. } else { 42. };
        plot(
            ui,
            d.at(0., offset, d.width(), d.height() - offset),
            &lines,
            1,
            p,
        );
    }

    fn top_processes(&mut self, ui: &Ui, r: Rect, p: &Palette) {
        card(ui, r, p);
        let d = r.shrink(if r.width() > 385. { 18. } else { 12. });
        let wide = d.width() > 332.;
        let mut tab = self.settings.process_tab;
        let controls = if wide {
            text(ui, d.point(0., 17.), "Top-Prozesse", bold(16.), p.text);
            d.at(d.width() - 195., 0., 195., 34.)
        } else {
            d.at(0., 0., d.width(), 34.)
        };
        if tabs(ui, controls, "top-processes", &PROCESS_TABS, &mut tab, p) {
            self.set_process_tab(tab);
        }
        let footer = d.at(0., d.height() - 31., d.width(), 34.);
        let resp = hit(ui, footer, "all-processes");
        let col = if resp.hovered() { p.text } else { p.accent };
        text(ui, footer.left_center(), "Alle Prozesse", bold(13.), col);
        icon(
            ui,
            Icon::Arrow,
            footer.right_center() - vec2(9., 0.),
            17.,
            col,
        );
        if resp.clicked() {
            self.open_list(tab);
        }
        rule(ui, d, d.height() - 35., p);

        let area = d.at(0., 43., d.width(), d.height() - 84.);
        let nr = (area.height() / 32.).floor().clamp(3., 9.) as usize;
        let mut rows = Vec::new();
        if let Some(s) = self
            .latest
            .as_ref()
            .filter(|s| s.process_data == tab.demand())
        {
            if tab == ProcessTab::Vram {
                for proc in s.vram_processes.iter().take(nr) {
                    rows.push((proc.pid, proc.name.as_str(), format_bytes(proc.vram_used)));
                }
            } else {
                for proc in filter_and_sort_processes(&s.processes, "", tab.sort().0, true)
                    .into_iter()
                    .take(nr)
                {
                    let v = if tab == ProcessTab::Cpu {
                        format!("{:.1} %", proc.cpu_percent)
                    } else {
                        format_bytes(proc.memory_bytes)
                    };
                    rows.push((proc.pid, proc.name.as_str(), v));
                }
            }
        }
        if rows.is_empty() {
            center(ui, area.center(), self.process_status(), font(13.), p.muted);
        }
        let mut selection = None;
        for (i, (pid, name, value)) in rows.into_iter().enumerate() {
            let line = area.cell(i, 1, nr, 0.);
            let resp = hit(ui, line, ("top", pid)).on_hover_text(format!("{name}  ·  PID {pid}"));
            if resp.hovered() {
                ui.painter()
                    .rect_filled(line.expand2(vec2(6., 0.)), 6., p.hover);
            }
            let y = line.center().y;
            text(
                ui,
                pos2(line.left(), y),
                format!("{:02}", i + 1),
                font(12.),
                p.muted,
            );
            let label = right(ui, line.right_center(), value, bold(13.), p.text);
            fit(
                ui,
                line.at(30., 0., label.left() - line.left() - 42., line.height()),
                name,
                font(14.),
                p.text,
            );
            if resp.clicked() {
                selection = Some((pid, name.to_owned()));
            }
        }
        if let Some((pid, name)) = selection {
            self.open_list(tab);
            self.select_process(pid, name);
        }
    }

    fn footer(&mut self, ui: &Ui, r: Rect, p: &Palette) {
        card(ui, r, p);
        let data = self.latest.as_ref();
        let network = data.map_or_else(
            || "–".into(),
            |s| {
                format!(
                    "↓ {}    ↑ {}",
                    format_rate(s.net_down),
                    format_rate(s.net_up)
                )
            },
        );
        let disk = data
            .and_then(|s| s.disks.first())
            .map_or_else(|| "–".into(), |d| format!("{:.0} % belegt", d.percent));
        let uptime = data.map_or_else(|| "–".into(), |s| format_duration(s.uptime));
        let entries = [
            (
                0.,
                0.44,
                "Netzwerk",
                network,
                Icon::Network,
                Device::Network,
            ),
            (
                0.44,
                0.74,
                "Systemlaufwerk",
                disk,
                Icon::Disk,
                Device::Drives,
            ),
            (0.74, 1., "Laufzeit", uptime, Icon::Clock, Device::System),
        ];
        for (a, b, label, value, glyph, device) in entries {
            let part = r.at(r.width() * a, 0., r.width() * (b - a), r.height());
            let response = hit(ui, part, ("foot", label));
            if a > 0. {
                ui.painter().vline(
                    part.left(),
                    part.top() + 13. ..=part.bottom() - 13.,
                    Stroke::new(1.0_f32, p.border),
                );
            }
            let col = if response.hovered() {
                p.accent
            } else {
                p.muted
            };
            icon(ui, glyph, part.left_center() + vec2(26., 0.), 19., col);
            let detail = part.shrink2(vec2(9., 0.));
            if r.width() > 950. {
                let t = text(
                    ui,
                    part.left_center() + vec2(47., 0.),
                    label,
                    font(13.),
                    col,
                );
                fit(
                    ui,
                    Rect::from_min_max(pos2(t.right() + 16., part.top()), detail.max),
                    &value,
                    bold(13.),
                    p.text,
                );
            } else {
                text(
                    ui,
                    part.left_center() + vec2(45., -10.),
                    label,
                    font(12.),
                    col,
                );
                fit(
                    ui,
                    Rect::from_min_max(part.left_center() + vec2(45., -3.), detail.max),
                    &value,
                    bold(12.),
                    p.text,
                );
            }
            if response.clicked() {
                self.hardware(device);
            }
        }
    }

    pub(super) fn mini(&mut self, ui: &Ui, r: Rect, p: &Palette) {
        let pause = r.at(r.width() - 68., 0., 30., 28.);
        let expand = r.at(r.width() - 30., 0., 30., 28.);
        icon(ui, Icon::Pulse, r.point(10., 14.), 20., p.accent);
        text(
            ui,
            r.point(29., 14.),
            if self.paused {
                "Pausiert"
            } else {
                "System Dashboard"
            },
            bold(14.),
            p.text,
        );
        if icon_button(
            ui,
            pause,
            "Pause / Weiter",
            if self.paused { Icon::Play } else { Icon::Pause },
            p,
        ) {
            self.paused = !self.paused;
        }
        if icon_button(ui, expand, "Zurück  ·  Esc", Icon::Expand, p) {
            self.toggle_mini(ui.ctx());
        }
        let body = r.at(0., 36., r.width(), r.height() - 36.);
        for (i, m) in metrics(self.latest.as_ref()).into_iter().enumerate() {
            let row = body.cell(i, 1, 4, 3.);
            let at = row.left_center() - vec2(0., 4.);
            icon(ui, m.glyph, at + vec2(9., 0.), 16., p.metrics[i]);
            text(ui, at + vec2(26., 0.), m.name, bold(13.), p.muted);
            text(ui, at + vec2(89., 0.), m.value, bold(14.), p.text);
            right(
                ui,
                row.right_center() - vec2(0., 4.),
                m.info,
                font(12.),
                if m.hot { p.danger } else { p.muted },
            );
            if let Some(percent) = m.percent {
                bar(
                    ui,
                    row.at(0., row.height() - 5., row.width(), 3.),
                    percent / 100.,
                    p.metrics[i],
                    p,
                );
            }
        }
    }
}

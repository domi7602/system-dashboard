use std::time::Instant;

use eframe::egui::{
    self, Align, Color32, FontId, Key, Layout, RichText, Rounding, Sense, Stroke, Vec2,
};
use sysinfo::System;

use crate::collector::{
    read_process_details, send_process_signal, CollectorHandle, ProcessDetails,
};
use crate::history::{accept_history_sample, History};
use crate::model::{
    ellipsize, filter_and_sort_processes, filter_and_sort_vram_processes, format_bytes,
    format_duration, format_rate, vram_percent, ProcessSortKey, Snapshot,
};
use crate::widgets::{
    arc_gauge, blend, card_frame, card_frame_min_height, pill_bar, search_icon, segmented_control,
    sparkline_chart, status_pill, threshold_color, SparklineStyle, ThemeKind, ThemePalette,
};

const MAX_PROCESS_ROWS: usize = 25;

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum HistoryMode {
    CpuRam,
    GpuVram,
    Network,
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum ProcessTab {
    Cpu,
    Vram,
}

const VIEW_SETTINGS_KEY: &str = "system-dashboard.view.v1";

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct ViewSettings {
    theme: ThemeKind,
    interval_secs: f32,
    history_mode: HistoryMode,
    history_minutes: u64,
    process_tab: ProcessTab,
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self {
            theme: ThemeKind::Obsidian,
            interval_secs: 1.0,
            history_mode: HistoryMode::CpuRam,
            history_minutes: 1,
            process_tab: ProcessTab::Cpu,
        }
    }
}

impl ViewSettings {
    fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        let mut settings: Self = storage
            .and_then(|s| eframe::get_value(s, VIEW_SETTINGS_KEY))
            .unwrap_or_default();
        if ![0.5, 1.0, 2.0, 5.0].contains(&settings.interval_secs) {
            settings.interval_secs = 1.0;
        }
        if ![1, 5, 15].contains(&settings.history_minutes) {
            settings.history_minutes = 1;
        }
        settings
    }

    fn store(&self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, VIEW_SETTINGS_KEY, self);
    }
}

struct SelectedProcess {
    pid: u32,
    name: String,
    details: ProcessDetails,
    confirm_kill: bool,
}

pub struct DashboardApp {
    collector: CollectorHandle,
    latest: Option<Snapshot>,
    paused: bool,
    selected_interval: f32,
    theme_kind: ThemeKind,
    history_mode: HistoryMode,
    history_minutes: u64,
    process_tab: ProcessTab,
    search_query: String,
    focus_search_next_frame: bool,

    cpu_sort: (ProcessSortKey, bool),
    vram_sort: (ProcessSortKey, bool),
    selected_process: Option<SelectedProcess>,

    history: History,
    resumed_at: Option<Instant>,

    host_label: String,
    os_label: String,
    kernel_label: String,

    toast: Option<(String, Color32, Instant)>,
}

impl DashboardApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let settings = ViewSettings::load(cc.storage);
        let theme_kind = settings.theme;
        let palette = ThemePalette::from_kind(theme_kind);
        configure_fonts(&cc.egui_ctx);
        configure_style(&cc.egui_ctx, &palette);

        let collector = CollectorHandle::start(cc.egui_ctx.clone(), settings.interval_secs);
        let host = System::host_name().unwrap_or_else(|| "linux".to_string());
        let os = System::long_os_version()
            .or_else(System::name)
            .unwrap_or_else(|| "Linux".to_string());
        let kernel = System::kernel_version().unwrap_or_else(|| "–".to_string());

        Self {
            collector,
            latest: None,
            paused: false,
            selected_interval: settings.interval_secs,
            theme_kind,
            history_mode: settings.history_mode,
            history_minutes: settings.history_minutes,
            process_tab: settings.process_tab,
            search_query: String::new(),
            focus_search_next_frame: false,
            cpu_sort: (ProcessSortKey::Primary, true),
            vram_sort: (ProcessSortKey::Primary, true),
            selected_process: None,
            history: History::default(),
            resumed_at: None,
            host_label: format!("{host}  ·  {os}"),
            os_label: os,
            kernel_label: kernel,
            toast: None,
        }
    }

    fn pull_snapshot(&mut self) {
        if self.paused {
            return;
        }
        let incoming = self
            .collector
            .latest
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        if let Some(snap) = incoming {
            let Some(break_before) = accept_history_sample(&mut self.resumed_at, snap.measured_at)
            else {
                return;
            };
            let gpu = snap.gpu.as_ref();
            self.history.push(
                snap.measured_at,
                [
                    Some(snap.cpu_total.clamp(0.0, 100.0)),
                    Some(snap.ram_percent.clamp(0.0, 100.0)),
                    gpu.and_then(|g| g.utilization).map(|v| v.clamp(0.0, 100.0)),
                    gpu.and_then(|g| vram_percent(g.vram_used, g.vram_total)),
                    Some(snap.net_down.max(0.0) as f32),
                    Some(snap.net_up.max(0.0) as f32),
                ],
                break_before,
            );
            self.latest = Some(snap);
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let wants_kb = ctx.wants_keyboard_input();
        ctx.input(|i| {
            if i.modifiers.ctrl && i.key_pressed(Key::F) {
                self.focus_search_next_frame = true;
            }
            if i.key_pressed(Key::Escape) {
                if !self.search_query.is_empty() {
                    self.search_query.clear();
                } else {
                    self.selected_process = None;
                }
            }
            if !wants_kb {
                if i.key_pressed(Key::Space) {
                    self.toggle_pause();
                } else if i.key_pressed(Key::Slash) {
                    self.focus_search_next_frame = true;
                } else if i.key_pressed(Key::Num1) {
                    self.history_mode = HistoryMode::CpuRam;
                } else if i.key_pressed(Key::Num2) {
                    self.history_mode = HistoryMode::GpuVram;
                } else if i.key_pressed(Key::Num3) {
                    self.history_mode = HistoryMode::Network;
                }
            }
        });
    }

    fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        if !self.paused {
            self.resumed_at = Some(Instant::now());
        }
        self.collector.set_paused(self.paused);
    }

    fn set_toast(&mut self, msg: String, color: Color32) {
        self.toast = Some((msg, color, Instant::now() + std::time::Duration::from_secs(3)));
    }

    fn select_process(&mut self, pid: u32, name: String) {
        let details = read_process_details(pid);
        self.selected_process = Some(SelectedProcess {
            pid,
            name,
            details,
            confirm_kill: false,
        });
    }

    fn active_alert_text(&self) -> Option<String> {
        let snap = self.latest.as_ref()?;
        if let Some(max_temp) = snap.temperatures.iter().map(|t| t.current).reduce(f32::max) {
            if max_temp >= 90.0 {
                return Some(format!("⚠ Temp {max_temp:.0} °C"));
            }
        }
        if snap.cpu_total >= 95.0 {
            return Some(format!("⚠ CPU {:.0} %", snap.cpu_total));
        }
        if snap.ram_percent >= 92.0 {
            return Some(format!("⚠ RAM {:.0} %", snap.ram_percent));
        }
        None
    }
}

impl eframe::App for DashboardApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        ViewSettings {
            theme: self.theme_kind,
            interval_secs: self.selected_interval,
            history_mode: self.history_mode,
            history_minutes: self.history_minutes,
            process_tab: self.process_tab,
        }
        .store(storage);
    }

    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pull_snapshot();
        self.handle_shortcuts(ctx);

        let p = ThemePalette::from_kind(self.theme_kind);

        // Top Header Bar
        egui::TopBottomPanel::top("header")
            .frame(
                egui::Frame::none()
                    .fill(p.bg)
                    .inner_margin(egui::Margin::symmetric(20.0, 8.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    egui::Frame::none()
                        .fill(p.card_alt)
                        .stroke(Stroke::new(1.0_f32, p.border))
                        .rounding(Rounding::same(6.0))
                        .inner_margin(egui::Margin::symmetric(10.0, 4.0))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(&self.host_label)
                                    .size(11.5)
                                    .strong()
                                    .color(p.text),
                            );
                        });

                    ui.add_space(6.0);
                    if self.paused {
                        status_pill(ui, &p, "❚❚  Pausiert", p.orange);
                    } else if self.latest.is_some() {
                        status_pill(ui, &p, "●  Live", p.green);
                    } else {
                        status_pill(ui, &p, "●  Verbinde …", p.muted);
                    }

                    if let Some(alert) = self.active_alert_text() {
                        ui.add_space(6.0);
                        status_pill(ui, &p, &alert, p.red);
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let pause_text = if self.paused { "▶  Weiter" } else { "❚❚  Pause" };
                        let pause_fg = if self.paused { p.green } else { p.text };
                        let pause_btn = egui::Button::new(
                            RichText::new(pause_text)
                                .size(11.5)
                                .strong()
                                .color(pause_fg),
                        )
                        .fill(p.card_alt)
                        .stroke(Stroke::new(1.0_f32, p.border_light))
                        .rounding(Rounding::same(7.0))
                        .min_size(Vec2::new(86.0, 26.0));
                        if ui.add(pause_btn).clicked() {
                            self.toggle_pause();
                        }

                        ui.add_space(10.0);
                        let mut interval = self.selected_interval;
                        if segmented_control(
                            ui,
                            &p,
                            &[(0.5, "0.5s"), (1.0, "1s"), (2.0, "2s"), (5.0, "5s")],
                            &mut interval,
                            p.cyan,
                        ) {
                            self.selected_interval = interval;
                            self.collector.set_interval_secs(interval);
                        }
                        if ui.available_width() > 260.0 {
                            ui.add_space(5.0);
                            ui.label(RichText::new("Intervall").size(11.0).color(p.subtle));
                        }
                        ui.add_space(12.0);

                        let mut theme = self.theme_kind;
                        if segmented_control(
                            ui,
                            &p,
                            &[
                                (ThemeKind::Obsidian, "Obsidian"),
                                (ThemeKind::Nord, "Nord"),
                                (ThemeKind::Light, "Light"),
                            ],
                            &mut theme,
                            p.purple,
                        ) {
                            self.theme_kind = theme;
                            let new_p = ThemePalette::from_kind(theme);
                            configure_style(ctx, &new_p);
                        }
                    });
                });
            });

        // Bottom Status Bar
        egui::TopBottomPanel::bottom("statusbar")
            .frame(
                egui::Frame::none()
                    .fill(p.card)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .inner_margin(egui::Margin::symmetric(20.0, 7.0)),
            )
            .show(ctx, |ui| {
                if let Some((msg, col, until)) = &self.toast {
                    if Instant::now() < *until {
                        ui.label(RichText::new(msg).size(11.0).strong().color(*col));
                        return;
                    }
                }
                self.toast = None;
                let footer_text = if self.latest.is_some() {
                    format!(
                        "Intervall: {}s   ·   Verlauf: {} min   ·   Leertaste: Pause   ·   / Suche   ·   1–3 Verlauf   ·   Klick: Prozess-Details",
                        self.selected_interval, self.history_minutes
                    )
                } else {
                    "Live-Daten werden gesammelt …".to_string()
                };
                ui.label(RichText::new(footer_text).size(11.0).color(p.muted));
            });

        // Main Content
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(p.bg)
                    .inner_margin(egui::Margin::symmetric(20.0, 4.0)),
            )
            .show(ctx, |ui| {
                let avail_w = ui.available_width();
                let avail_h = ui.available_height();
                let gap = 14.0;

                if avail_w >= 860.0 {
                    let right_w = (avail_w * 0.35).clamp(320.0, 520.0);
                    let left_w = (avail_w - right_w - gap).max(400.0);

                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(gap, 12.0);

                        ui.allocate_ui_with_layout(
                            Vec2::new(left_w, avail_h),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_min_width(left_w);
                                ui.set_max_width(left_w);
                                if avail_h < 700.0 {
                                    egui::ScrollArea::vertical()
                                        .id_salt("left_scroll")
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            self.render_left_column(ui, &p, left_w);
                                        });
                                } else {
                                    self.render_left_column(ui, &p, left_w);
                                }
                            },
                        );

                        ui.allocate_ui_with_layout(
                            Vec2::new(right_w, avail_h),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_min_width(right_w);
                                ui.set_max_width(right_w);
                                egui::ScrollArea::vertical()
                                    .id_salt("right_scroll")
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        self.render_right_column(ui, &p);
                                    });
                            },
                        );
                    });
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("single_col_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let col_w = ui.available_width();
                            self.render_left_column(ui, &p, col_w);
                            ui.add_space(10.0);
                            self.render_right_column(ui, &p);
                        });
                }
            });
    }
}

impl DashboardApp {
    fn render_left_column(&mut self, ui: &mut egui::Ui, p: &ThemePalette, left_w: f32) {
        let gap = 12.0;
        if left_w >= 660.0 {
            let cpu_w = (left_w - gap) * 0.58;
            let ram_w = (left_w - gap) * 0.42;

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                let cpu_resp = ui.allocate_ui_with_layout(
                    Vec2::new(cpu_w, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_max_width(cpu_w);
                        self.render_cpu_card(ui, p);
                    },
                );
                let cpu_h = cpu_resp.response.rect.height();
                ui.allocate_ui_with_layout(
                    Vec2::new(ram_w, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_max_width(ram_w);
                        self.render_ram_card(ui, p, Some(cpu_h));
                    },
                );
            });
        } else {
            self.render_cpu_card(ui, p);
            ui.add_space(8.0);
            self.render_ram_card(ui, p, None);
        }

        ui.add_space(8.0);
        self.render_history_card(ui, p);
        ui.add_space(8.0);
        self.render_process_card(ui, p);
    }

    fn render_cpu_card(&self, ui: &mut egui::Ui, p: &ThemePalette) {
        let snap = self.latest.as_ref();
        let alert = snap
            .filter(|s| s.cpu_total >= 90.0)
            .map(|_| p.red);
        card_frame(ui, p, "PROZESSOR", p.cyan, alert, |_| {}, |ui| {
            ui.horizontal(|ui| {
                arc_gauge(ui, p, snap.map(|s| s.cpu_total), p.cyan, "CPU", 82.0, true);
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.add_space(8.0);
                    let model = snap
                        .map(|s| s.cpu_model.as_str())
                        .unwrap_or("Lade CPU-Info …");
                    ui.label(RichText::new(model).size(12.5).strong().color(p.text));
                    let cores = snap.map(|s| s.cpu_per_core.len()).unwrap_or(0);
                    ui.label(
                        RichText::new(format!("{cores} logische Kerne"))
                            .size(11.0)
                            .color(p.muted),
                    );
                });
            });

            ui.add_space(10.0);
            ui.label(
                RichText::new("AUSLASTUNG PRO KERN")
                    .size(10.0)
                    .strong()
                    .color(p.subtle),
            );
            ui.add_space(6.0);

            if let Some(snap) = snap {
                let cols = 4;
                let avail = ui.available_width();
                let col_gap = 16.0;
                let cell_w = ((avail - col_gap * (cols as f32 - 1.0)) / cols as f32).max(40.0);
                for (row_idx, row_vals) in snap.cpu_per_core.chunks(cols).enumerate() {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = col_gap;
                        for (c_idx, &usage) in row_vals.iter().enumerate() {
                            let core_num = row_idx * cols + c_idx + 1;
                            ui.allocate_ui_with_layout(
                                Vec2::new(cell_w, 22.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(format!("C{core_num}"))
                                                .size(10.0)
                                                .monospace()
                                                .color(p.subtle),
                                        );
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(format!("{usage:.0} %"))
                                                        .size(10.0)
                                                        .monospace()
                                                        .color(p.text),
                                                );
                                            },
                                        );
                                    });
                                    pill_bar(ui, p, usage, p.cyan, 5.0, true);
                                },
                            );
                        }
                    });
                    ui.add_space(4.0);
                }
            }
        });
    }

    fn render_ram_card(&self, ui: &mut egui::Ui, p: &ThemePalette, min_height: Option<f32>) {
        let snap = self.latest.as_ref();
        let alert = snap
            .filter(|s| s.ram_percent >= 90.0)
            .map(|_| p.red);
        card_frame_min_height(
            ui,
            p,
            "ARBEITSSPEICHER",
            p.green,
            alert,
            min_height,
            |_| {},
            |ui| {
                ui.horizontal(|ui| {
                    arc_gauge(ui, p, snap.map(|s| s.ram_percent), p.green, "RAM", 82.0, true);
                    ui.add_space(10.0);
                    ui.vertical(|ui| {
                        ui.add_space(12.0);
                        let abs = snap
                            .map(|s| {
                                format!(
                                    "{} / {}",
                                    format_bytes(s.ram_used),
                                    format_bytes(s.ram_total)
                                )
                            })
                            .unwrap_or_else(|| "–".to_string());
                        ui.label(
                            RichText::new(abs)
                                .size(13.5)
                                .monospace()
                                .strong()
                                .color(p.text),
                        );
                        ui.add_space(2.0);
                        let avail = snap
                            .map(|s| format!("Verfügbar: {}", format_bytes(s.ram_available)))
                            .unwrap_or_else(|| "Verfügbar: –".to_string());
                        ui.label(RichText::new(avail).size(11.0).color(p.muted));
                    });
                });

                ui.add_space(10.0);
                let used_box = snap
                    .map(|s| format_bytes(s.ram_used))
                    .unwrap_or_else(|| "–".into());
                let avail_box = snap
                    .map(|s| format_bytes(s.ram_available))
                    .unwrap_or_else(|| "–".into());
                metric_pair_boxes(
                    ui,
                    p,
                    ("BELEGT", &used_box, p.green),
                    ("VERFÜGBAR", &avail_box, p.cyan),
                );

                ui.add_space(10.0);
                let swap_text = snap
                    .map(|s| {
                        format!(
                            "Swap: {} / {}  ({:.1} %)",
                            format_bytes(s.swap_used),
                            format_bytes(s.swap_total),
                            s.swap_percent
                        )
                    })
                    .unwrap_or_else(|| "Swap: –".to_string());
                ui.label(RichText::new(swap_text).size(11.0).color(p.muted));
                ui.add_space(5.0);
                pill_bar(
                    ui,
                    p,
                    snap.map(|s| s.swap_percent).unwrap_or(0.0),
                    p.purple,
                    7.0,
                    true,
                );
            },
        );
    }

    fn render_history_card(&mut self, ui: &mut egui::Ui, p: &ThemePalette) {
        let mut mode = self.history_mode;
        let mut minutes = self.history_minutes;
        let title = format!("LIVE-VERLAUF · LETZTE {minutes} MIN");
        card_frame(
            ui,
            p,
            &title,
            p.purple,
            None,
            |ui| {
                segmented_control(
                    ui,
                    p,
                    &[
                        (HistoryMode::CpuRam, "CPU & RAM"),
                        (HistoryMode::GpuVram, "GPU & VRAM"),
                        (HistoryMode::Network, "Netzwerk"),
                    ],
                    &mut mode,
                    p.cyan,
                );
                ui.add_space(6.0);
                segmented_control(
                    ui,
                    p,
                    &[(1u64, "1 min"), (5, "5 min"), (15, "15 min")],
                    &mut minutes,
                    p.purple,
                );
            },
            |ui| {
                let percent: fn(f32) -> String = |v| format!("{v:.1} %");
                let rate: fn(f32) -> String = |v| format_rate(f64::from(v));
                let group = match self.history_mode {
                    HistoryMode::CpuRam => [
                        (0, p.cyan, "CPU", false, percent),
                        (1, p.green, "RAM", false, percent),
                    ],
                    HistoryMode::GpuVram => [
                        (2, p.orange, "GPU", false, percent),
                        (3, p.red, "VRAM", false, percent),
                    ],
                    HistoryMode::Network => [
                        (4, p.cyan, "Download", true, rate),
                        (5, p.green, "Upload", true, rate),
                    ],
                };
                for (i, (metric, color, label, auto, fmt)) in group.into_iter().enumerate() {
                    if i != 0 {
                        ui.add_space(6.0);
                    }
                    let series = self.history.series(metric, self.history_minutes);
                    sparkline_chart(
                        ui,
                        p,
                        &series,
                        self.history_minutes,
                        SparklineStyle {
                            color,
                            label,
                            auto_scale: auto,
                            formatter: fmt,
                        },
                    );
                }
            },
        );
        if self.history_mode != mode || self.history_minutes != minutes {
            ui.ctx().request_repaint();
        }
        self.history_mode = mode;
        self.history_minutes = minutes;
    }

    fn render_process_card(&mut self, ui: &mut egui::Ui, p: &ThemePalette) {
        enum ProcAction {
            Select(u32, String),
            CopyPid(u32, String),
            Signal(u32, String, bool),
        }
        let mut action: Option<ProcAction> = None;

        let count_text = match (&self.latest, self.process_tab) {
            (Some(s), ProcessTab::Cpu) => {
                let filtered = filter_and_sort_processes(
                    &s.processes,
                    &self.search_query,
                    self.cpu_sort.0,
                    self.cpu_sort.1,
                );
                if self.search_query.trim().is_empty() {
                    format!("TOP {} / {}", filtered.len().min(MAX_PROCESS_ROWS), s.processes.len())
                } else {
                    format!("{} TREFFER / {}", filtered.len(), s.processes.len())
                }
            }
            (Some(s), ProcessTab::Vram) => {
                let filtered = filter_and_sort_vram_processes(
                    &s.vram_processes,
                    &self.search_query,
                    self.vram_sort.0,
                    self.vram_sort.1,
                );
                if self.search_query.trim().is_empty() {
                    if s.vram_processes.is_empty() {
                        "KEINE".to_string()
                    } else {
                        format!("{} AKTIV", filtered.len().min(MAX_PROCESS_ROWS))
                    }
                } else {
                    format!("{} TREFFER / {}", filtered.len(), s.vram_processes.len())
                }
            }
            (None, _) => "TOP 25".to_string(),
        };

        card_frame(
            ui,
            p,
            "PROZESSE",
            p.orange,
            None,
            |ui| {
                ui.label(
                    RichText::new(count_text)
                        .size(11.0)
                        .monospace()
                        .strong()
                        .color(p.muted),
                );
            },
            |ui| {
                ui.horizontal(|ui| {
                    let mut tab = self.process_tab;
                    if segmented_control(
                        ui,
                        p,
                        &[
                            (ProcessTab::Cpu, "CPU-Prozesse"),
                            (ProcessTab::Vram, "VRAM-Prozesse"),
                        ],
                        &mut tab,
                        p.cyan,
                    ) {
                        self.process_tab = tab;
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        egui::Frame::none()
                            .fill(p.card_alt)
                            .stroke(Stroke::new(1.0_f32, p.border))
                            .rounding(Rounding::same(7.0))
                            .inner_margin(egui::Margin::symmetric(8.0, 3.0))
                            .show(ui, |ui| {
                                if !self.search_query.is_empty() {
                                    let clr = ui.add(
                                        egui::Button::new(
                                            RichText::new("×").size(12.0).color(p.muted),
                                        )
                                        .fill(Color32::TRANSPARENT)
                                        .stroke(Stroke::NONE),
                                    );
                                    if clr.clicked() {
                                        self.search_query.clear();
                                    }
                                }
                                let edit = egui::TextEdit::singleline(&mut self.search_query)
                                    .desired_width(156.0)
                                    .hint_text("Filter (Name / PID) …")
                                    .frame(false);
                                let resp = ui.add(edit);
                                if self.focus_search_next_frame {
                                    resp.request_focus();
                                    self.focus_search_next_frame = false;
                                }
                                ui.add_space(2.0);
                                search_icon(ui, p.muted);
                            });
                    });
                });

                ui.add_space(6.0);
                let detail_reserve = if self.selected_process.is_some() { 78.0 } else { 0.0 };
                let table_action = self.render_process_table(ui, p, detail_reserve);
                if let Some(a) = table_action {
                    action = Some(match a {
                        TableAction::Select(pid, name) => ProcAction::Select(pid, name),
                        TableAction::CopyPid(pid, name) => ProcAction::CopyPid(pid, name),
                        TableAction::Signal(pid, name, force) => ProcAction::Signal(pid, name, force),
                    });
                }

                // Detail-Leiste für ausgewählten Prozess
                let mut close_selected = false;
                if let Some(sel) = &mut self.selected_process {
                    ui.add_space(6.0);
                    let mem_str = self
                        .latest
                        .as_ref()
                        .and_then(|s| s.processes.iter().find(|pr| pr.pid == sel.pid))
                        .map(|pr| format_bytes(pr.memory_bytes))
                        .or_else(|| sel.details.memory_bytes.map(format_bytes))
                        .unwrap_or_else(|| "–".to_string());

                    egui::Frame::none()
                        .fill(p.card_alt)
                        .stroke(Stroke::new(1.0_f32, p.border_light))
                        .rounding(Rounding::same(8.0))
                        .inner_margin(egui::Margin::symmetric(10.0, 7.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("PID {}", sel.pid))
                                        .size(11.0)
                                        .monospace()
                                        .strong()
                                        .color(p.cyan),
                                );
                                ui.label(
                                    RichText::new(&sel.name)
                                        .size(11.5)
                                        .strong()
                                        .color(p.text),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "·  RAM: {mem_str}  ·  Threads: {}  ·  {}",
                                        sel.details.threads, sel.details.state
                                    ))
                                    .size(10.5)
                                    .color(p.muted),
                                );

                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(RichText::new("×").size(11.0).color(p.muted))
                                                .fill(Color32::TRANSPARENT)
                                                .stroke(Stroke::NONE),
                                        )
                                        .clicked()
                                    {
                                        close_selected = true;
                                        return;
                                    }

                                    if sel.confirm_kill {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("Abbrechen").size(10.5).color(p.muted),
                                                )
                                                .fill(p.card)
                                                .rounding(Rounding::same(5.0)),
                                            )
                                            .clicked()
                                        {
                                            sel.confirm_kill = false;
                                        }
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("SIGKILL").size(10.5).strong().color(p.red),
                                                )
                                                .fill(blend(p.red, p.card, 0.2))
                                                .rounding(Rounding::same(5.0)),
                                            )
                                            .clicked()
                                        {
                                            action = Some(ProcAction::Signal(sel.pid, sel.name.clone(), true));
                                        }
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("SIGTERM").size(10.5).strong().color(p.orange),
                                                )
                                                .fill(blend(p.orange, p.card, 0.2))
                                                .rounding(Rounding::same(5.0)),
                                            )
                                            .clicked()
                                        {
                                            action = Some(ProcAction::Signal(sel.pid, sel.name.clone(), false));
                                        }
                                    } else {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("Beenden").size(10.5).color(p.red),
                                                )
                                                .fill(blend(p.red, p.card, 0.14))
                                                .rounding(Rounding::same(5.0)),
                                            )
                                            .clicked()
                                        {
                                            sel.confirm_kill = true;
                                        }
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("PID kopieren").size(10.5).color(p.cyan),
                                                )
                                                .fill(p.card)
                                                .rounding(Rounding::same(5.0)),
                                            )
                                            .clicked()
                                        {
                                            action = Some(ProcAction::CopyPid(sel.pid, sel.name.clone()));
                                        }
                                    }
                                });
                            });

                            ui.add_space(2.0);
                            ui.label(
                                RichText::new(ellipsize(&sel.details.cmdline, 110))
                                    .size(10.0)
                                    .monospace()
                                    .color(p.subtle),
                            );
                        });
                }
                if close_selected {
                    self.selected_process = None;
                }
            },
        );

        if let Some(act) = action {
            match act {
                ProcAction::Select(pid, name) => self.select_process(pid, name),
                ProcAction::CopyPid(pid, name) => {
                    ui.ctx().copy_text(pid.to_string());
                    self.set_toast(format!("✓ PID {pid} ({name}) in Zwischenablage kopiert"), p.cyan);
                }
                ProcAction::Signal(pid, name, force) => {
                    match send_process_signal(pid, force) {
                        Ok(()) => {
                            let sig_name = if force { "SIGKILL" } else { "SIGTERM" };
                            self.set_toast(
                                format!("✓ {sig_name} an PID {pid} ({name}) gesendet"),
                                p.green,
                            );
                            self.selected_process = None;
                        }
                        Err(err) => {
                            self.set_toast(format!("✗ {err}"), p.red);
                        }
                    }
                }
            }
        }
    }

    fn render_process_table(
        &mut self,
        ui: &mut egui::Ui,
        p: &ThemePalette,
        reserve_bottom: f32,
    ) -> Option<TableAction> {
        let mut out_action: Option<TableAction> = None;
        let (primary_title, secondary_title) = match self.process_tab {
            ProcessTab::Cpu => ("CPU %", "RAM %"),
            ProcessTab::Vram => ("VRAM (ca.)", "Anteil"),
        };

        let sort_state = match self.process_tab {
            ProcessTab::Cpu => &mut self.cpu_sort,
            ProcessTab::Vram => &mut self.vram_sort,
        };

        let header_rect = ui.available_rect_before_wrap();
        let header_h = 26.0;
        let (h_rect, _) =
            ui.allocate_exact_size(Vec2::new(header_rect.width(), header_h), Sense::hover());
        ui.painter().rect_filled(h_rect, Rounding::same(4.0), p.card_alt);

        let w = h_rect.width();
        let show_mem_col = w >= 560.0;
        let sec_x = w - 12.0;
        let pri_x = w - 122.0;
        let mem_x = w - 232.0;
        let name_x = 74.0;
        let name_right_limit = if show_mem_col { mem_x - 86.0 } else { pri_x - 76.0 };

        let mut draw_sort_btn = |x: f32, width: f32, align: Align, label: &str, key: ProcessSortKey| {
            let active = sort_state.0 == key;
            let arrow = if active {
                if sort_state.1 { " ▼" } else { " ▲" }
            } else {
                ""
            };
            let btn_rect = egui::Rect::from_min_size(
                egui::Pos2::new(h_rect.left() + x, h_rect.top()),
                Vec2::new(width, header_h),
            );
            let resp = ui.interact(
                btn_rect,
                ui.id().with((label, self.process_tab as u8)),
                Sense::click(),
            );
            let color = if active || resp.hovered() { p.cyan } else { p.muted };
            let (anchor, text_x) = match align {
                Align::Min => (egui::Align2::LEFT_CENTER, btn_rect.left()),
                _ => (egui::Align2::RIGHT_CENTER, btn_rect.right()),
            };
            ui.painter().text(
                egui::Pos2::new(text_x, btn_rect.center().y),
                anchor,
                format!("{label}{arrow}"),
                FontId::proportional(10.5),
                color,
            );
            if resp.clicked() {
                if sort_state.0 == key {
                    sort_state.1 = !sort_state.1;
                } else {
                    sort_state.0 = key;
                    sort_state.1 = !matches!(key, ProcessSortKey::Pid | ProcessSortKey::Name);
                }
            }
        };

        draw_sort_btn(12.0, 54.0, Align::Min, "PID", ProcessSortKey::Pid);
        draw_sort_btn(
            name_x,
            (name_right_limit - name_x).max(60.0),
            Align::Min,
            "PROZESS",
            ProcessSortKey::Name,
        );
        if show_mem_col {
            ui.painter().text(
                egui::Pos2::new(h_rect.left() + mem_x, h_rect.center().y),
                egui::Align2::RIGHT_CENTER,
                "RAM",
                FontId::proportional(10.5),
                p.subtle,
            );
        }
        draw_sort_btn(pri_x - 86.0, 86.0, Align::Max, primary_title, ProcessSortKey::Primary);
        draw_sort_btn(sec_x - 86.0, 86.0, Align::Max, secondary_title, ProcessSortKey::Secondary);

        let row_h = 30.0;
        let scroll_h = (ui.available_height() - reserve_bottom - 18.0).max(90.0);
        let selected_pid = self.selected_process.as_ref().map(|s| s.pid);

        egui::ScrollArea::vertical()
            .max_height(scroll_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let Some(snap) = self.latest.as_ref() else {
                    ui.add_space(12.0);
                    ui.label(RichText::new("Warte auf Prozessdaten …").size(12.0).color(p.muted));
                    return;
                };

                struct RowView {
                    pid: u32,
                    name: String,
                    mem_text: String,
                    pri_text: String,
                    pri_pct: Option<f32>,
                    pri_col: Color32,
                    sec_text: String,
                    sec_pct: Option<f32>,
                    sec_col: Color32,
                }

                let rows: Vec<RowView> = match self.process_tab {
                    ProcessTab::Cpu => filter_and_sort_processes(
                        &snap.processes,
                        &self.search_query,
                        self.cpu_sort.0,
                        self.cpu_sort.1,
                    )
                    .into_iter()
                    .take(MAX_PROCESS_ROWS)
                    .map(|pr| {
                        let col = if pr.cpu_percent >= 50.0 {
                            p.red
                        } else if pr.cpu_percent >= 20.0 {
                            p.orange
                        } else {
                            p.cyan
                        };
                        RowView {
                            pid: pr.pid,
                            name: pr.name,
                            mem_text: format_bytes(pr.memory_bytes),
                            pri_text: format!("{:.1} %", pr.cpu_percent),
                            pri_pct: Some(pr.cpu_percent),
                            pri_col: col,
                            sec_text: format!("{:.1} %", pr.memory_percent),
                            sec_pct: Some(pr.memory_percent),
                            sec_col: p.green,
                        }
                    })
                    .collect(),
                    ProcessTab::Vram => {
                        let total_vram = snap.vram_process_capacity.unwrap_or(0);
                        filter_and_sort_vram_processes(
                            &snap.vram_processes,
                            &self.search_query,
                            self.vram_sort.0,
                            self.vram_sort.1,
                        )
                        .into_iter()
                        .take(MAX_PROCESS_ROWS)
                        .map(|pr| {
                            let (bytes, percent, pct) =
                                process_vram_display(pr.vram_used, total_vram);
                            let mem_text = snap
                                .processes
                                .iter()
                                .find(|p_info| p_info.pid == pr.pid)
                                .map(|p_info| format_bytes(p_info.memory_bytes))
                                .unwrap_or_else(|| "–".to_string());
                            RowView {
                                pid: pr.pid,
                                name: pr.name,
                                mem_text,
                                pri_text: bytes,
                                pri_pct: pct,
                                pri_col: p.red,
                                sec_text: percent,
                                sec_pct: pct,
                                sec_col: p.purple,
                            }
                        })
                        .collect()
                    }
                };

                if rows.is_empty() {
                    ui.add_space(14.0);
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            RichText::new("Keine passenden Prozesse gefunden")
                                .size(12.0)
                                .color(p.muted),
                        );
                    });
                    return;
                }

                let max_name_chars = (((name_right_limit - name_x) / 7.2).floor() as usize).max(12);
                let row_divider = blend(p.border, p.card, 0.45);

                for (idx, row) in rows.iter().enumerate() {
                    let avail_w = ui.available_width();
                    let (r_rect, resp) =
                        ui.allocate_exact_size(Vec2::new(avail_w, row_h), Sense::click());
                    let painter = ui.painter_at(r_rect);
                    let is_sel = selected_pid == Some(row.pid);
                    let bg = if is_sel {
                        blend(p.cyan, p.card_hover, 0.22)
                    } else if resp.hovered() {
                        p.card_hover
                    } else if idx % 2 == 0 {
                        blend(p.card_alt, p.card, 0.45)
                    } else {
                        p.card
                    };
                    painter.rect_filled(r_rect, Rounding::ZERO, bg);
                    painter.line_segment(
                        [
                            egui::Pos2::new(r_rect.left(), r_rect.bottom() - 0.5),
                            egui::Pos2::new(r_rect.right(), r_rect.bottom() - 0.5),
                        ],
                        Stroke::new(0.5_f32, row_divider),
                    );

                    let ind = egui::Rect::from_min_size(
                        egui::Pos2::new(r_rect.left() + 3.0, r_rect.top() + 8.0),
                        Vec2::new(3.0, row_h - 16.0),
                    );
                    painter.rect_filled(ind, Rounding::same(2.0), row.pri_col);

                    painter.text(
                        egui::Pos2::new(r_rect.left() + 12.0, r_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        row.pid.to_string(),
                        FontId::monospace(10.5),
                        p.muted,
                    );

                    painter.text(
                        egui::Pos2::new(r_rect.left() + name_x, r_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        ellipsize(&row.name, max_name_chars),
                        FontId::proportional(12.0),
                        p.text,
                    );

                    if show_mem_col {
                        painter.text(
                            egui::Pos2::new(r_rect.left() + mem_x, r_rect.center().y),
                            egui::Align2::RIGHT_CENTER,
                            &row.mem_text,
                            FontId::monospace(10.5),
                            p.muted,
                        );
                    }

                    let row_pri_x = r_rect.left() + pri_x;
                    let row_sec_x = r_rect.left() + sec_x;
                    painter.text(
                        egui::Pos2::new(row_pri_x, r_rect.top() + 9.0),
                        egui::Align2::RIGHT_CENTER,
                        &row.pri_text,
                        FontId::monospace(10.5),
                        row.pri_col,
                    );
                    if let Some(percent) = row.pri_pct {
                        draw_mini_bar(
                            &painter,
                            p,
                            row_pri_x - 64.0,
                            r_rect.top() + 20.0,
                            64.0,
                            percent,
                            row.pri_col,
                        );
                    }

                    painter.text(
                        egui::Pos2::new(row_sec_x, r_rect.top() + 9.0),
                        egui::Align2::RIGHT_CENTER,
                        &row.sec_text,
                        FontId::monospace(10.5),
                        row.sec_col,
                    );
                    if let Some(percent) = row.sec_pct {
                        draw_mini_bar(
                            &painter,
                            p,
                            row_sec_x - 64.0,
                            r_rect.top() + 20.0,
                            64.0,
                            percent,
                            row.sec_col,
                        );
                    }

                    if resp.clicked() {
                        out_action = Some(TableAction::Select(row.pid, row.name.clone()));
                    }
                    resp.context_menu(|ui| {
                        if ui.button("PID kopieren").clicked() {
                            out_action = Some(TableAction::CopyPid(row.pid, row.name.clone()));
                            ui.close_menu();
                        }
                        if ui.button("Details anzeigen").clicked() {
                            out_action = Some(TableAction::Select(row.pid, row.name.clone()));
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button("Beenden (SIGTERM)").clicked() {
                            out_action = Some(TableAction::Signal(row.pid, row.name.clone(), false));
                            ui.close_menu();
                        }
                        if ui.button("Sofort beenden (SIGKILL)").clicked() {
                            out_action = Some(TableAction::Signal(row.pid, row.name.clone(), true));
                            ui.close_menu();
                        }
                    });
                }
            },
        );
        out_action
    }

    fn render_right_column(&self, ui: &mut egui::Ui, p: &ThemePalette) {
        let snap = self.latest.as_ref();

        // Festplatten
        card_frame(ui, p, "FESTPLATTEN", p.orange, None, |_| {}, |ui| {
            if let Some(snap) = snap {
                for disk in &snap.disks {
                    let dev = disk.device.strip_prefix("/dev/").unwrap_or(&disk.device);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{}  ·  {dev}", disk.mountpoint))
                                .size(12.0)
                                .strong()
                                .color(p.text),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{:.1} %", disk.percent))
                                    .size(12.0)
                                    .monospace()
                                    .strong()
                                    .color(threshold_color(disk.percent, p.orange, p)),
                            );
                        });
                    });
                    ui.add_space(3.0);
                    pill_bar(ui, p, disk.percent, p.orange, 6.0, true);
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new(format!(
                            "{} von {} belegt  ·  {}",
                            format_bytes(disk.used),
                            format_bytes(disk.total),
                            disk.fstype
                        ))
                        .size(10.5)
                        .color(p.subtle),
                    );
                    ui.add_space(6.0);
                }
            }

            let read_rate = snap.map(|s| format_rate(s.disk_read_rate)).unwrap_or_else(|| "–".into());
            let write_rate = snap.map(|s| format_rate(s.disk_write_rate)).unwrap_or_else(|| "–".into());
            metric_pair_boxes(
                ui,
                p,
                ("↓ LESEN", &read_rate, p.orange),
                ("↑ SCHREIBEN", &write_rate, p.purple),
            );
        });

        ui.add_space(8.0);

        // Netzwerk
        card_frame(ui, p, "NETZWERK", p.cyan, None, |_| {}, |ui| {
            let down = snap.map(|s| format_rate(s.net_down)).unwrap_or_else(|| "–".into());
            let up = snap.map(|s| format_rate(s.net_up)).unwrap_or_else(|| "–".into());
            metric_pair_boxes(ui, p, ("↓ DOWNLOAD", &down, p.cyan), ("↑ UPLOAD", &up, p.green));
            ui.add_space(5.0);
            let total = snap
                .map(|s| {
                    format!(
                        "Gesamt: ↓ {}    ↑ {}",
                        format_bytes(s.net_total_down),
                        format_bytes(s.net_total_up)
                    )
                })
                .unwrap_or_else(|| "Gesamt: ↓ –    ↑ –".into());
            ui.label(RichText::new(total).size(11.0).color(p.muted));
        });

        ui.add_space(8.0);

        // Grafikkarte
        let gpu_alert = snap
            .and_then(|s| s.gpu.as_ref())
            .filter(|g| g.temperature.unwrap_or(0.0) >= 85.0)
            .map(|_| p.red);
        card_frame(
            ui,
            p,
            "GRAFIKKARTE",
            p.red,
            gpu_alert,
            |_| {},
            |ui| {
                if let Some(gpu) = snap.and_then(|s| s.gpu.as_ref()) {
                    let vram_pct = vram_percent(gpu.vram_used, gpu.vram_total);
                    let vram_bytes = match (gpu.vram_used, gpu.vram_total) {
                        (Some(used), total) if total > 0 => {
                            format!("{} / {}", format_bytes(used), format_bytes(total))
                        }
                        (Some(used), _) => {
                            format!("{} belegt · Kapazität unbekannt", format_bytes(used))
                        }
                        (None, _) => "Keine Messdaten".to_owned(),
                    };
                    ui.label(RichText::new(&gpu.name).size(12.0).strong().color(p.muted));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(vram_bytes)
                                .size(15.0)
                                .monospace()
                                .strong()
                                .color(p.text),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            match gpu.temperature {
                                Some(t) => {
                                    let col = if t >= 85.0 {
                                        p.red
                                    } else if t >= 70.0 {
                                        p.orange
                                    } else {
                                        p.green
                                    };
                                    status_pill(ui, p, &format!("{t:.1} °C"), col);
                                }
                                None => {
                                    ui.label(RichText::new("Temp. –").size(11.5).color(p.muted));
                                }
                            }
                        });
                    });
                    ui.add_space(5.0);
                    if let Some(value) = vram_pct {
                        pill_bar(ui, p, value, p.red, 7.0, true);
                    }
                    ui.add_space(5.0);
                    let shown = |value: Option<f32>| {
                        value.map_or_else(|| "Keine Messdaten".to_owned(), |v| format!("{v:.1} %"))
                    };
                    ui.label(
                        RichText::new(format!(
                            "VRAM: {}    GPU: {}",
                            shown(vram_pct),
                            shown(gpu.utilization.map(|v| v.clamp(0.0, 100.0)))
                        ))
                        .size(11.0)
                        .color(p.muted),
                    );
                    let core_clk = gpu
                        .core_clock_mhz
                        .map(|v| format!("{v:.0} MHz"))
                        .unwrap_or_else(|| "–".into());
                    let mem_clk = gpu
                        .memory_clock_mhz
                        .map(|v| format!("{v:.0} MHz"))
                        .unwrap_or_else(|| "–".into());
                    let power = gpu
                        .power_watts
                        .map(|v| format!("{v:.1} W"))
                        .unwrap_or_else(|| "–".into());
                    let fan = gpu
                        .fan_rpm
                        .map(|v| format!("{v:.0} RPM"))
                        .unwrap_or_else(|| "–".into());
                    let volt = gpu
                        .voltage_mv
                        .map(|v| format!("{v:.0} mV"))
                        .unwrap_or_else(|| "–".into());
                    ui.add_space(5.0);
                    compact_metric_row(ui, p, &[("GPU-TAKT", &core_clk), ("VRAM-TAKT", &mem_clk)]);
                    ui.add_space(4.0);
                    compact_metric_row(
                        ui,
                        p,
                        &[("LEISTUNG", &power), ("LÜFTER", &fan), ("SPANNUNG", &volt)],
                    );
                } else {
                    ui.label(
                        RichText::new(if snap.is_none() {
                            "Messdaten werden gesammelt …"
                        } else {
                            "Keine GPU-Messdaten verfügbar"
                        })
                        .size(12.0)
                        .color(p.muted),
                );
            }
        });

        ui.add_space(8.0);

        // System & Sensoren
        let temp_alert = snap
            .and_then(|s| s.temperatures.iter().map(|t| t.current).reduce(f32::max))
            .filter(|&t| t >= 85.0)
            .map(|_| p.red);
        card_frame(ui, p, "SYSTEM & SENSOREN", p.purple, temp_alert, |_| {}, |ui| {
            let uptime = snap.map(|s| format_duration(s.uptime)).unwrap_or_else(|| "–".into());
            for (k, v) in [
                ("Betriebssystem", self.os_label.as_str()),
                ("Kernel", self.kernel_label.as_str()),
                ("Laufzeit", uptime.as_str()),
            ] {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(k).size(11.5).color(p.muted));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(v).size(11.5).strong().color(p.text));
                    });
                });
                ui.add_space(1.5);
            }

            ui.add_space(5.0);
            let sep_rect = ui.available_rect_before_wrap();
            let (s_rect, _) = ui.allocate_exact_size(Vec2::new(sep_rect.width(), 1.0), Sense::hover());
            ui.painter().rect_filled(s_rect, Rounding::ZERO, p.border);
            ui.add_space(6.0);

            ui.label(
                RichText::new("TEMPERATUREN")
                    .size(10.0)
                    .strong()
                    .color(p.subtle),
            );
            ui.add_space(4.0);

            if let Some(snap) = snap {
                for sensor in &snap.temperatures {
                    let sensor_label = if sensor.label.is_empty()
                        || sensor.name.eq_ignore_ascii_case(&sensor.label)
                    {
                        sensor.name.clone()
                    } else {
                        format!("{} · {}", sensor.name, sensor.label)
                    };
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(sensor_label)
                                .size(11.0)
                                .color(p.muted),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let col = if sensor.current >= 90.0 {
                                p.red
                            } else if sensor.current >= 75.0 {
                                p.orange
                            } else {
                                p.green
                            };
                            egui::Frame::none()
                                .fill(blend(col, p.card, 0.14))
                                .rounding(Rounding::same(4.0))
                                .inner_margin(egui::Margin::symmetric(7.0, 2.0))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(format!("{:.1} °C", sensor.current))
                                            .size(10.5)
                                            .monospace()
                                            .strong()
                                            .color(col),
                                    );
                                });
                        });
                    });
                    ui.add_space(2.0);
                }
            }
        });
        ui.add_space(10.0);
    }
}

enum TableAction {
    Select(u32, String),
    CopyPid(u32, String),
    Signal(u32, String, bool),
}

fn metric_pair_boxes(
    ui: &mut egui::Ui,
    p: &ThemePalette,
    left: (&str, &str, Color32),
    right: (&str, &str, Color32),
) {
    let gap = 8.0;
    let mx = 10.0;
    let w = ((ui.available_width() - gap) / 2.0).max(80.0);
    let inner_w = (w - mx * 2.0).max(40.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (title, val, col) in [left, right] {
            ui.allocate_ui_with_layout(Vec2::new(w, 42.0), Layout::top_down(Align::Min), |ui| {
                egui::Frame::none()
                    .fill(p.card_alt)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .rounding(Rounding::same(8.0))
                    .inner_margin(egui::Margin::symmetric(mx, 6.0))
                    .show(ui, |ui| {
                        ui.set_width(inner_w);
                        ui.label(RichText::new(title).size(9.5).strong().color(p.subtle));
                        ui.add_space(1.0);
                        ui.label(
                            RichText::new(val)
                                .size(13.0)
                                .monospace()
                                .strong()
                                .color(col),
                        );
                    });
            });
        }
    });
}

fn compact_metric_row(ui: &mut egui::Ui, p: &ThemePalette, items: &[(&str, &str)]) {
    if items.is_empty() {
        return;
    }
    let gap = 6.0;
    let mx = 7.0;
    let count = items.len() as f32;
    let w = ((ui.available_width() - gap * (count - 1.0)) / count).max(54.0);
    let inner_w = (w - mx * 2.0).max(30.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for &(title, val) in items {
            ui.allocate_ui_with_layout(Vec2::new(w, 30.0), Layout::top_down(Align::Min), |ui| {
                egui::Frame::none()
                    .fill(p.card_alt)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .rounding(Rounding::same(6.0))
                    .inner_margin(egui::Margin::symmetric(mx, 3.5))
                    .show(ui, |ui| {
                        ui.set_width(inner_w);
                        ui.label(RichText::new(title).size(8.5).strong().color(p.subtle));
                        ui.label(
                            RichText::new(val)
                                .size(10.5)
                                .monospace()
                                .strong()
                                .color(p.text),
                        );
                    });
            });
        }
    });
}

fn process_vram_display(used: u64, total: u64) -> (String, String, Option<f32>) {
    let percent = (total > 0).then(|| (used as f64 / total as f64 * 100.0) as f32);
    let label = percent.map_or_else(|| "–".to_owned(), |value| format!("{value:.1} %"));
    (format_bytes(used), label, percent)
}

fn draw_mini_bar(
    painter: &egui::Painter,
    p: &ThemePalette,
    x: f32,
    y: f32,
    w: f32,
    percent: f32,
    color: Color32,
) {
    let h = 4.0;
    let track = egui::Rect::from_min_size(egui::Pos2::new(x, y), Vec2::new(w, h));
    painter.rect_filled(track, Rounding::same(2.0), p.border);
    let clamped = percent.clamp(0.0, 100.0);
    if clamped > 0.0 {
        let fw = (w * (clamped / 100.0)).max(h).min(w);
        let fill = egui::Rect::from_min_size(egui::Pos2::new(x, y), Vec2::new(fw, h));
        painter.rect_filled(fill, Rounding::same(2.0), color);
    }
}

fn read_first_font(candidates: &[&str]) -> Option<Vec<u8>> {
    candidates.iter().find_map(|path| std::fs::read(path).ok())
}

fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    if let Some(bytes) = read_first_font(&[
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ]) {
        fonts
            .font_data
            .insert("dejavu".to_owned(), egui::FontData::from_owned(bytes));
        if let Some(fam) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
            fam.push("dejavu".to_owned());
        }
    }
    if let Some(bytes) = read_first_font(&[
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    ]) {
        fonts
            .font_data
            .insert("dejavu_mono".to_owned(), egui::FontData::from_owned(bytes));
        if let Some(fam) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
            fam.push("dejavu_mono".to_owned());
        }
    }
    ctx.set_fonts(fonts);
}

fn configure_style(ctx: &egui::Context, p: &ThemePalette) {
    let mut visuals = if p.is_dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = p.bg;
    visuals.window_fill = p.card;
    visuals.extreme_bg_color = p.card_alt;
    visuals.widgets.noninteractive.bg_fill = p.card;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text);
    visuals.widgets.inactive.bg_fill = p.card_alt;
    visuals.widgets.hovered.bg_fill = p.card_hover;
    visuals.widgets.active.bg_fill = p.card_hover;
    visuals.selection.bg_fill = blend(p.cyan, p.bg, 0.3);
    ctx.set_visuals(visuals);
}

#[cfg(test)]
mod settings_tests {
    use super::*;
    use eframe::Storage;
    use std::collections::HashMap;

    #[derive(Default)]
    struct MemoryStorage(HashMap<String, String>);
    impl eframe::Storage for MemoryStorage {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_owned(), value);
        }
        fn flush(&mut self) {}
    }

    #[test]
    fn view_settings_restore_and_validate() {
        let settings = ViewSettings {
            theme: ThemeKind::Nord,
            interval_secs: 0.5,
            history_mode: HistoryMode::Network,
            history_minutes: 15,
            process_tab: ProcessTab::Vram,
        };
        let mut storage = MemoryStorage::default();
        settings.store(&mut storage);
        let restored = ViewSettings::load(Some(&storage));
        assert!(restored.theme == ThemeKind::Nord, "Nord erwartet");
        assert_eq!(restored.interval_secs, 0.5);
        assert!(restored.history_mode == HistoryMode::Network);
        assert_eq!(restored.history_minutes, 15);
        assert!(restored.process_tab == ProcessTab::Vram);
    }

    #[test]
    fn view_settings_defaults_on_invalid_or_absent_storage() {
        let mut storage = MemoryStorage::default();
        let settings = ViewSettings {
            interval_secs: 7.0,
            history_minutes: 17,
            ..ViewSettings::default()
        };
        settings.store(&mut storage);
        for restored in [ViewSettings::load(Some(&storage)), ViewSettings::load(None)] {
            assert_eq!(restored.interval_secs, 1.0);
            assert_eq!(restored.history_minutes, 1);
            assert!(restored.theme == ThemeKind::Obsidian);
        }
        storage.set_string(VIEW_SETTINGS_KEY, "unparseable{".to_owned());
        assert_eq!(ViewSettings::load(Some(&storage)).interval_secs, 1.0);
    }
}

#[cfg(test)]
mod vram_row_tests {
    use super::*;

    #[test]
    fn process_vram_preserves_bytes_without_inventing_a_percentage() {
        assert_eq!(
            process_vram_display(1024, 0),
            (format_bytes(1024), "–".into(), None)
        );
        assert_eq!(
            process_vram_display(0, 4096),
            (format_bytes(0), "0.0 %".into(), Some(0.0))
        );
        assert_eq!(
            process_vram_display(1024, 4096),
            (format_bytes(1024), "25.0 %".into(), Some(25.0))
        );
    }
}

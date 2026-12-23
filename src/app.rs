mod hardware;
mod overview;
mod preferences;
mod processes;
use preferences::Preferences;

use crate::chart::{plot, Curve};
use crate::collector::{
    read_process_details, send_process_signal, CollectorHandle, ProcessDetails,
};
use crate::model::{
    ellipsize, filter_and_sort_processes, filter_and_sort_vram_processes, format_bytes,
    format_duration, format_rate, vram_percent, ProcessData, ProcessSortKey, Snapshot,
};
use crate::theme::{bold, configure_fonts, font, mix, Palette, ThemeKind};
use crate::widgets::*;
use egui::{pos2, vec2, Color32, Key, Rect, Stroke, Ui, Vec2, ViewportCommand};
use std::time::{Duration, Instant};
use sysinfo::System;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Overview,
    Processes,
    Hardware,
    History,
    Settings,
}

const PAGES: [(Page, &str, Icon); 5] = [
    (Page::Overview, "Übersicht", Icon::Grid),
    (Page::Processes, "Prozesse", Icon::Tasks),
    (Page::Hardware, "Hardware", Icon::Cpu),
    (Page::History, "Verlauf", Icon::Chart),
    (Page::Settings, "Einstellungen", Icon::Settings),
];

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Device {
    Cpu,
    Gpu,
    Drives,
    Network,
    Sensors,
    System,
}

const PROFILES: [(f32, &str, &str); 4] = [
    (5., "Eco", "5 s"),
    (2., "Ruhig", "2 s"),
    (1., "Balanced", "1 s"),
    (0.5, "Performance", "0,5 s"),
];

const GROUPS: [(HistoryMode, &str); 3] = [
    (HistoryMode::CpuRam, "CPU & RAM"),
    (HistoryMode::GpuVram, "GPU & VRAM"),
    (HistoryMode::Network, "Netzwerk"),
];

const PROCESS_TABS: [(ProcessTab, &str); 3] = [
    (ProcessTab::Cpu, "CPU"),
    (ProcessTab::Ram, "RAM"),
    (ProcessTab::Vram, "VRAM"),
];

impl ProcessTab {
    fn demand(self) -> ProcessData {
        if self == Self::Vram {
            ProcessData::Vram
        } else {
            ProcessData::CpuRam
        }
    }
    fn sort(self) -> (ProcessSortKey, bool) {
        (
            if self == Self::Ram {
                ProcessSortKey::Secondary
            } else {
                ProcessSortKey::Primary
            },
            true,
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum HistoryMode {
    CpuRam,
    GpuVram,
    Network,
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum ProcessTab {
    Cpu,
    Ram,
    Vram,
}

const VIEW_SETTINGS_KEY: &str = "system-dashboard.view.v1";

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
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
            theme: ThemeKind::Graphite,
            interval_secs: 1.0,
            history_mode: HistoryMode::CpuRam,
            history_minutes: 1,
            process_tab: ProcessTab::Cpu,
        }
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
    settings: ViewSettings,
    preferences: Preferences,
    preview: Option<ThemeKind>,
    installed_theme: ThemeKind,
    page: Page,
    device: Device,
    paused: bool,
    restore_window: Option<(Vec2, bool)>,
    search_query: String,
    focus_search: bool,
    sort: (ProcessSortKey, bool),
    reset_scroll: bool,
    selected: Option<SelectedProcess>,
    host: String,
    os: String,
    kernel: String,
    toast: Option<(String, Instant)>,
}

impl DashboardApp {
    pub fn new(ctx: egui::Context) -> Self {
        let (preferences, settings) = Preferences::load();
        configure_fonts(&ctx);
        ctx.options_mut(|options| options.zoom_with_keyboard = false);
        settings.theme.palette().install(&ctx);
        Self {
            collector: CollectorHandle::start(
                ctx.clone(),
                settings.interval_secs,
                settings.process_tab.demand(),
            ),
            preferences,
            installed_theme: settings.theme,
            sort: settings.process_tab.sort(),
            settings,
            preview: None,
            latest: None,
            page: Page::Overview,
            device: Device::Cpu,
            paused: false,
            restore_window: None,
            search_query: String::new(),
            focus_search: false,
            reset_scroll: true,
            selected: None,
            toast: None,
            host: System::host_name().unwrap_or_else(|| "Unbekannt".into()),
            os: System::long_os_version()
                .or_else(System::name)
                .unwrap_or_else(|| "Unbekannt".into()),
            kernel: System::kernel_version().unwrap_or_else(|| "–".into()),
        }
    }

    fn set_process_tab(&mut self, tab: ProcessTab) {
        self.settings.process_tab = tab;
        self.sort = tab.sort();
        self.reset_scroll = true;
        self.selected = None;
    }

    fn open_list(&mut self, tab: ProcessTab) {
        self.set_process_tab(tab);
        self.search_query.clear();
        self.page = Page::Processes;
    }

    fn hardware(&mut self, device: Device) {
        self.device = device;
        self.page = Page::Hardware;
    }

    fn toggle_mini(&mut self, ctx: &egui::Context) {
        if let Some((size, maximized)) = self.restore_window.take() {
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(vec2(680., 520.)));
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
            if maximized {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
            }
        } else {
            let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            self.restore_window = Some((ctx.viewport_rect().size(), maximized));
            if maximized {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
            }
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(vec2(300., 222.)));
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(344., 252.)));
        }
        ctx.request_repaint();
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let typing = ctx.egui_wants_keyboard_input();
        let pressed = |key| ctx.input(|i| i.key_pressed(key));
        let ctrl = |key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, key));
        if pressed(Key::Escape) {
            if self.restore_window.is_some() {
                self.toggle_mini(ctx);
            } else if self.selected.is_some() {
                self.selected = None;
            } else if !self.search_query.is_empty() && self.page == Page::Processes {
                self.search_query.clear();
            } else {
                self.page = Page::Overview;
            }
            return;
        }
        if !typing && pressed(Key::M) {
            self.toggle_mini(ctx);
            return;
        }
        if !typing && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Space)) {
            self.paused = !self.paused;
        }
        if self.restore_window.is_some() {
            return;
        }
        if ctrl(Key::F) || (!typing && pressed(Key::Slash)) {
            self.page = Page::Processes;
            self.focus_search = true;
        }
        for (i, key) in [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5]
            .into_iter()
            .enumerate()
        {
            if ctrl(key) {
                self.page = PAGES[i].0;
            } else if !typing && i < GROUPS.len() && pressed(key) {
                self.settings.history_mode = GROUPS[i].0;
                if self.page != Page::Overview {
                    self.page = Page::History;
                }
            }
        }
    }

    fn alert(&self) -> Option<String> {
        let s = self.latest.as_ref()?;
        let temp = s
            .temperatures
            .iter()
            .map(|t| t.current)
            .chain(s.gpu.as_ref().and_then(|g| g.temperature))
            .reduce(f32::max);
        if let Some(t) = temp.filter(|&t| t >= 90.) {
            Some(format!("Temperatur {t:.0} °C"))
        } else if s.cpu_total >= 95. {
            Some(format!("CPU {:.0} %", s.cpu_total))
        } else if s.ram_percent >= 92. {
            Some(format!("RAM {:.0} %", s.ram_percent))
        } else {
            None
        }
    }

    fn header(&mut self, ui: &Ui, r: Rect, p: &Palette) {
        let compact = r.width() < 860.;
        let y = if r.height() < 100. { 23. } else { 30. };
        let mark = r.at(0., y - 15., 30., 30.);
        ui.painter().rect_filled(mark, 9., p.accent);
        icon(ui, Icon::Pulse, mark.center(), 23., p.bg);
        text(ui, r.point(41., y), "System Dashboard", bold(18.), p.text);

        let mini = r.at(r.width() - 35., y - 16., 35., 32.);
        if icon_button(ui, mini, "Mini-Modus  ·  M", Icon::Mini, p) {
            self.toggle_mini(ui.ctx());
        }
        let pause = r.at(r.width() - 143., y - 16., 100., 32.);
        let resp = hit(ui, pause, "pause")
            .on_hover_text("Messungen pausieren oder fortsetzen  ·  Leertaste");
        ui.painter()
            .rect_filled(pause, 7., if resp.hovered() { p.hover } else { p.control });
        icon(
            ui,
            if self.paused { Icon::Play } else { Icon::Pause },
            pause.point(20., 16.),
            17.,
            p.text,
        );
        text(
            ui,
            pause.point(36., 16.),
            if self.paused { "Weiter" } else { "Pause" },
            bold(13.),
            p.text,
        );
        if resp.clicked() {
            self.paused = !self.paused;
        }

        let (_, profile, secs) = PROFILES
            .iter()
            .find(|item| item.0 == self.settings.interval_secs)
            .unwrap();
        let w = if compact { 65. } else { 158. };
        let profile_rect = r.at(r.width() - 151. - w, y - 16., w, 32.);
        let label = if compact {
            secs.to_string()
        } else {
            format!("{profile}  ·  {secs}")
        };
        if button(ui, profile_rect, &label, p, p.text)
            .on_hover_text("Messintervall ändern")
            .clicked()
        {
            self.page = Page::Settings;
        }
        let (live, col) = if self.paused {
            ("Pausiert", p.metrics[3])
        } else if self.latest.is_none() {
            ("Startet", p.muted)
        } else {
            ("Live", p.metrics[1])
        };
        let live_rect = right(
            ui,
            pos2(profile_rect.left() - 18., r.top() + y),
            live,
            bold(13.),
            col,
        );
        ui.painter()
            .circle_filled(live_rect.left_center() - vec2(11., 0.), 4., col);
        if let Some(alert) = self.alert() {
            let warn = Rect::from_min_max(
                r.point(233., y - 15.),
                live_rect.left_center() + vec2(-27., 15.),
            );
            if warn.width() > 65. {
                fit(ui, warn, &alert, bold(12.), p.danger);
                if hit(ui, warn, "alert").on_hover_text(alert).clicked() {
                    self.hardware(Device::Sensors);
                }
            }
        }

        let nav = r.at(0., y * 2., r.width(), r.height() - y * 2.);
        let width = (nav.width() / 5.).min(146.);
        for (i, (page, label, glyph)) in PAGES.iter().enumerate() {
            let slot = nav.at(width * i as f32, 0., width, nav.height());
            let response =
                hit(ui, slot, ("page", i)).on_hover_text(format!("{label}  ·  Strg+{}", i + 1));
            if response.clicked() {
                self.page = *page;
            }
            let active = self.page == *page;
            let col = if active {
                p.accent
            } else if response.hovered() {
                p.text
            } else {
                p.muted
            };
            let icon_space = if width < 129. { 0. } else { 26. };
            let start = slot.left_center() + vec2(5., 0.);
            if icon_space > 0. {
                icon(ui, *glyph, start + vec2(9., 0.), 18., col);
            }
            let label_rect = text(
                ui,
                start + vec2(icon_space, 0.),
                label,
                if active { bold(14.) } else { font(14.) },
                col,
            );
            if active {
                ui.painter().rect_filled(
                    slot.at(
                        0.,
                        slot.height() - 3.,
                        label_rect.right() - slot.left() + 6.,
                        3.,
                    ),
                    2.,
                    col,
                );
            }
        }
        if nav.width() > 960. {
            let host = right(
                ui,
                nav.right_center(),
                ellipsize(&self.host, 20),
                font(12.),
                p.muted,
            );
            icon(
                ui,
                Icon::Host,
                host.left_center() - vec2(16., 0.),
                16.,
                p.muted,
            );
        }
    }

    fn settings_page(&mut self, ui: &Ui, r: Rect, p: &Palette) {
        let compact = r.height() < 480.;
        let pad = if compact { 14. } else { 20. };
        let span = if compact { 108. } else { 134. };
        let help_h = if r.height() > 510. { 44. } else { 0. };
        let appearance = r.at(0., 0., r.width(), r.height() - span - 14. - help_h);
        card(ui, appearance, p);
        let area = appearance.shrink(pad);
        text(
            ui,
            area.point(0., 12.),
            "Erscheinungsbild",
            bold(16.),
            p.text,
        );
        right(
            ui,
            area.point(area.width(), 12.),
            "Vorschau mit der Maus  ·  Klick zum Übernehmen",
            font(12.),
            p.muted,
        );
        let tiles = area.at(0., 38., area.width(), area.height() - 38.);
        for (i, theme) in ThemeKind::ALL.into_iter().enumerate() {
            let colors = theme.palette();
            let tile = tiles.cell(i, 4, 2, if compact { 8. } else { 14. });
            let resp = hit(ui, tile, ("theme", i));
            if resp.hovered() {
                self.preview = Some(theme);
            }
            if resp.clicked() {
                self.settings.theme = theme;
            }
            let active = self.settings.theme == theme;
            let edge = if active {
                Stroke::new(2.0_f32, p.accent)
            } else {
                Stroke::new(1.0_f32, if resp.hovered() { p.muted } else { p.border })
            };
            ui.painter()
                .rect(tile, 9., colors.bg, edge, egui::StrokeKind::Inside);
            let d = tile.shrink(12.);
            text(ui, d.point(0., 9.), theme.name(), bold(13.), colors.text);
            if active {
                icon(
                    ui,
                    Icon::Check,
                    d.point(d.width() - 7., 9.),
                    17.,
                    colors.accent,
                );
            }
            if d.height() > 62. {
                let demo = d.at(0., 28., d.width(), d.height() - 28.);
                for n in 0..3 {
                    let mini = demo.cell(n, 3, 1, 6.);
                    ui.painter().rect_filled(mini, 5., colors.card);
                    let x = mini.shrink(6.);
                    bar(
                        ui,
                        x.at(0., x.height() * 0.72, x.width(), 4.),
                        [0.62, 0.84, 0.45][n],
                        colors.metrics[n],
                        &colors,
                    );
                    ui.painter().rect_filled(
                        x.at(0., x.height() * 0.18, x.width() * 0.65, 4.),
                        2.,
                        colors.muted,
                    );
                }
            } else {
                for (n, col) in colors.metrics.iter().enumerate() {
                    let swatch = d.at(0., d.height() - 6., d.width(), 6.).cell(n, 4, 1, 5.);
                    ui.painter().rect_filled(swatch, 3., *col);
                }
            }
        }
        let profiles = r.at(0., appearance.height() + 14., r.width(), span);
        card(ui, profiles, p);
        let area = profiles.shrink(pad);
        text(ui, area.point(0., 11.), "Messintervall", bold(16.), p.text);
        right(
            ui,
            area.point(area.width(), 11.),
            "Längere Intervalle reduzieren die CPU-Last",
            font(12.),
            p.muted,
        );
        let buttons = area.at(0., 35., area.width(), area.height() - 35.);
        for (i, (secs, title, interval)) in PROFILES.into_iter().enumerate() {
            let b = buttons.cell(i, 4, 1, 10.);
            let resp = hit(ui, b, ("profile", i));
            if resp.clicked() {
                self.settings.interval_secs = secs;
            }
            let active = self.settings.interval_secs == secs;
            let col = if active { p.accent } else { p.text };
            ui.painter().rect(
                b,
                8.,
                if active || resp.hovered() {
                    p.hover
                } else {
                    p.control
                },
                if active {
                    Stroke::new(1.5_f32, p.accent)
                } else {
                    Stroke::NONE
                },
                egui::StrokeKind::Inside,
            );
            if b.width() < 170. {
                center(ui, b.center() - vec2(0., 9.), title, bold(12.), col);
                center(ui, b.center() + vec2(0., 9.), interval, font(12.), p.muted);
            } else {
                text(ui, b.left_center() + vec2(13., 0.), title, bold(13.), col);
                right(
                    ui,
                    b.right_center() - vec2(13., 0.),
                    interval,
                    font(13.),
                    p.muted,
                );
            }
        }
        if help_h > 0. {
            fit(ui,r.at(0.,r.height()-34.,r.width(),34.),"Leertaste   Pause     ·     M   Mini-Modus     ·     Strg+F   Prozess suchen     ·     1–3   Diagramme     ·     Strg+1–5   Seiten",font(12.),p.muted);
        }
    }

    fn history_page(&mut self, ui: &Ui, r: Rect, p: &Palette) {
        let top = r.at(0., 0., r.width(), 50.);
        card(ui, top, p);
        tabs(
            ui,
            top.at(9., 7., 355., 36.),
            "history-mode",
            &GROUPS,
            &mut self.settings.history_mode,
            p,
        );
        tabs(
            ui,
            top.at(top.width() - 231., 7., 222., 36.),
            "history-time",
            &[(1, "1 min"), (5, "5 min"), (15, "15 min")],
            &mut self.settings.history_minutes,
            p,
        );
        let charts = r.at(0., 62., r.width(), r.height() - 62.);
        let start = self.settings.history_mode as usize * 2;
        for i in 0..2 {
            let chart = charts.cell(i, 1, 2, 12.);
            card(ui, chart, p);
            let minutes = self.settings.history_minutes;
            let line = Curve::load(&self.collector, start + i, minutes, p);
            plot(
                ui,
                chart.shrink(if chart.height() < 200. { 12. } else { 20. }),
                &[line],
                minutes,
                p,
            );
        }
    }
}

impl DashboardApp {
    pub fn ui(&mut self, root: &mut egui::Ui) {
        let ctx = &root.ctx().clone();
        let original = self.settings;
        let before = (
            self.page,
            self.paused,
            self.device,
            self.selected.as_ref().map(|s| (s.pid, s.confirm_kill)),
        );
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        if !self.paused {
            if let Some(snap) = self.collector.take_latest() {
                self.latest = Some(snap);
            }
        }
        self.shortcuts(ctx);
        let theme = self.preview.take().unwrap_or(self.settings.theme);
        let p = theme.palette();
        if self.installed_theme != theme {
            p.install(ctx);
            self.installed_theme = theme;
        }
        if !minimized {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(p.bg))
                .show_inside(root, |ui| {
                    let screen = ui.max_rect();
                    if self.restore_window.is_some() {
                        self.mini(ui, screen.shrink(14.), &p);
                        return;
                    }
                    if screen.width() < 600. || screen.height() < 440. {
                        // Übergangsframe beim Verlassen des Mini-Modus.
                        return;
                    }
                    let compact = screen.height() < 640. || screen.width() < 840.;
                    let pad = if compact { 12. } else { 22. };
                    let h = if compact { 86. } else { 106. };
                    rule(ui, screen, h, &p);
                    self.header(ui, screen.at(pad, 0., screen.width() - pad * 2., h), &p);
                    let area = screen.at(
                        pad,
                        h + pad,
                        screen.width() - 2. * pad,
                        screen.height() - h - 2. * pad,
                    );
                    match self.page {
                        Page::Overview => self.overview(ui, area, &p),
                        Page::Processes => self.processes(ui, area, &p),
                        Page::Hardware => self.hardware_page(ui, area, &p),
                        Page::History => self.history_page(ui, area, &p),
                        Page::Settings => self.settings_page(ui, area, &p),
                    }
                    if let Some((message, end)) = &self.toast {
                        let ttl = end.saturating_duration_since(Instant::now());
                        if !ttl.is_zero() {
                            let box_rect = Rect::from_center_size(
                                area.center_bottom() - vec2(0., 32.),
                                vec2(430., 42.),
                            );
                            ui.painter().rect(
                                box_rect,
                                10.,
                                p.control,
                                Stroke::new(1.0_f32, p.accent),
                                egui::StrokeKind::Inside,
                            );
                            fit(ui, box_rect.shrink(10.), message, bold(13.), p.text);
                            ctx.request_repaint_after(ttl);
                        } else {
                            self.toast = None;
                        }
                    }
                });
        }
        if self.preview.unwrap_or(self.settings.theme) != theme
            || original != self.settings
            || before
                != (
                    self.page,
                    self.paused,
                    self.device,
                    self.selected.as_ref().map(|s| (s.pid, s.confirm_kill)),
                )
        {
            ctx.request_repaint();
        }
        if self.settings != original {
            if let Err(e) = self.preferences.store(&self.settings) {
                self.toast = Some((
                    format!("Einstellungen nicht gespeichert: {e}"),
                    Instant::now() + Duration::from_secs(3),
                ));
            }
        }
        self.configure_collection(minimized);
    }

    pub fn configure_collection(&self, minimized: bool) {
        let interest = if self.restore_window.is_none()
            && !minimized
            && matches!(self.page, Page::Overview | Page::Processes)
        {
            self.settings.process_tab.demand()
        } else {
            ProcessData::None
        };
        self.collector.configure(
            self.settings.interval_secs,
            interest,
            self.paused,
            minimized,
        );
    }
}

fn icon_button(ui: &Ui, r: Rect, label: &str, glyph: Icon, p: &Palette) -> bool {
    let resp = hit(ui, r, label).on_hover_text(label);
    ui.painter()
        .rect_filled(r, 7., if resp.hovered() { p.hover } else { p.control });
    icon(ui, glyph, r.center(), 18., p.text);
    resp.clicked()
}

fn process_vram_display(used: u64, total: u64) -> (String, String, Option<f32>) {
    let percent = (total > 0).then(|| (used as f64 / total as f64 * 100.0) as f32);
    let label = percent.map_or_else(|| "–".to_owned(), |value| format!("{value:.1} %"));
    (format_bytes(used), label, percent)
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

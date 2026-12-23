use super::*;
use crate::model::{ProcessInfo, VramProcessInfo};
use egui::{ScrollArea, Sense, UiBuilder};

#[cfg(target_os = "windows")]
const TERMINATE_LABELS: [&str; 2] = ["Beenden", "Erzwingen"];
#[cfg(not(target_os = "windows"))]
const TERMINATE_LABELS: [&str; 2] = ["SIGTERM", "SIGKILL"];

enum Rows<'a> {
    System(Vec<&'a ProcessInfo>),
    Vram(Vec<&'a VramProcessInfo>, u64),
}

impl Rows<'_> {
    fn len(&self) -> usize {
        match self {
            Self::System(rows) => rows.len(),
            Self::Vram(rows, _) => rows.len(),
        }
    }
}

impl DashboardApp {
    pub(super) fn select_process(&mut self, pid: u32, name: String) {
        self.selected = Some(SelectedProcess {
            pid,
            name,
            details: read_process_details(pid),
            confirm_kill: false,
        });
    }

    pub(super) fn process_status(&self) -> &'static str {
        if self
            .latest
            .as_ref()
            .is_some_and(|s| s.process_data == self.settings.process_tab.demand())
        {
            if !self.search_query.trim().is_empty() && self.page == Page::Processes {
                "Keine Treffer"
            } else if self.settings.process_tab == ProcessTab::Vram {
                "Keine VRAM-Daten verfügbar"
            } else {
                "Keine Prozesse verfügbar"
            }
        } else if self.paused {
            "Messung pausiert"
        } else {
            "Prozesse werden geladen …"
        }
    }

    pub(super) fn processes(&mut self, ui: &mut Ui, r: Rect, p: &Palette) {
        let toolbar = r.at(0., 0., r.width(), 60.);
        card(ui, toolbar, p);
        let mut tab = self.settings.process_tab;
        if tabs(
            ui,
            toolbar.at(12., 12., 205., 36.),
            "processes",
            &PROCESS_TABS,
            &mut tab,
            p,
        ) {
            self.set_process_tab(tab);
        }
        let search_width = (r.width() * 0.36).clamp(235., 380.);
        let search = toolbar.at(toolbar.width() - search_width - 14., 12., search_width, 36.);
        ui.painter().rect_filled(search, 8., p.control);
        icon(
            ui,
            Icon::Search,
            search.left_center() + vec2(18., 0.),
            17.,
            p.muted,
        );
        let edit_rect = search.at(35., 7., search.width() - 73., 23.);
        let mut search_ui = ui.new_child(UiBuilder::new().max_rect(edit_rect));
        let edit = search_ui.add(
            egui::TextEdit::singleline(&mut self.search_query)
                .id_salt("process-search")
                .font(font(14.))
                .frame(egui::Frame::NONE)
                .hint_text("Name oder PID suchen")
                .desired_width(edit_rect.width()),
        );
        if self.focus_search {
            edit.request_focus();
            self.focus_search = false;
        }
        if edit.changed() {
            self.reset_scroll = true;
        }
        if edit.has_focus() {
            ui.painter().rect_stroke(
                search,
                8.,
                Stroke::new(1.0_f32, p.accent),
                egui::StrokeKind::Inside,
            );
        }
        if !self.search_query.is_empty()
            && icon_button(
                ui,
                search.at(search.width() - 32., 4., 28., 28.),
                "Suche löschen",
                Icon::Close,
                p,
            )
        {
            self.search_query.clear();
            self.reset_scroll = true;
        }

        let mut body = r.at(0., 72., r.width(), r.height() - 72.);
        if self.selected.is_some() {
            let width = (r.width() * 0.34).clamp(262., 380.);
            self.detail(ui, body.at(r.width() - width, 0., width, body.height()), p);
            body.max.x -= width + 12.;
        }
        card(ui, body, p);
        let header = body.at(12., 4., body.width() - 32., 40.);
        let vram = tab == ProcessTab::Vram;
        let columns = columns(header, vram);
        let mut labels = vec![("PID", ProcessSortKey::Pid), ("Name", ProcessSortKey::Name)];
        if vram {
            labels.push(("VRAM", ProcessSortKey::Primary));
        } else {
            labels.extend([
                ("CPU", ProcessSortKey::Primary),
                ("RAM", ProcessSortKey::Secondary),
            ]);
        }
        for (i, (label, key)) in labels.into_iter().enumerate() {
            let rect = columns[i];
            let response = hit(ui, rect, ("column", i)).on_hover_text(
                if vram && key == ProcessSortKey::Primary {
                    "Zugeordneter VRAM je Prozess · Sortierung ändern"
                } else {
                    "Sortierung ändern"
                },
            );
            if response.clicked() {
                self.sort = (
                    key,
                    if self.sort.0 == key {
                        !self.sort.1
                    } else {
                        i >= 2
                    },
                );
                self.reset_scroll = true;
            }
            let active = self.sort.0 == key;
            let col = if active || response.hovered() {
                p.accent
            } else {
                p.muted
            };
            let direction = if !active {
                ""
            } else if self.sort.1 {
                " ↓"
            } else {
                " ↑"
            };
            if i < 2 {
                text(
                    ui,
                    rect.left_center(),
                    format!("{label}{direction}"),
                    bold(12.),
                    col,
                );
            } else {
                right(
                    ui,
                    rect.right_center(),
                    format!("{label}{direction}"),
                    bold(12.),
                    col,
                );
            }
        }
        if vram && columns[3].width() > 0. {
            right(ui, columns[3].right_center(), "Anteil", bold(12.), p.muted);
        }
        rule(ui, body, 45., p);
        let Some(s) = self
            .latest
            .as_ref()
            .filter(|s| s.process_data == tab.demand())
        else {
            center(ui, body.center(), self.process_status(), font(14.), p.muted);
            return;
        };
        let rows = if vram {
            Rows::Vram(
                filter_and_sort_vram_processes(
                    &s.vram_processes,
                    &self.search_query,
                    self.sort.0,
                    self.sort.1,
                ),
                s.vram_process_capacity.unwrap_or(0),
            )
        } else {
            Rows::System(filter_and_sort_processes(
                &s.processes,
                &self.search_query,
                self.sort.0,
                self.sort.1,
            ))
        };
        text(
            ui,
            toolbar.point(234., 30.),
            format!(
                "{} {}",
                rows.len(),
                if self.search_query.is_empty() {
                    "Prozesse"
                } else {
                    "Treffer"
                }
            ),
            font(13.),
            p.muted,
        );
        if rows.len() == 0 {
            center(ui, body.center(), self.process_status(), font(14.), p.muted);
            return;
        }
        let viewport = body.at(0., 46., body.width(), body.height() - 53.);
        let mut list = ui.new_child(UiBuilder::new().max_rect(viewport));
        list.set_clip_rect(viewport);
        list.spacing_mut().item_spacing.y = 0.;
        let mut scroll = ScrollArea::vertical()
            .id_salt("process-list")
            .auto_shrink([false, false]);
        if std::mem::take(&mut self.reset_scroll) {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        let mut selection = None;
        let selected = self.selected.as_ref().map(|sel| sel.pid);
        scroll.show_rows(&mut list, 38., rows.len(), |ui, range| {
            for i in range {
                let (row, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 38.), Sense::hover());
                let (pid, name, left, share, other) = match &rows {
                    Rows::System(rows) => {
                        let pr = rows[i];
                        (
                            pr.pid,
                            &pr.name,
                            format!("{:.1} %", pr.cpu_percent),
                            Some(pr.cpu_percent),
                            format_bytes(pr.memory_bytes),
                        )
                    }
                    Rows::Vram(rows, total) => {
                        let pr = rows[i];
                        let (bytes, percent, ratio) = process_vram_display(pr.vram_used, *total);
                        (pr.pid, &pr.name, bytes, ratio, percent)
                    }
                };
                let response = hit(ui, row, ("pid", pid));
                if response.hovered() || selected == Some(pid) {
                    ui.painter().rect_filled(
                        row.shrink2(vec2(5., 1.)),
                        6.,
                        if selected == Some(pid) {
                            p.hover
                        } else {
                            p.control
                        },
                    );
                }
                let cells = columns.map(|c| c.translate(vec2(0., row.center().y - c.center().y)));
                text(ui, cells[0].left_center(), pid, font(12.), p.muted);
                fit(ui, cells[1].shrink2(vec2(0., 2.)), name, font(13.), p.text);
                let col = if vram { p.metrics[3] } else { p.metrics[0] };
                let primary = right(ui, cells[2].right_center(), left, bold(13.), col);
                if let Some(value) = share {
                    let w = primary.left() - cells[2].left() - 17.;
                    if w > 40. {
                        bar(ui, cells[2].at(0., 18., w, 4.), value / 100., col, p);
                    }
                }
                if cells[3].width() > 0. {
                    right(ui, cells[3].right_center(), other, font(13.), p.text);
                }
                if response.clicked() {
                    selection = Some((pid, name.clone()));
                }
            }
        });
        if let Some((pid, name)) = selection {
            self.select_process(pid, name);
        }
    }

    fn detail(&mut self, ui: &mut Ui, r: Rect, p: &Palette) {
        let Some(sel) = self.selected.as_mut() else {
            return;
        };
        let pid = sel.pid;
        card(ui, r, p);
        let d = r.shrink(15.);
        if icon_button(
            ui,
            d.at(d.width() - 28., 0., 28., 28.),
            "Details schließen",
            Icon::Close,
            p,
        ) {
            self.selected = None;
            return;
        }
        fit(
            ui,
            d.at(0., 0., d.width() - 34., 28.),
            &sel.name,
            bold(16.),
            p.text,
        );
        text(
            ui,
            d.point(0., 43.),
            format!("PID {pid}"),
            font(13.),
            p.muted,
        );
        rule(ui, d, 61., p);
        let ram = self
            .latest
            .as_ref()
            .and_then(|s| s.processes.iter().find(|pr| pr.pid == pid))
            .map(|pr| pr.memory_bytes)
            .or(sel.details.memory_bytes)
            .map_or_else(|| "–".into(), format_bytes);
        for (i, (k, v)) in [
            ("RAM", ram.as_str()),
            ("Threads", &sel.details.threads),
            ("Status", &sel.details.state),
        ]
        .into_iter()
        .enumerate()
        {
            let y = 81. + i as f32 * 25.;
            text(ui, d.point(0., y), k, font(13.), p.muted);
            fit(
                ui,
                d.at(75., y - 12., d.width() - 75., 24.),
                v,
                font(13.),
                p.text,
            );
        }
        text(ui, d.point(0., 166.), "Befehlszeile", bold(12.), p.muted);
        let cmd = d.at(0., 183., d.width(), d.height() - 232.);
        let mut cmd_ui = ui.new_child(UiBuilder::new().max_rect(cmd));
        cmd_ui.set_clip_rect(cmd);
        ScrollArea::vertical()
            .id_salt(("cmd", pid))
            .min_scrolled_height(0.)
            .show(&mut cmd_ui, |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&sel.details.cmdline)
                            .font(font(12.))
                            .color(p.text),
                    )
                    .wrap()
                    .selectable(true),
                );
            });
        let actions = d.at(0., d.height() - 34., d.width(), 34.);
        if !sel.confirm_kill {
            if button(ui, actions.cell(0, 2, 1, 7.), "PID kopieren", p, p.accent).clicked() {
                ui.ctx().copy_text(pid.to_string());
                self.toast = Some((
                    format!("PID {pid} kopiert"),
                    Instant::now() + Duration::from_secs(2),
                ));
            }
            if button(ui, actions.cell(1, 2, 1, 7.), "Beenden", p, p.danger).clicked() {
                sel.confirm_kill = true;
            }
        } else {
            if icon_button(
                ui,
                actions.at(0., 0., 32., 34.),
                "Abbrechen",
                Icon::Close,
                p,
            ) {
                sel.confirm_kill = false;
            }
            let controls = actions.at(40., 0., actions.width() - 40., 34.);
            for (i, (name, color)) in [
                (TERMINATE_LABELS[0], p.metrics[3]),
                (TERMINATE_LABELS[1], p.danger),
            ]
            .into_iter()
            .enumerate()
            {
                if button(ui, controls.cell(i, 2, 1, 6.), name, p, color).clicked() {
                    let result = send_process_signal(pid, i == 1);
                    let message = match result {
                        Ok(()) => {
                            self.selected = None;
                            format!("{name}: PID {pid}")
                        }
                        Err(e) => e,
                    };
                    self.toast = Some((message, Instant::now() + Duration::from_secs(3)));
                    break;
                }
            }
        }
    }
}

fn columns(r: Rect, vram: bool) -> [Rect; 4] {
    let w = r.width();
    let pid = if w > 510. { 86. } else { 63. };
    let other = if vram && w < 460. {
        0.
    } else {
        (w * 0.18).clamp(93., 165.)
    };
    let primary = (w * 0.25).clamp(if vram { 100. } else { 68. }, 240.);
    let split = w - other - primary;
    [
        r.at(0., 0., pid, r.height()),
        r.at(pid, 0., split - pid - 7., r.height()),
        r.at(split, 0., primary, r.height()),
        r.at(w - other, 0., other, r.height()),
    ]
}

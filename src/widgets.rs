use eframe::egui::{
    self, Color32, FontId, Mesh, Pos2, Rect, Response, Rounding, Sense, Shape, Stroke, Ui, Vec2,
};

use crate::model::compute_sparkline_scale;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ThemeKind {
    Obsidian,
    Nord,
    Light,
}

#[derive(Clone, Copy)]
pub struct ThemePalette {
    pub bg: Color32,
    pub card: Color32,
    pub card_alt: Color32,
    pub card_hover: Color32,
    pub border: Color32,
    pub border_light: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub subtle: Color32,
    pub cyan: Color32,
    pub green: Color32,
    pub orange: Color32,
    pub purple: Color32,
    pub red: Color32,
    pub is_dark: bool,
}

impl ThemePalette {
    pub const fn from_kind(kind: ThemeKind) -> Self {
        match kind {
            ThemeKind::Obsidian => Self {
                bg: Color32::from_rgb(8, 12, 20),
                card: Color32::from_rgb(15, 22, 35),
                card_alt: Color32::from_rgb(22, 31, 48),
                card_hover: Color32::from_rgb(30, 41, 59),
                border: Color32::from_rgb(30, 41, 59),
                border_light: Color32::from_rgb(45, 59, 85),
                text: Color32::from_rgb(241, 245, 249),
                muted: Color32::from_rgb(166, 180, 200),
                subtle: Color32::from_rgb(128, 145, 170),
                cyan: Color32::from_rgb(56, 189, 248),
                green: Color32::from_rgb(52, 211, 153),
                orange: Color32::from_rgb(251, 191, 36),
                purple: Color32::from_rgb(167, 139, 250),
                red: Color32::from_rgb(251, 113, 133),
                is_dark: true,
            },
            ThemeKind::Nord => Self {
                bg: Color32::from_rgb(36, 41, 51),
                card: Color32::from_rgb(46, 52, 64),
                card_alt: Color32::from_rgb(59, 66, 82),
                card_hover: Color32::from_rgb(67, 76, 94),
                border: Color32::from_rgb(67, 76, 94),
                border_light: Color32::from_rgb(76, 86, 106),
                text: Color32::from_rgb(236, 239, 244),
                muted: Color32::from_rgb(216, 222, 233),
                subtle: Color32::from_rgb(143, 156, 179),
                cyan: Color32::from_rgb(136, 192, 208),
                green: Color32::from_rgb(163, 190, 140),
                orange: Color32::from_rgb(235, 203, 139),
                purple: Color32::from_rgb(180, 142, 173),
                red: Color32::from_rgb(191, 97, 106),
                is_dark: true,
            },
            ThemeKind::Light => Self {
                bg: Color32::from_rgb(241, 245, 249),
                card: Color32::from_rgb(255, 255, 255),
                card_alt: Color32::from_rgb(241, 245, 249),
                card_hover: Color32::from_rgb(226, 232, 240),
                border: Color32::from_rgb(203, 213, 225),
                border_light: Color32::from_rgb(148, 163, 184),
                text: Color32::from_rgb(15, 23, 42),
                muted: Color32::from_rgb(71, 85, 105),
                subtle: Color32::from_rgb(100, 116, 139),
                cyan: Color32::from_rgb(2, 132, 199),
                green: Color32::from_rgb(5, 150, 105),
                orange: Color32::from_rgb(217, 119, 6),
                purple: Color32::from_rgb(124, 58, 237),
                red: Color32::from_rgb(225, 29, 72),
                is_dark: false,
            },
        }
    }
}

pub fn blend(fg: Color32, bg: Color32, factor: f32) -> Color32 {
    let f = factor.clamp(0.0, 1.0);
    let r = (fg.r() as f32 * f + bg.r() as f32 * (1.0 - f)).round() as u8;
    let g = (fg.g() as f32 * f + bg.g() as f32 * (1.0 - f)).round() as u8;
    let b = (fg.b() as f32 * f + bg.b() as f32 * (1.0 - f)).round() as u8;
    Color32::from_rgb(r, g, b)
}

pub fn threshold_color(percent: f32, base: Color32, p: &ThemePalette) -> Color32 {
    if percent >= 90.0 {
        p.red
    } else if percent >= 75.0 {
        p.orange
    } else {
        base
    }
}

pub fn card_frame<R>(
    ui: &mut Ui,
    p: &ThemePalette,
    title: &str,
    accent: Color32,
    alert: Option<Color32>,
    header_right: impl FnOnce(&mut Ui),
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> R {
    card_frame_min_height(ui, p, title, accent, alert, None, header_right, add_contents)
}

#[allow(clippy::too_many_arguments)]
pub fn card_frame_min_height<R>(
    ui: &mut Ui,
    p: &ThemePalette,
    title: &str,
    accent: Color32,
    alert: Option<Color32>,
    min_height: Option<f32>,
    header_right: impl FnOnce(&mut Ui),
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> R {
    let border_col = match alert {
        Some(ac) => blend(ac, p.border, 0.55),
        None => p.border,
    };
    let margin_y = 11.0;
    let frame = egui::Frame::none()
        .fill(p.card)
        .stroke(Stroke::new(1.0_f32, border_col))
        .rounding(Rounding::same(12.0))
        .inner_margin(egui::Margin::symmetric(16.0, margin_y));

    frame
        .show(ui, |ui| {
            if let Some(mh) = min_height {
                ui.set_min_height((mh - margin_y * 2.0).max(0.0));
            }
            ui.horizontal(|ui| {
                let (pill_rect, _) = ui.allocate_exact_size(Vec2::new(4.0, 14.0), Sense::hover());
                ui.painter()
                    .rect_filled(pill_rect, Rounding::same(2.0), alert.unwrap_or(accent));
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(title)
                        .size(11.5)
                        .strong()
                        .color(p.muted),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    header_right(ui);
                });
            });
            ui.add_space(5.0);
            add_contents(ui)
        })
        .inner
}

pub fn arc_gauge(
    ui: &mut Ui,
    p: &ThemePalette,
    value: Option<f32>,
    base_color: Color32,
    subtitle: &str,
    size: f32,
    auto_color: bool,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let painter = ui.painter_at(rect);
    let center = rect.center();
    let radius = (size / 2.0) - 9.0;
    let stroke_w = 8.0_f32;

    let start_angle = 150.0_f32.to_radians();
    let sweep = 240.0_f32.to_radians();
    let segments = 48;

    let track_pts: Vec<Pos2> = (0..=segments)
        .map(|i| {
            let t = i as f32 / segments as f32;
            let a = start_angle + sweep * t;
            Pos2::new(center.x + radius * a.cos(), center.y + radius * a.sin())
        })
        .collect();
    painter.add(Shape::line(track_pts, Stroke::new(stroke_w, p.card_alt)));

    if let Some(val) = value {
        let clamped = val.clamp(0.0, 100.0);
        if clamped > 0.0 {
            let active_color = if auto_color {
                threshold_color(clamped, base_color, p)
            } else {
                base_color
            };
            let active_segs = ((segments as f32 * (clamped / 100.0)).ceil() as usize).max(2);
            let active_pts: Vec<Pos2> = (0..=active_segs)
                .map(|i| {
                    let t = (i as f32 / active_segs as f32) * (clamped / 100.0);
                    let a = start_angle + sweep * t;
                    Pos2::new(center.x + radius * a.cos(), center.y + radius * a.sin())
                })
                .collect();
            if let (Some(&first), Some(&last)) = (active_pts.first(), active_pts.last()) {
                painter.circle_filled(first, stroke_w / 2.0, active_color);
                painter.circle_filled(last, stroke_w / 2.0, active_color);
            }
            painter.add(Shape::line(active_pts, Stroke::new(stroke_w, active_color)));
        }
    }

    let val_text = match value {
        Some(v) => format!("{v:.1} %"),
        None => "–".to_string(),
    };
    painter.text(
        Pos2::new(center.x, center.y - 4.0),
        egui::Align2::CENTER_CENTER,
        val_text,
        FontId::proportional(16.0),
        p.text,
    );
    if !subtitle.is_empty() {
        painter.text(
            Pos2::new(center.x, center.y + 16.0),
            egui::Align2::CENTER_CENTER,
            subtitle,
            FontId::proportional(9.5),
            p.muted,
        );
    }
}

pub fn pill_bar(
    ui: &mut Ui,
    p: &ThemePalette,
    percent: f32,
    base_color: Color32,
    height: f32,
    auto_color: bool,
) {
    let width = ui.available_width().max(24.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let painter = ui.painter();
    let r = Rounding::same(height / 2.0);
    painter.rect_filled(rect, r, p.border);

    let clamped = percent.clamp(0.0, 100.0);
    if clamped > 0.0 {
        let fill_w = (width * (clamped / 100.0)).max(height).min(width);
        let fill_rect = Rect::from_min_size(rect.min, Vec2::new(fill_w, height));
        let color = if auto_color {
            threshold_color(clamped, base_color, p)
        } else {
            base_color
        };
        painter.rect_filled(fill_rect, r, color);
    }
}

pub fn segmented_control<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &ThemePalette,
    options: &[(T, &str)],
    selected: &mut T,
    accent: Color32,
) -> bool {
    let mut changed = false;
    let render_buttons = |ui: &mut Ui, reverse: bool, selected: &mut T, changed: &mut bool| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let mut draw_one = |key: T, label: &str| {
            let active = *selected == key;
            let fill = if active { p.card_hover } else { Color32::TRANSPARENT };
            let text_color = if active { accent } else { p.muted };
            let btn = egui::Button::new(
                egui::RichText::new(label)
                    .size(11.0)
                    .strong()
                    .color(text_color),
            )
            .fill(fill)
            .stroke(Stroke::NONE)
            .rounding(Rounding::same(6.0))
            .min_size(Vec2::new(0.0, 22.0));
            if ui.add(btn).clicked() && !active {
                *selected = key;
                *changed = true;
            }
        };
        if reverse {
            for &(key, label) in options.iter().rev() {
                draw_one(key, label);
            }
        } else {
            for &(key, label) in options {
                draw_one(key, label);
            }
        }
    };

    egui::Frame::none()
        .fill(p.card_alt)
        .stroke(Stroke::new(1.0_f32, p.border))
        .rounding(Rounding::same(8.0))
        .inner_margin(egui::Margin::same(2.0))
        .show(ui, |ui| {
            if ui.layout().is_horizontal() {
                let rtl = ui.layout().main_dir() == egui::Direction::RightToLeft;
                render_buttons(ui, rtl, selected, &mut changed);
            } else {
                ui.horizontal(|ui| {
                    render_buttons(ui, false, selected, &mut changed);
                });
            }
        });
    changed
}

pub fn search_icon(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
    let painter = ui.painter();
    let center = Pos2::new(rect.left() + 5.2, rect.top() + 5.2);
    let r = 3.8;
    painter.circle_stroke(center, r, Stroke::new(1.4_f32, color));
    let start = Pos2::new(center.x + r * 0.72, center.y + r * 0.72);
    let end = Pos2::new(rect.right() - 1.2, rect.bottom() - 1.2);
    painter.line_segment([start, end], Stroke::new(1.5_f32, color));
}

pub fn sparkline_chart(
    ui: &mut Ui,
    p: &ThemePalette,
    values: &[f32],
    color: Color32,
    label: &str,
    auto_scale: bool,
    min_scale: f32,
    height: f32,
    formatter: fn(f32) -> String,
) -> Response {
    let width = ui.available_width().max(120.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, Rounding::same(8.0), blend(p.card_alt, p.card, 0.45));
    painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0_f32, p.border));

    let pad_x = 10.0;
    let top_pad = 26.0;
    let bottom_pad = 7.0;
    let plot_h = (rect.height() - top_pad - bottom_pad).max(20.0);
    let plot_w = (rect.width() - 2.0 * pad_x).max(20.0);

    let scale = compute_sparkline_scale(values, auto_scale, min_scale);

    let latest_text = values
        .last()
        .map(|&v| formatter(v))
        .unwrap_or_else(|| "–".to_string());
    painter.circle_filled(Pos2::new(rect.left() + pad_x + 3.0, rect.top() + 13.0), 3.5, color);
    painter.text(
        Pos2::new(rect.left() + pad_x + 12.0, rect.top() + 13.0),
        egui::Align2::LEFT_CENTER,
        format!("{label}   {latest_text}"),
        FontId::proportional(11.5),
        color,
    );

    let right_label = if !values.is_empty() {
        let avg = values.iter().sum::<f32>() / values.len() as f32;
        let peak = values.iter().copied().fold(0.0_f32, f32::max);
        if auto_scale {
            format!("Ø {}  ·  Peak {}  ·  Skala {}", formatter(avg), formatter(peak), formatter(scale))
        } else {
            format!("Ø {}  ·  Peak {}  ·  100 %", formatter(avg), formatter(peak))
        }
    } else if auto_scale {
        format!("Skala {}", formatter(scale))
    } else {
        "100 %".to_string()
    };
    painter.text(
        Pos2::new(rect.right() - pad_x, rect.top() + 13.0),
        egui::Align2::RIGHT_CENTER,
        right_label,
        FontId::proportional(10.0),
        p.muted,
    );

    for frac in [0.25_f32, 0.5, 0.75] {
        let y = rect.top() + top_pad + plot_h * frac;
        painter.add(Shape::dashed_line(
            &[
                Pos2::new(rect.left() + pad_x, y),
                Pos2::new(rect.right() - pad_x, y),
            ],
            Stroke::new(1.0_f32, p.border),
            3.0,
            5.0,
        ));
    }

    if values.len() < 2 {
        return response;
    }

    let count = values.len();
    let base_y = rect.bottom() - bottom_pad;
    let points: Vec<Pos2> = values
        .iter()
        .enumerate()
        .map(|(i, &val)| {
            let x = rect.left() + pad_x + plot_w * (i as f32 / (count - 1) as f32);
            let clamped = val.clamp(0.0, scale);
            let y = base_y - plot_h * (clamped / scale);
            Pos2::new(x, y)
        })
        .collect();

    let top_fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 64);
    let bot_fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 4);
    let mut mesh = Mesh::default();
    for (i, &pt) in points.iter().enumerate() {
        let idx = (i * 2) as u32;
        mesh.colored_vertex(pt, top_fill);
        mesh.colored_vertex(Pos2::new(pt.x, base_y), bot_fill);
        if i + 1 < points.len() {
            mesh.add_triangle(idx, idx + 1, idx + 2);
            mesh.add_triangle(idx + 1, idx + 3, idx + 2);
        }
    }
    painter.add(Shape::mesh(mesh));
    painter.add(Shape::line(points.clone(), Stroke::new(2.0_f32, color)));

    if let Some(hover_pos) = response.hover_pos() {
        if rect.contains(hover_pos) {
            let rel = ((hover_pos.x - (rect.left() + pad_x)) / plot_w).clamp(0.0, 1.0);
            let idx = (rel * (count - 1) as f32).round() as usize;
            if let Some(&pt) = points.get(idx) {
                let val = values[idx];
                painter.add(Shape::dashed_line(
                    &[
                        Pos2::new(pt.x, rect.top() + top_pad),
                        Pos2::new(pt.x, base_y),
                    ],
                    Stroke::new(1.0_f32, p.border_light),
                    2.0,
                    3.0,
                ));
                painter.circle_filled(pt, 4.5, color);
                painter.circle_stroke(pt, 4.5, Stroke::new(1.5_f32, p.text));

                let tip_text = formatter(val);
                let tip_w = (tip_text.len() as f32 * 6.8 + 14.0).max(54.0);
                let tip_h = 20.0;
                let tip_x = (pt.x - tip_w / 2.0)
                    .clamp(rect.left() + pad_x, rect.right() - pad_x - tip_w);
                let tip_y = (pt.y - tip_h - 8.0).max(rect.top() + top_pad + 2.0);
                let tip_rect = Rect::from_min_size(Pos2::new(tip_x, tip_y), Vec2::new(tip_w, tip_h));
                painter.rect_filled(tip_rect, Rounding::same(5.0), p.card_hover);
                painter.rect_stroke(tip_rect, Rounding::same(5.0), Stroke::new(1.0_f32, color));
                painter.text(
                    tip_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    tip_text,
                    FontId::monospace(10.5),
                    p.text,
                );
            }
        }
    }

    response
}

pub fn status_pill(ui: &mut Ui, p: &ThemePalette, text: &str, color: Color32) {
    let fill = blend(color, p.bg, 0.14);
    let border = blend(color, p.bg, 0.35);
    egui::Frame::none()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .rounding(Rounding::same(6.0))
        .inner_margin(egui::Margin::symmetric(10.0, 4.0))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(11.0).strong().color(color));
        });
}

use crate::theme::{bold, font, mix, Palette};
use egui::{vec2, Align2, Color32, FontId, Pos2, Rect, Response, Sense, Shape, Stroke, Ui};

pub trait Region {
    fn at(self, x: f32, y: f32, w: f32, h: f32) -> Rect;
    fn point(self, x: f32, y: f32) -> Pos2;
    fn cell(self, index: usize, cols: usize, rows: usize, gap: f32) -> Rect;
}

impl Region for Rect {
    fn at(self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(self.point(x, y), vec2(w.max(0.), h.max(0.)))
    }
    fn point(self, x: f32, y: f32) -> Pos2 {
        self.min + vec2(x, y)
    }
    fn cell(self, index: usize, cols: usize, rows: usize, gap: f32) -> Rect {
        let x = (self.width() + gap) / cols as f32;
        let y = (self.height() + gap) / rows as f32;
        self.at(
            (index % cols) as f32 * x,
            (index / cols) as f32 * y,
            x - gap,
            y - gap,
        )
    }
}

pub fn text(ui: &Ui, at: Pos2, s: impl ToString, f: FontId, color: Color32) -> Rect {
    ui.painter().text(at, Align2::LEFT_CENTER, s, f, color)
}
pub fn right(ui: &Ui, at: Pos2, s: impl ToString, f: FontId, color: Color32) -> Rect {
    ui.painter().text(at, Align2::RIGHT_CENTER, s, f, color)
}
pub fn center(ui: &Ui, at: Pos2, s: impl ToString, f: FontId, color: Color32) {
    ui.painter().text(at, Align2::CENTER_CENTER, s, f, color);
}
pub fn fit(ui: &Ui, r: Rect, s: &str, f: FontId, color: Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(s.into(), f, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(r.width().max(1.));
    let galley = ui.painter().layout_job(job);
    ui.painter_at(r).galley(
        r.left_center() - vec2(0., galley.size().y / 2.),
        galley,
        color,
    );
}
pub fn card(ui: &Ui, r: Rect, p: &Palette) {
    ui.painter().rect(
        r,
        12.,
        p.card,
        Stroke::new(1.0_f32, p.border),
        egui::StrokeKind::Inside,
    );
}
pub fn rule(ui: &Ui, r: Rect, y: f32, p: &Palette) {
    ui.painter()
        .hline(r.x_range(), r.top() + y, Stroke::new(1.0_f32, p.border));
}
pub fn bar(ui: &Ui, r: Rect, fraction: f32, color: Color32, p: &Palette) {
    ui.painter().rect_filled(r, r.height() / 2., p.border);
    let w = r.width() * fraction.clamp(0., 1.);
    if w > 0. {
        ui.painter()
            .rect_filled(r.at(0., 0., w, r.height()), r.height() / 2., color);
    }
}
pub fn hit(ui: &Ui, r: Rect, id: impl std::hash::Hash) -> Response {
    let response = ui
        .interact(r, ui.make_persistent_id(id), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.has_focus() {
        ui.painter().rect_stroke(
            r.expand(1.),
            7.,
            ui.visuals().selection.stroke,
            egui::StrokeKind::Inside,
        );
    }
    response
}

pub fn button(ui: &Ui, r: Rect, label: &str, p: &Palette, color: Color32) -> Response {
    let response = hit(ui, r, ("btn", label));
    ui.painter().rect_filled(
        r,
        7.,
        if response.hovered() {
            mix(color, p.card, 0.21)
        } else {
            p.control
        },
    );
    center(ui, r.center(), label, bold(13.), color);
    response
}

pub fn tabs<T: Copy + PartialEq>(
    ui: &Ui,
    r: Rect,
    group: &str,
    items: &[(T, &str)],
    value: &mut T,
    p: &Palette,
) -> bool {
    ui.painter().rect_filled(r, 8., p.bg);
    let mut changed = false;
    for (i, (key, label)) in items.iter().enumerate() {
        let rect = r.shrink(3.).cell(i, items.len(), 1, 2.);
        let resp = hit(ui, rect, (group, i));
        if resp.clicked() && *value != *key {
            *value = *key;
            changed = true;
        }
        let active = *value == *key;
        if active || resp.hovered() {
            ui.painter()
                .rect_filled(rect, 6., if active { p.control } else { p.hover });
        }
        center(
            ui,
            rect.center(),
            label,
            if active { bold(12.) } else { font(12.) },
            if active {
                p.accent
            } else if resp.hovered() {
                p.text
            } else {
                p.muted
            },
        );
    }
    changed
}

// Ein gemeinsames 24er-Raster: die Symbole benötigen keine Icon-Schrift oder Texturen.
#[derive(Clone, Copy)]
pub enum Icon {
    Pulse,
    Grid,
    Tasks,
    Cpu,
    Chart,
    Settings,
    Ram,
    Gpu,
    Vram,
    Pause,
    Play,
    Mini,
    Expand,
    Network,
    Disk,
    Clock,
    Arrow,
    Check,
    Close,
    Search,
    Host,
    Thermometer,
}

pub fn icon(ui: &Ui, kind: Icon, c: Pos2, size: f32, color: Color32) {
    let paint = ui.painter();
    let scale = size / 24.;
    let pt = |x: f32, y: f32| c + vec2(x - 12., y - 12.) * scale;
    let stroke = Stroke::new((1.9 * scale).max(1.35), color);
    let path = |pts: &[(f32, f32)]| {
        paint.add(Shape::line(
            pts.iter().map(|&(x, y)| pt(x, y)).collect(),
            stroke,
        ));
    };
    let rect = |x, y, w, h| {
        paint.rect_stroke(
            Rect::from_min_size(pt(x, y), vec2(w, h) * scale),
            2. * scale,
            stroke,
            egui::StrokeKind::Inside,
        );
    };
    let circle = |x, y, r: f32| {
        paint.circle_stroke(pt(x, y), r * scale, stroke);
    };
    use Icon::*;
    match kind {
        Pulse => path(&[
            (1., 12.),
            (6., 12.),
            (9., 5.),
            (14., 19.),
            (17., 12.),
            (23., 12.),
        ]),
        Grid => {
            for x in [3., 14.] {
                for y in [3., 14.] {
                    rect(x, y, 7., 7.);
                }
            }
        }
        Tasks => {
            for y in [5., 12., 19.] {
                path(&[(8., y), (22., y)]);
                paint.circle_filled(pt(3., y), 1.45 * scale, color);
            }
        }
        Cpu => {
            rect(5., 5., 14., 14.);
            rect(9., 9., 6., 6.);
            for i in [8., 12., 16.] {
                for (a, b) in [(2., 5.), (19., 22.)] {
                    path(&[(i, a), (i, b)]);
                    path(&[(a, i), (b, i)]);
                }
            }
        }
        Ram => {
            rect(2., 6., 20., 11.);
            for x in [6., 10., 14., 18.] {
                path(&[(x, 9.), (x, 13.)]);
                path(&[(x, 17.), (x, 20.)]);
            }
        }
        Gpu => {
            rect(2., 6., 20., 12.);
            circle(9., 12., 3.);
            path(&[(16., 10.), (19., 10.)]);
            path(&[(16., 14.), (19., 14.)]);
            path(&[(5., 21.), (16., 21.)]);
        }
        Vram => {
            path(&[(2., 7.), (12., 2.), (22., 7.), (12., 12.), (2., 7.)]);
            for y in [12., 17.] {
                path(&[(2., y), (12., y + 5.), (22., y)]);
            }
        }
        Chart => {
            path(&[(3., 3.), (3., 21.), (22., 21.)]);
            path(&[(6., 15.), (11., 9.), (15., 13.), (22., 5.)]);
        }
        Settings => {
            circle(12., 12., 7.5);
            circle(12., 12., 2.8);
            for i in 0..8 {
                let v = egui::Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4) * scale;
                paint.line_segment([c + v * 7., c + v * 10.4], Stroke::new(3. * scale, color));
            }
        }
        Pause => {
            for x in [8., 16.] {
                paint.line_segment([pt(x, 5.), pt(x, 19.)], Stroke::new(scale * 3.4, color));
            }
        }
        Play => {
            paint.add(Shape::convex_polygon(
                vec![pt(6., 4.), pt(20., 12.), pt(6., 20.)],
                color,
                Stroke::NONE,
            ));
        }
        Mini => {
            rect(2., 4., 20., 16.);
            paint.rect_filled(Rect::from_min_max(pt(11., 11.), pt(19., 17.)), 1., color);
        }
        Expand => {
            path(&[(4., 11.), (4., 4.), (11., 4.)]);
            path(&[(13., 20.), (20., 20.), (20., 13.)]);
            path(&[(4., 4.), (20., 20.)]);
        }
        Network => {
            path(&[(7., 3.), (7., 20.)]);
            path(&[(2., 15.), (7., 20.), (12., 15.)]);
            path(&[(17., 21.), (17., 4.)]);
            path(&[(12., 9.), (17., 4.), (22., 9.)]);
        }
        Disk => {
            rect(2., 11., 20., 9.);
            path(&[(2., 12.), (5., 4.), (19., 4.), (22., 12.)]);
            circle(17., 15.5, 0.7);
        }
        Clock => {
            circle(12., 12., 9.5);
            path(&[(12., 6.), (12., 12.), (16., 14.)]);
        }
        Arrow => {
            path(&[(3., 12.), (21., 12.)]);
            path(&[(14., 5.), (21., 12.), (14., 19.)]);
        }
        Check => path(&[(3., 12.), (9., 18.), (21., 5.)]),
        Close => {
            path(&[(5., 5.), (19., 19.)]);
            path(&[(5., 19.), (19., 5.)]);
        }
        Search => {
            circle(10., 10., 7.);
            path(&[(15., 15.), (22., 22.)]);
        }
        Host => {
            rect(2., 3., 20., 14.);
            path(&[(12., 17.), (12., 21.)]);
            path(&[(7., 21.), (17., 21.)]);
        }
        Thermometer => {
            circle(12., 17., 4.);
            path(&[(9., 14.), (9., 5.), (12., 2.), (15., 5.), (15., 14.)]);
            path(&[(12., 10.), (12., 17.)]);
        }
    }
}

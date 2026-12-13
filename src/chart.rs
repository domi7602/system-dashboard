use crate::collector::CollectorHandle;
use crate::history::HistoryPoint;
use crate::model::{compute_sparkline_scale, format_rate};
use crate::theme::{bold, font, Palette};
use crate::widgets::{center, right, text, Region};
use egui::{pos2, Color32, Rect, Sense, Shape, Stroke, Ui};

pub struct Curve {
    name: &'static str,
    color: Color32,
    data: Vec<HistoryPoint>,
    network: bool,
}

impl Curve {
    pub fn load(source: &CollectorHandle, metric: usize, minutes: u64, p: &Palette) -> Self {
        Self {
            name: ["CPU", "RAM", "GPU", "VRAM", "Download", "Upload"][metric],
            color: p.metrics[[0, 1, 2, 3, 0, 1][metric]],
            data: source.series(metric, minutes),
            network: metric >= 4,
        }
    }

    fn value(&self, v: f32) -> String {
        if self.network {
            format_rate(f64::from(v))
        } else {
            format!("{v:.1} %")
        }
    }

    fn latest(&self) -> String {
        self.data
            .last()
            .and_then(|pt| pt.value)
            .map_or_else(|| "–".into(), |v| self.value(v))
    }
}

// Nur die gezeichnete Linie verdichten. Für Hover, Mittelwert und Spitzen
// bleiben sämtliche Messpunkte erhalten, einschließlich echter Nullen.
fn envelope(points: &[HistoryPoint], width: f32) -> Vec<HistoryPoint> {
    if points.len() <= width as usize * 2 {
        return points.to_vec();
    }
    let mut result = Vec::new();
    let mut i = 0;
    while i < points.len() {
        let start = i;
        let column = (points[i].fraction * width).floor();
        let (mut lo, mut hi) = (i, i);
        while i < points.len() && (points[i].fraction * width).floor() == column {
            if points[i].value < points[lo].value {
                lo = i;
            }
            if points[i].value > points[hi].value {
                hi = i;
            }
            i += 1;
        }
        if start == 0 && lo != 0 && hi != 0 {
            result.push(points[0]);
        }
        result.push(points[lo.min(hi)]);
        if lo != hi {
            result.push(points[lo.max(hi)]);
        }
        if i == points.len() && lo != i - 1 && hi != i - 1 {
            result.push(points[i - 1]);
        }
    }
    result
}

pub fn plot(ui: &Ui, r: Rect, lines: &[Curve], minutes: u64, p: &Palette) {
    let details = lines.len() == 1;
    let network = lines[0].network;
    let values: Vec<_> = lines
        .iter()
        .flat_map(|l| l.data.iter().filter_map(|pt| pt.value))
        .collect();
    let scale = compute_sparkline_scale(&values, network, 65536.);
    let duration = (minutes * 60) as f32;
    let elapsed = lines[0]
        .data
        .first()
        .map_or(0., |pt| (1. - pt.fraction) * duration);
    let shown = if details {
        duration
    } else {
        elapsed.ceil().clamp(10., duration)
    };
    let start = 1. - shown / duration;
    let left = if network { 83. } else { 45. };
    let compact = r.height() < 200.;
    let plot = r.at(
        left,
        if compact { 42. } else { 54. },
        r.width() - left - 8.,
        r.height() - if compact { 72. } else { 90. },
    );
    let painter = ui.painter();
    let mut x = r.left();
    for line in lines {
        let y = r.top() + 13.;
        painter.circle_filled(pos2(x + 5., y), 4., line.color);
        let name = text(ui, pos2(x + 16., y), line.name, font(13.), p.muted);
        let v = text(
            ui,
            pos2(name.right() + 7., y),
            line.latest(),
            bold(13.),
            p.text,
        );
        x = v.right() + if r.width() > 425. { 24. } else { 13. };
        if details && !values.is_empty() {
            let avg = (values.iter().map(|&v| v as f64).sum::<f64>() / values.len() as f64) as f32;
            let peak = values.iter().copied().fold(0., f32::max);
            right(
                ui,
                pos2(r.right(), y),
                format!("Ø {}     Spitze {}", line.value(avg), line.value(peak)),
                font(13.),
                p.muted,
            );
        }
    }
    let y_ticks = if plot.height() < 130. { 2 } else { 4 };
    for k in 0..=y_ticks {
        let fraction = k as f32 / y_ticks as f32;
        let y = plot.bottom() - fraction * plot.height();
        painter.hline(plot.x_range(), y, Stroke::new(1.0_f32, p.border));
        let label = if network {
            format_rate((scale * fraction) as f64)
        } else {
            format!("{:.0} %", scale * fraction)
        };
        right(ui, pos2(plot.left() - 9., y), label, font(11.), p.muted);
    }
    let ticks = if plot.width() > 440. { 4 } else { 2 };
    for k in 0..=ticks {
        let frac = k as f32 / ticks as f32;
        let age = (shown * (1. - frac)).round() as u64;
        let t = match age {
            0 => "Jetzt".into(),
            1..=59 => format!("−{age} s"),
            _ if age.is_multiple_of(60) => format!("−{} min", age / 60),
            _ => format!("−{}:{:02}", age / 60, age % 60),
        };
        let pos = pos2(plot.left() + plot.width() * frac, plot.bottom() + 19.);
        if k == ticks {
            right(ui, pos, t, font(11.), p.muted);
        } else if k == 0 {
            text(ui, pos, t, font(11.), p.muted);
        } else {
            center(ui, pos, t, font(11.), p.muted);
        }
    }
    if values.is_empty() {
        center(ui, plot.center(), "Keine Messdaten", font(13.), p.muted);
        return;
    }
    let coord = |point: &HistoryPoint| {
        pos2(
            plot.left() + (point.fraction - start) / (1. - start) * plot.width(),
            plot.bottom() - point.value.unwrap().clamp(0., scale) / scale * plot.height(),
        )
    };
    for line in lines {
        for run in history_runs(&line.data) {
            let points = envelope(run, plot.width());
            if points.len() > 1 {
                painter.add(Shape::line(
                    points.iter().map(coord).collect(),
                    Stroke::new(2.0_f32, line.color),
                ));
            } else {
                painter.circle_filled(coord(&points[0]), 2., line.color);
            }
        }
        if let Some(last) = line.data.last().filter(|pt| pt.value.is_some()) {
            let at = coord(last);
            painter.circle_filled(at, 5., p.card);
            painter.circle_filled(at, 3.5, line.color);
        }
    }
    let resp = ui.interact(
        plot,
        ui.make_persistent_id(("plot", lines[0].name)),
        Sense::hover(),
    );
    if let Some(mouse) = resp.hover_pos() {
        let frac = start + (mouse.x - plot.left()) / plot.width() * (1. - start);
        let mut tip = Vec::new();
        for line in lines {
            let Some(point) = line.data.iter().min_by(|a, b| {
                (a.fraction - frac)
                    .abs()
                    .total_cmp(&(b.fraction - frac).abs())
            }) else {
                continue;
            };
            if let Some(v) = point.value {
                let pos = coord(point);
                if (pos.x - mouse.x).abs() <= 12. {
                    if tip.is_empty() {
                        painter.vline(pos.x, plot.y_range(), Stroke::new(1.0_f32, p.muted));
                        tip.push(format!("Vor {:.0} s", (1. - point.fraction) * duration));
                    }
                    painter.circle_filled(pos, 4., line.color);
                    tip.push(format!("{}   {}", line.name, line.value(v)));
                }
            }
        }
        if !tip.is_empty() {
            resp.on_hover_text_at_pointer(tip.join("\n"));
        }
    }
}

fn history_runs(series: &[HistoryPoint]) -> Vec<&[HistoryPoint]> {
    let mut runs = Vec::new();
    let mut start = 0;
    for (i, p) in series.iter().enumerate() {
        if p.value.is_none() || p.break_before {
            if start < i {
                runs.push(&series[start..i]);
            }
            start = if p.value.is_none() { i + 1 } else { i };
        }
    }
    if start < series.len() {
        runs.push(&series[start..]);
    }
    runs
}

#[cfg(test)]
mod sparkline_tests {
    use super::*;

    #[test]
    fn sparkline_breaks_at_missing_values_and_pause() {
        let series = [
            HistoryPoint {
                fraction: 0.2,
                value: Some(0.0),
                break_before: false,
            },
            HistoryPoint {
                fraction: 0.3,
                value: None,
                break_before: false,
            },
            HistoryPoint {
                fraction: 0.4,
                value: Some(20.0),
                break_before: false,
            },
            HistoryPoint {
                fraction: 0.7,
                value: Some(30.0),
                break_before: true,
            },
            HistoryPoint {
                fraction: 1.0,
                value: Some(35.0),
                break_before: false,
            },
        ];
        let runs = history_runs(&series);
        assert_eq!(
            runs.iter().map(|r| r.len()).collect::<Vec<_>>(),
            vec![1, 1, 2]
        );
        assert_eq!(runs[0][0].value, Some(0.0));
    }
    #[test]
    fn envelope_preserves_peak_order_and_endpoints() {
        let pts: Vec<_> = [10., 99., 0., 12., 16., 12., 8., 33.]
            .into_iter()
            .enumerate()
            .map(|(i, v)| HistoryPoint {
                fraction: i as f32 / 8.,
                value: Some(v),
                break_before: false,
            })
            .collect();
        let reduced = envelope(&pts, 1.);
        assert_eq!(
            reduced.iter().filter_map(|pt| pt.value).collect::<Vec<_>>(),
            [10., 99., 0., 33.]
        );
    }
}

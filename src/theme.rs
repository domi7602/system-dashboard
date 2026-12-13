use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke};

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ThemeKind {
    Graphite,
    Obsidian,
    Nord,
    Midnight,
    Forest,
    Crimson,
    Light,
    HighContrast,
}

impl ThemeKind {
    pub const ALL: [Self; 8] = [
        Self::Graphite,
        Self::Obsidian,
        Self::Nord,
        Self::Midnight,
        Self::Forest,
        Self::Crimson,
        Self::Light,
        Self::HighContrast,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Graphite => "Graphite",
            Self::Obsidian => "Obsidian",
            Self::Nord => "Nord",
            Self::Midnight => "Midnight",
            Self::Forest => "Forest",
            Self::Crimson => "Crimson",
            Self::Light => "Light",
            Self::HighContrast => "High Contrast",
        }
    }

    pub fn palette(self) -> Palette {
        use ThemeKind::*;
        // Grundfläche, Karte, Bedienelement, Rand, Text, Sekundärtext, Akzent
        let colors = match self {
            Graphite => [
                0x131416, 0x1d1f23, 0x282b30, 0x33363c, 0xf4f5f7, 0xa9afb8, 0xd3d9e3,
            ],
            Obsidian => [
                0x0b111c, 0x121c2c, 0x1b293e, 0x25354b, 0xf2f6ff, 0xa5b6cd, 0x58c9ff,
            ],
            Nord => [
                0x242933, 0x2e3440, 0x3b4252, 0x4c566a, 0xeceff4, 0xbecade, 0x88c0d0,
            ],
            Midnight => [
                0x0e0c17, 0x1a1629, 0x29233e, 0x39324f, 0xf5f2ff, 0xbab1d1, 0xb59aff,
            ],
            Forest => [
                0x0d1815, 0x14251f, 0x1d352c, 0x2d4539, 0xeffbf4, 0xa5c3b4, 0x54dfad,
            ],
            Crimson => [
                0x170f14, 0x251920, 0x37242c, 0x4b303a, 0xfff3f5, 0xd1adb7, 0xff859b,
            ],
            Light => [
                0xf1f4f8, 0xffffff, 0xeaf0f6, 0xd8dfe8, 0x152033, 0x506178, 0x0366b2,
            ],
            HighContrast => [
                0x000000, 0x000000, 0x171717, 0xbababa, 0xffffff, 0xf2f2f2, 0xffdd00,
            ],
        };
        let [bg, card, control, border, text, muted, accent] = colors.map(rgb);
        let metrics = match self {
            Light => [0x006caf, 0x047554, 0x7040bb, 0x9e5100],
            HighContrast => [0x60deff, 0x72ffa0, 0xe9a7ff, 0xffdd00],
            Nord => [0x8fc7f2, 0xb0d39a, 0xd6acdc, 0xebcb8b],
            _ => [0x60bcff, 0x4ed5ae, 0xb69aff, 0xf5b86b],
        }
        .map(rgb);
        Palette {
            bg,
            card,
            control,
            border,
            text,
            muted,
            accent,
            metrics,
            danger: rgb(if self == Light { 0xb51839 } else { 0xff8292 }),
            hover: mix(accent, card, if self == HighContrast { 0.19 } else { 0.09 }),
            dark: self != Light,
        }
    }
}

fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub card: Color32,
    pub control: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub metrics: [Color32; 4],
    pub danger: Color32,
    pub hover: Color32,
    pub dark: bool,
}

impl Palette {
    pub fn install(&self, ctx: &egui::Context) {
        let mut v = if self.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        v.panel_fill = self.bg;
        v.window_fill = self.card;
        v.window_stroke = Stroke::new(1.0_f32, self.border);
        v.extreme_bg_color = self.control;
        v.override_text_color = Some(self.text);
        v.selection.bg_fill = mix(self.accent, self.card, 0.28);
        v.selection.stroke = Stroke::new(1.5_f32, self.accent);
        v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, self.border);
        v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, self.accent);
        v.widgets.active.bg_stroke = Stroke::new(1.0_f32, self.accent);
        ctx.set_visuals(v);
    }
}

pub fn mix(fg: Color32, bg: Color32, factor: f32) -> Color32 {
    let c = |x: u8, y: u8| (x as f32 * factor + y as f32 * (1.0 - factor)).round() as u8;
    Color32::from_rgb(c(fg.r(), bg.r()), c(fg.g(), bg.g()), c(fg.b(), bg.b()))
}

pub fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut strong = fonts.families[&FontFamily::Proportional].clone();
    for (key, files) in [
        (
            "sans",
            [
                "truetype/noto/NotoSans-Regular.ttf",
                "noto/NotoSans-Regular.ttf",
                "truetype/dejavu/DejaVuSans.ttf",
                "TTF/DejaVuSans.ttf",
            ],
        ),
        (
            "bold",
            [
                "truetype/noto/NotoSans-Bold.ttf",
                "noto/NotoSans-Bold.ttf",
                "truetype/dejavu/DejaVuSans-Bold.ttf",
                "TTF/DejaVuSans-Bold.ttf",
            ],
        ),
    ] {
        if let Some(data) = files
            .iter()
            .find_map(|file| std::fs::read(format!("/usr/share/fonts/{file}")).ok())
        {
            fonts
                .font_data
                .insert(key.into(), FontData::from_owned(data).into());
            let family = if key == "bold" {
                &mut strong
            } else {
                fonts.families.get_mut(&FontFamily::Proportional).unwrap()
            };
            family.insert(0, key.into());
        }
    }
    // Die Systemschrift enthält nicht immer die Richtungspfeile der Tabellen.
    if let Some(data) = ["truetype/dejavu/DejaVuSans.ttf", "TTF/DejaVuSans.ttf"]
        .iter()
        .find_map(|file| std::fs::read(format!("/usr/share/fonts/{file}")).ok())
    {
        fonts
            .font_data
            .insert("symbols".into(), FontData::from_owned(data).into());
        strong.push("symbols".into());
        fonts
            .families
            .get_mut(&FontFamily::Proportional)
            .unwrap()
            .push("symbols".into());
    }
    fonts
        .families
        .insert(FontFamily::Name("strong".into()), strong);
    ctx.set_fonts(fonts);
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("strong".into()))
}

pub fn font(size: f32) -> FontId {
    FontId::proportional(size)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_remains_readable_in_every_theme() {
        for theme in ThemeKind::ALL {
            let p = theme.palette();
            for surface in [p.bg, p.card, p.control] {
                for color in [p.text, p.muted, p.accent] {
                    let luminance = |c: Color32| {
                        let c = egui::Rgba::from(c);
                        0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b() + 0.05
                    };
                    let ratio = luminance(color) / luminance(surface);
                    assert!(ratio.max(1.0 / ratio) >= 4.5, "{}: {}", theme.name(), ratio);
                }
            }
        }
    }
}

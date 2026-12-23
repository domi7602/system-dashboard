#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod app;
mod chart;
mod collector;
mod desktop;
mod history;
mod model;
mod theme;
mod widgets;

fn load_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../assets/icon.png"))
        .ok()?
        .into_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("System Dashboard")
        // Wayland: App-ID setzen, damit GNOME Fenster und .desktop-Datei zusammenbringt
        .with_app_id("system-dashboard")
        .with_inner_size([1100.0, 720.0])
        .with_min_inner_size([680.0, 520.0]);

    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(icon);
    }

    desktop::run(viewport)
}

mod app;
mod collector;
mod history;
mod model;
mod widgets;

use std::path::Path;

use eframe::egui;

fn load_icon() -> Option<egui::IconData> {
    let icon_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icon.png");
    let img = image::open(icon_path).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

fn main() -> eframe::Result<()> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("System Dashboard")
        .with_inner_size([1320.0, 920.0])
        .with_min_inner_size([680.0, 520.0]);

    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        persist_window: false,
        ..Default::default()
    };

    eframe::run_native(
        "System Dashboard",
        options,
        Box::new(|cc| Ok(Box::new(app::DashboardApp::new(cc)))),
    )
}

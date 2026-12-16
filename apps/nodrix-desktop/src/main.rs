//! Nodrix desktop application.

// Release builds are GUI apps: no console window behind the main window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agents;
mod app;
mod budget;
mod camera;
mod cli;
mod describe;
mod headless;
mod mcp;
mod panels;
mod theme;
mod modeling;
mod tools;
mod viewport;

use nodrix_memory::CountingAllocator;

#[global_allocator]
static ALLOC: CountingAllocator = CountingAllocator;

fn main() -> eframe::Result {
    // `nodrix info|render|export|check ...` runs without a window.
    if let Some(code) = cli::run_if_cli() {
        std::process::exit(code);
    }
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Nodrix")
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([800.0, 500.0])
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/nodrix-256.png"))
                    .unwrap_or_default(),
            ),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native("Nodrix", options, Box::new(|cc| Ok(Box::new(app::NodrixApp::new(cc)?))))
}

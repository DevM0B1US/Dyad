use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dyad_ui::{Status, UiAction, UiState};

mod capture;
mod daemon;

struct HostApp {
    ui: Arc<Mutex<UiState>>,
    stop: Arc<AtomicBool>,
}

impl eframe::App for HostApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let state = match self.ui.lock() {
            Ok(s) => s.clone(),
            Err(_) => UiState::default(),
        };
        if let Some(UiAction::StopStream) = dyad_ui::draw(ctx, &state) {
            self.stop.store(true, Ordering::Relaxed);
        }
        ctx.request_repaint_after(Duration::from_millis(200));
    }
}

fn main() -> eframe::Result {
    let ui = Arc::new(Mutex::new(UiState::default()));
    let stop = Arc::new(AtomicBool::new(false));

    daemon::start(ui.clone(), stop.clone());

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Dyad")
            .with_inner_size([440.0, 360.0])
            .with_min_inner_size([380.0, 320.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Dyad",
        options,
        Box::new(move |_cc| {
            Ok(Box::new(HostApp { ui, stop }))
        }),
    )
}

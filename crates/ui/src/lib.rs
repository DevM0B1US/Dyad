//! Shared egui interface for Dyad desktop host and Android client.

use egui::{Color32, RichText};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    WaitingForPhone,
    Connecting,
    Streaming,
    Paused,
    Error,
}

#[derive(Debug, Clone)]
pub struct UiState {
    pub status: Status,
    pub title: String,
    pub detail: String,
    pub fps: f32,
    pub mbps: f32,
    pub resolution: String,
    pub encoder: String,
    pub frames: u64,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            status: Status::WaitingForPhone,
            title: "Waiting for phone".into(),
            detail: "Plug in USB-C and open Dyad on your phone.".into(),
            fps: 0.0,
            mbps: 0.0,
            resolution: "1920x1080 @ 60".into(),
            encoder: "-".into(),
            frames: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiAction {
    StopStream,
    Resume,
}

fn accent(status: Status) -> Color32 {
    match status {
        Status::WaitingForPhone => Color32::from_rgb(148, 163, 184),
        Status::Connecting => Color32::from_rgb(250, 204, 21),
        Status::Streaming => Color32::from_rgb(74, 222, 128),
        Status::Paused => Color32::from_rgb(250, 204, 21),
        Status::Error => Color32::from_rgb(248, 113, 113),
    }
}

fn stat_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).color(Color32::from_rgb(148, 163, 184)).size(12.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(value).color(Color32::from_rgb(226, 232, 240)).size(13.0).monospace());
        });
    });
}

fn title_row(ui: &mut egui::Ui, state: &UiState) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
        ui.painter().circle_filled(rect.center(), 4.5, accent(state.status));
        ui.label(RichText::new(&state.title).strong().size(15.0));
    });
}

/// Desktop host window: full dashboard with stats and stream controls.
pub fn draw(ctx: &egui::Context, state: &UiState) -> Option<UiAction> {
    let mut action = None;
    ctx.set_visuals(egui::Visuals::dark());

    egui::CentralPanel::default().show(ctx, |ui| {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("DYAD").strong().size(20.0).color(Color32::from_rgb(251, 191, 36)));
            ui.label(RichText::new("phone as second screen").size(12.0).color(Color32::from_rgb(100, 116, 139)));
        });
        ui.add_space(10.0);

        egui::Frame::group(ui.style()).show(ui, |ui| {
            title_row(ui, state);
            ui.label(RichText::new(&state.detail).size(12.0).color(Color32::from_rgb(148, 163, 184)));
        });

        ui.add_space(8.0);

        egui::Frame::group(ui.style()).show(ui, |ui| {
            stat_row(ui, "Resolution", &state.resolution);
            stat_row(ui, "Encoder", &state.encoder);
            stat_row(ui, "FPS", &format!("{:.1}", state.fps));
            stat_row(ui, "Bitrate", &format!("{:.1} Mbps", state.mbps));
            stat_row(ui, "Frames", &state.frames.to_string());
        });

        ui.add_space(10.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            match state.status {
                Status::Streaming => {
                    if ui.button("Stop stream").clicked() {
                        action = Some(UiAction::StopStream);
                    }
                }
                Status::Paused => {
                    if ui.button("Resume").clicked() {
                        action = Some(UiAction::Resume);
                    }
                }
                _ => {}
            }
            ui.label(RichText::new("USB cable only").size(11.0).color(Color32::from_rgb(100, 116, 139)));
        });
    });

    action
}

/// Phone client overlay: transparent egui UI layered on top of the video surface.
pub fn draw_phone(ctx: &egui::Context, state: &UiState) -> Option<UiAction> {
    let mut action = None;
    ctx.set_visuals(egui::Visuals::dark());

    egui::TopBottomPanel::top("dyad_phone_top")
        .frame(
            egui::Frame::NONE
                .fill(Color32::from_rgba_unmultiplied(10, 12, 16, 200))
                .inner_margin(egui::Margin::symmetric(16, 8)),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("DYAD").strong().size(18.0).color(Color32::from_rgb(251, 191, 36)));
                ui.add_space(6.0);
                let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 4.5, accent(state.status));
                ui.label(RichText::new(&state.title).size(13.0).color(Color32::from_rgb(226, 232, 240)));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if state.status == Status::Streaming {
                        ui.label(
                            RichText::new(format!("{:.0} fps, {:.1} Mbps", state.fps, state.mbps))
                                .size(12.0)
                                .monospace()
                                .color(Color32::from_rgb(148, 163, 184)),
                        );
                    } else {
                        if ui.button("Reconnect").clicked() {
                            action = Some(UiAction::Resume);
                        }
                        ui.label(RichText::new(&state.detail).size(12.0).color(Color32::from_rgb(148, 163, 184)));
                    }
                });
            });
        });

    if state.status != Status::Streaming {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::TRANSPARENT))
            .show(ctx, |ui| {
                ui.centered_and_justified(|ui| {
                    egui::Frame::group(ui.style())
                        .fill(Color32::from_rgba_unmultiplied(15, 18, 24, 235))
                        .inner_margin(22.0)
                        .show(ui, |ui| {
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new("DYAD")
                                        .strong()
                                        .size(28.0)
                                        .color(Color32::from_rgb(251, 191, 36)),
                                );
                                ui.add_space(4.0);
                                ui.label(RichText::new(&state.title).strong().size(16.0));
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(&state.detail)
                                        .size(13.0)
                                        .color(Color32::from_rgb(148, 163, 184)),
                                );
                                ui.add_space(10.0);
                                ui.label(
                                    RichText::new("USB-C cable only")
                                        .size(11.0)
                                        .color(Color32::from_rgb(100, 116, 139)),
                                );
                            });
                        });
                });
            });
    }

    action
}

/// Shared small badge used by both UIs.
pub fn status_color(status: Status) -> Color32 {
    accent(status)
}

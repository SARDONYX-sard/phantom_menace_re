//! The eframe window: shows the game's frames, or its state and log while
//! there is nothing to show yet.

use eframe::egui;

use super::log::recent_lines;
use super::present::{self, GameState};

pub struct LoaderApp {
    texture: Option<egui::TextureHandle>,
    shown_serial: u64,
}

impl LoaderApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        present::set_repaint_context(cc.egui_ctx.clone());
        let backend = cc
            .wgpu_render_state
            .as_ref()
            .map(|rs| format!("{:?}", rs.adapter.get_info().backend));
        super::log::log!(
            "window created, wgpu backend {}",
            backend.as_deref().unwrap_or("none")
        );
        Self {
            texture: None,
            shown_serial: 0,
        }
    }

    fn update_texture(&mut self, ctx: &egui::Context) {
        let serial = present::frame_serial();
        if serial == self.shown_serial {
            return;
        }
        self.shown_serial = serial;
        let Some(frame) = present::latest_frame() else {
            return;
        };
        let image =
            egui::ColorImage::from_rgba_unmultiplied([frame.width, frame.height], &frame.rgba);
        // Nearest filtering keeps the 640x480 pixels sharp when scaled.
        let options = egui::TextureOptions::NEAREST;
        match &mut self.texture {
            Some(texture) => texture.set(image, options),
            None => self.texture = Some(ctx.load_texture("game-frame", image, options)),
        }
    }
}

impl eframe::App for LoaderApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let focused = ctx.input(|i| i.focused);
        super::input::feed(&ctx, focused);
        self.update_texture(&ctx);
        let state = present::state();

        egui::Panel::top("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("The Phantom Menace");
                ui.separator();
                ui.label(match &state {
                    GameState::Preparing => "preparing".to_owned(),
                    GameState::Running => "running".to_owned(),
                    GameState::Exited(code) => format!("exited (code {code})"),
                    GameState::Failed(e) => format!("failed: {e}"),
                });
            });
        });

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(egui::Color32::BLACK))
            .show(ui, |ui| match &self.texture {
                Some(texture) => {
                    // Letterbox the game image at its aspect ratio.
                    let available = ui.available_size();
                    let size = texture.resolution_vec2();
                    let scale = (available.x / size.x).min(available.y / size.y).max(0.0);
                    let shown = egui::vec2(size.x * scale, size.y * scale);
                    ui.centered_and_justified(|ui| {
                        ui.add(egui::Image::new((texture.id(), shown)));
                    });
                }
                None => {
                    egui::ScrollArea::vertical()
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for line in recent_lines() {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(line)
                                            .monospace()
                                            .size(11.0)
                                            .color(egui::Color32::LIGHT_GRAY),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                }
            });

        if matches!(state, GameState::Preparing | GameState::Running) {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }
}

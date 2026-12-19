//! The eframe window: shows the game's frames, or its state and log while
//! there is nothing to show yet.

use eframe::egui;

use super::log::recent_lines;
use super::present::{self, GameState};
use super::settings::{self, Settings};
use super::dsound;

pub struct LoaderApp {
    texture: Option<egui::TextureHandle>,
    shown_serial: u64,
    /// Frames published by the game, counted over the last second.
    fps_window: (std::time::Instant, u64),
    fps: f64,
    settings: Settings,
    /// Input comes from an automation script, not the window.
    scripted: bool,
    /// The GPU frame texture registered with egui: frame id, egui id.
    gpu_texture: Option<(u64, egui::TextureId)>,
}

impl LoaderApp {
    pub fn new(cc: &eframe::CreationContext<'_>, settings: Settings, scripted: bool) -> Self {
        present::set_repaint_context(cc.egui_ctx.clone());
        if let Some(rs) = &cc.wgpu_render_state {
            super::gpu::init(&rs.device, &rs.queue);
        }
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
            fps_window: (std::time::Instant::now(), 0),
            fps: 0.0,
            settings,
            scripted,
            gpu_texture: None,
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

impl LoaderApp {
    /// The latest GPU frame as an egui texture, when the GPU drew the
    /// latest frame.
    fn gpu_image(&mut self, frame: &eframe::Frame) -> Option<(egui::TextureId, egui::Vec2)> {
        let gpu = super::present::latest_gpu_frame()?;
        let rs = frame.wgpu_render_state()?;
        let id = match self.gpu_texture {
            Some((frame_id, id)) if frame_id == gpu.id => id,
            old => {
                let mut renderer = rs.renderer.write();
                if let Some((_, old_id)) = old {
                    renderer.free_texture(&old_id);
                }
                let id = renderer.register_native_texture(
                    &rs.device,
                    &gpu.view,
                    eframe::wgpu::FilterMode::Linear,
                );
                self.gpu_texture = Some((gpu.id, id));
                id
            }
        };
        Some((id, egui::vec2(gpu.width as f32, gpu.height as f32)))
    }

    /// Takes window screenshots an automation script asked for.
    fn window_screenshots(&self, ctx: &egui::Context) {
        let Some(path) = super::script::take_gui_request() else {
            return;
        };
        ctx.request_screenshot(move |image| {
            let rgba: Vec<u8> = image.pixels().iter().flat_map(|c| c.to_array()).collect();
            let [w, h] = image.resolution();
            if let Err(e) = super::script::write_png(&path, w, h, &rgba) {
                super::log::log!("script: gui {}: {e}", path.display());
            }
        });
    }
}

impl eframe::App for LoaderApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let focused = ctx.input(|i| i.focused);
        if !self.scripted {
            super::input::feed(&ctx, focused);
        }
        self.window_screenshots(&ctx);
        self.update_texture(&ctx);
        let gpu_image = self.gpu_image(frame);
        let state = present::state();
        let (since, first) = self.fps_window;
        let elapsed = since.elapsed().as_secs_f64();
        if elapsed >= 1.0 {
            let serial = present::frame_serial();
            self.fps = serial.saturating_sub(first) as f64 / elapsed;
            self.fps_window = (std::time::Instant::now(), serial);
        }

        let before = self.settings;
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
                if state == GameState::Running {
                    ui.separator();
                    ui.checkbox(&mut self.settings.show_fps, "FPS");
                    if self.settings.show_fps {
                        ui.label(format!("{:.0}", self.fps));
                    }
                }
                ui.separator();
                ui.checkbox(&mut self.settings.muted, "Mute");
                ui.add_enabled(
                    !self.settings.muted,
                    egui::Slider::new(&mut self.settings.volume, 0..=100)
                        .text("Volume")
                        .suffix("%"),
                );
                ui.separator();
                ui.add(
                    egui::Slider::new(&mut self.settings.render_scale, 1..=4)
                        .text("Scale")
                        .suffix("x"),
                );
                super::gpu::set_scale(self.settings.render_scale);
                if self.settings != before && !self.scripted {
                    dsound::set_master(self.settings.volume, self.settings.muted);
                    settings::save(&self.settings);
                }
            });
        });

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(egui::Color32::BLACK))
            .show(ui, |ui| match gpu_image.or_else(|| {
                self.texture
                    .as_ref()
                    .map(|t| (t.id(), t.resolution_vec2()))
            }) {
                Some((texture_id, size)) => {
                    // Letterbox the game image at its aspect ratio.
                    let available = ui.available_size();
                    let scale = (available.x / size.x).min(available.y / size.y).max(0.0);
                    let shown = egui::vec2(size.x * scale, size.y * scale);
                    ui.centered_and_justified(|ui| {
                        ui.add(egui::Image::new((texture_id, shown)));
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

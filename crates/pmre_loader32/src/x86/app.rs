//! The eframe window: shows the game's frames, or its state and log while
//! there is nothing to show yet.

use eframe::egui;

use super::bridge::cheats::{GOD, JUMP, NOCLIP, set_switch};
use super::dsound;
use super::i18n::{self, tr, trf};
use super::log::recent_lines;
use super::present::{self, GameState};
use super::settings::{self, Settings};
use std::sync::atomic::Ordering::Relaxed;

pub struct LoaderApp {
    remote: super::remote::Remote,
    resume_after_guest: bool,
    texture: Option<egui::TextureHandle>,
    shown_serial: u64,
    shown_smooth: bool,
    /// Frames published by the game, counted over the last second.
    fps_window: (std::time::Instant, u64),
    fps: f64,
    settings: Settings,
    /// The settings as last written to settings.ini.
    saved: Settings,
    /// Input comes from an automation script, not the window.
    scripted: bool,
    /// The GPU frame texture registered with egui: frame id, smooth, egui id.
    gpu_texture: Option<(u64, bool, egui::TextureId)>,
    show_settings: bool,
    /// The game has the mouse: hidden, confined, motion goes to the game.
    mouse_captured: bool,
    /// Keys pressed for the mouse in menus, released at the given time.
    menu_keys: Vec<(u8, std::time::Instant)>,
    /// Wheel motion not yet turned into arrow presses.
    menu_wheel: f32,
    /// Where the menus' arrow was last sent (game pixels).
    menu_pointer_at: Option<(i32, i32)>,
    /// A left press was sent to a menu and awaits its release.
    menu_button_down: bool,
    /// The text size last asked of the running game.
    text_asked: super::fonts::Font,
    subtitles: super::bridge::subtitles::Frame,
    /// A Reset, Stop or disc change waiting for confirmation.
    confirm: Option<Confirm>,
    /// Why the last relaunch failed.
    error: Option<String>,
}

/// Actions that end the running game.
enum Confirm {
    Reset,
    Stop,
    Open(std::path::PathBuf),
}

fn cheat_switches(ui: &mut egui::Ui) {
    for (name, flag) in [
        ("God mode", &GOD),
        ("Infinite jump", &JUMP),
        ("Air noclip", &NOCLIP),
    ] {
        let mut on = flag.load(Relaxed);
        if ui.checkbox(&mut on, tr(name)).changed() {
            set_switch(flag, on);
        }
    }
}

fn filter_label(id: u32) -> String {
    match id {
        1 => "Scale2x".into(),
        7..=17 => format!("Lanczos3 {}×", id.saturating_sub(5)),
        _ => tr("Off"),
    }
}

fn filters(ui: &mut egui::Ui, s: &mut Settings) {
    for id in [0, 1].into_iter().chain(7..=17) {
        if ui
            .selectable_value(&mut s.texture_filter, id, filter_label(id))
            .clicked()
        {
            ui.close();
        }
    }
}

fn resolutions(ui: &mut egui::Ui, s: &mut Settings) {
    egui::Grid::new("resolution-grid")
        .num_columns(4)
        .show(ui, |ui| {
            for scale in 1..=super::gpu::MAX_SCALE {
                ui.selectable_value(&mut s.render_scale, scale, format!("{scale}×"));
                if scale.is_multiple_of(4) {
                    ui.end_row();
                }
            }
        });
}

fn cheat_menu(ui: &mut egui::Ui, enabled: bool) {
    use super::bridge::cheats;
    cheat_switches(ui);
    ui.separator();
    ui.add_enabled_ui(enabled && cheats::available(), |ui| {
        egui::ScrollArea::vertical()
            .max_height(290.0)
            .show(ui, |ui| {
                for (i, &(label, code)) in cheats::CODES.iter().enumerate() {
                    if ui
                        .selectable_label(false, tr(label))
                        .on_hover_text(code)
                        .clicked()
                    {
                        cheats::request(i);
                        ui.close();
                    }
                }
            });
    });
}

fn quick_control(
    ui: &mut egui::Ui,
    label: String,
    hint: &str,
    color: egui::Color32,
    show: impl FnOnce(&mut egui::Ui),
) {
    let button = ui
        .add(
            egui::Button::new(egui::RichText::new(label).color(color).size(12.0))
                .fill(color.gamma_multiply(0.16))
                .corner_radius(8.0),
        )
        .on_hover_ui(|ui| {
            ui.label(tr(hint));
        });
    egui::Popup::from_toggle_button_response(&button)
        .align(egui::RectAlign::TOP)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.vertical(|ui| {
                ui.strong(tr(hint));
                show(ui);
            });
        });
}

impl LoaderApp {
    // The game dialog also changes these flags between UI frames.
    fn sync_cheats(&mut self) {
        self.settings.god_mode = GOD.load(Relaxed);
        self.settings.infinite_jump = JUMP.load(Relaxed);
        self.settings.air_noclip = NOCLIP.load(Relaxed);
    }

    fn status_bar(&mut self, ui: &mut egui::Ui, state: &GameState) {
        use egui::Color32;
        let running = *state == GameState::Running && !present::paused();
        let s = &mut self.settings;
        egui::Panel::bottom("quick-controls")
            .exact_size(28.0)
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let volume = if s.muted {
                            tr("Mute")
                        } else {
                            format!("{} {}%", tr("Volume"), s.volume)
                        };
                        quick_control(
                            ui,
                            volume,
                            "Volume",
                            Color32::from_rgb(145, 205, 255),
                            |ui| {
                                ui.checkbox(&mut s.muted, tr("Mute"));
                                if ui
                                    .add(egui::Slider::new(&mut s.volume, 0..=100).suffix("%"))
                                    .changed()
                                {
                                    s.muted = false;
                                }
                            },
                        );
                        let fps = if running && s.show_fps {
                            format!("{:.0} fps", self.fps)
                        } else if s.fps60 {
                            tr("60 fps")
                        } else {
                            tr("30 fps")
                        };
                        quick_control(
                            ui,
                            fps,
                            "Frame rate",
                            Color32::from_rgb(124, 220, 174),
                            |ui| {
                                ui.horizontal(|ui| {
                                    ui.selectable_value(&mut s.fps60, false, tr("30 fps"));
                                    ui.selectable_value(&mut s.fps60, true, tr("60 fps"));
                                });
                            },
                        );
                        if ui.available_width() > 320.0 {
                            let label = if s.texture_filter == 0 {
                                tr("Texture scaling")
                            } else {
                                filter_label(s.texture_filter)
                            };
                            quick_control(
                                ui,
                                label,
                                "Texture scaling",
                                Color32::from_rgb(123, 213, 220),
                                |ui| filters(ui, s),
                            );
                        }
                        if ui.available_width() > 195.0 {
                            let k = s.render_scale;
                            let label = match present::latest_gpu_frame() {
                                Some(frame) if frame.render_scale != k as usize => {
                                    format!("{}× / {k}×", frame.render_scale)
                                }
                                _ => format!("{k}×"),
                            };
                            quick_control(
                                ui,
                                label,
                                "Internal resolution",
                                Color32::from_rgb(193, 167, 255),
                                |ui| resolutions(ui, s),
                            );
                        }
                        let god = GOD.load(Relaxed);
                        let jump = JUMP.load(Relaxed);
                        let jump_label = if NOCLIP.load(Relaxed) {
                            "Air noclip"
                        } else {
                            "Infinite jump"
                        };
                        let cheats = match (god, jump) {
                            (true, true) => format!("{} · {}", tr("God mode"), tr(jump_label)),
                            (true, false) => tr("God mode"),
                            (false, true) => tr(jump_label),
                            _ => tr("Cheats"),
                        };
                        let tint = if god || jump {
                            Color32::from_rgb(255, 202, 114)
                        } else {
                            ui.visuals().text_color()
                        };
                        quick_control(ui, cheats, "Cheats", tint, |ui| {
                            cheat_menu(ui, running && !self.remote.controlled())
                        });
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            if ui.available_width() > 70.0 {
                                let status = match state {
                                    GameState::Idle => tr("no game"),
                                    GameState::Preparing => tr("preparing"),
                                    GameState::Running if present::paused() => tr("paused"),
                                    GameState::Running => tr("running"),
                                    GameState::Exited(code) => trf("exited (code {})", &[code]),
                                    GameState::Failed(e) => trf("failed: {}", &[e]),
                                };
                                ui.add(egui::Label::new(status).truncate());
                            }
                        });
                    });
                });
            });
    }

    pub fn new(cc: &eframe::CreationContext<'_>, settings: Settings, scripted: bool) -> Self {
        let text_asked = settings.font();
        i18n::install_fonts(&cc.egui_ctx);
        i18n::set_language(&settings.language);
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
            remote: super::remote::Remote::default(),
            resume_after_guest: false,
            texture: None,
            shown_serial: 0,
            shown_smooth: true,
            fps_window: (std::time::Instant::now(), 0),
            fps: 0.0,
            saved: settings.clone(),
            settings,
            scripted,
            gpu_texture: None,
            show_settings: false,
            mouse_captured: false,
            menu_keys: Vec::new(),
            menu_wheel: 0.0,
            menu_pointer_at: None,
            menu_button_down: false,
            text_asked,
            subtitles: Default::default(),
            confirm: None,
            error: None,
        }
    }

    fn update_texture(&mut self, ctx: &egui::Context) {
        if self.remote.guest() {
            if let Some(image) = self
                .remote
                .guest_frame(self.settings.smooth != self.shown_smooth)
            {
                self.upload_frame(ctx, image);
            }
            return;
        }
        let serial = present::frame_serial();
        let smooth = self.settings.smooth;
        if serial == self.shown_serial && smooth == self.shown_smooth {
            return;
        }
        self.shown_serial = serial;
        self.shown_smooth = smooth;
        // GPU frames are shown from their own texture.
        if present::latest_gpu_frame().is_some() {
            return;
        }
        let Some(frame) = present::latest_frame() else {
            return;
        };
        let image =
            egui::ColorImage::from_rgba_unmultiplied([frame.width, frame.height], &frame.rgba);
        self.upload_frame(ctx, image);
    }

    fn upload_frame(&mut self, ctx: &egui::Context, image: impl Into<egui::ImageData>) {
        self.shown_smooth = self.settings.smooth;
        let options = if self.shown_smooth {
            egui::TextureOptions::LINEAR
        } else {
            egui::TextureOptions::NEAREST
        };
        match &mut self.texture {
            Some(texture) => texture.set(image, options),
            None => self.texture = Some(ctx.load_texture("game-frame", image, options)),
        }
    }
}

impl LoaderApp {
    /// The settings window, by topic. Everything applies at once except the
    /// game resolution, which the game reads when it starts.
    fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = true;
        let mut pick = false;
        egui::Window::new(tr("Settings"))
            .id(egui::Id::unique("settings-window"))
            .default_height(700.0)
            .vscroll(true)
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                let s = &mut self.settings;
                let grid = |ui: &mut egui::Ui, id: &str, add: &mut dyn FnMut(&mut egui::Ui)| {
                    egui::Grid::new(id)
                        .num_columns(2)
                        .spacing([24.0, 8.0])
                        .min_col_width(130.0)
                        .show(ui, |ui| add(ui));
                };

                ui.heading(tr("Game"));
                grid(ui, "game", &mut |ui| {
                    ui.label(tr("Disc image"));
                    ui.horizontal(|ui| {
                        let shown = s
                            .iso
                            .as_ref()
                            .map_or_else(|| tr("(none)"), |p| p.display().to_string());
                        ui.label(shown);
                        if ui.button(tr("Change…")).clicked() {
                            pick = true;
                        }
                    });
                    ui.end_row();

                    ui.label(tr("On startup"));
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut s.auto_start, true, tr("Start the game"));
                        ui.radio_value(&mut s.auto_start, false, tr("Wait for Play"));
                    });
                    ui.end_row();

                    ui.label(tr("Frame rate"));
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut s.fps60, false, tr("30 fps"));
                            ui.radio_value(&mut s.fps60, true, tr("60 fps"));
                        });
                        if s.fps60 {
                            ui.small(tr(
                                "The world still steps 32 times a second as at 30 fps and\n\
                                 is drawn in between, so the game plays the same.",
                            ));
                        }
                    });
                    ui.end_row();

                    ui.label(tr("Text size"));
                    ui.vertical(|ui| {
                        ui.checkbox(
                            &mut s.hd_subtitles,
                            tr("High-resolution subtitles and dialogue choices"),
                        );
                        ui.horizontal(|ui| {
                            for (height, label) in [
                                (13, "Original"),
                                (16, "Large"),
                                (18, "Larger"),
                                (20, "Largest"),
                            ] {
                                ui.radio_value(&mut s.text_height, height, tr(label));
                            }
                        });
                        let shown = s
                            .font_face
                            .clone()
                            .unwrap_or_else(|| tr("Original (MS UI Gothic)"));
                        egui::ComboBox::from_id_salt("font-face")
                            .selected_text(shown)
                            .height(400.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut s.font_face,
                                    None,
                                    tr("Original (MS UI Gothic)"),
                                );
                                for face in super::fonts::installed_faces() {
                                    ui.selectable_value(
                                        &mut s.font_face,
                                        Some(face.clone()),
                                        face.as_str(),
                                    );
                                }
                            });
                        ui.small(tr(
                            "Subtitles and menu text. A size or font is made once (about\n\
                             half a minute); after that it switches at once.",
                        ));
                        let status = super::fonts::status();
                        if !status.is_empty() {
                            ui.small(status);
                        }
                    });
                    ui.end_row();

                    ui.label(tr("Game text"));
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            if ui.button(tr("Export text")).clicked()
                                && let Some(data) = super::data_dir()
                            {
                                super::translation::export(&data);
                            }
                            if ui.button(tr("Open folder")).clicked()
                                && let Some(data) = super::data_dir()
                            {
                                let _ = std::process::Command::new("explorer").arg(&data).spawn();
                            }
                        });
                        ui.small(tr("Edit translation.json in the data folder (UTF-8); it\n\
                             replaces the game's lines the next time the game starts."));
                        let status = super::translation::status();
                        if !status.is_empty() {
                            ui.small(status);
                        }
                    });
                    ui.end_row();

                    ui.label(tr("Cheats"));
                    ui.vertical(|ui| {
                        ui.horizontal(cheat_switches);
                        if ui.button(tr("Open cheat list")).clicked()
                            && let Some(data) = super::data_dir()
                        {
                            let list = data.join("cache").join("cheats.txt");
                            if std::fs::create_dir_all(data.join("cache"))
                                .and_then(|()| {
                                    std::fs::write(&list, include_bytes!("../../dist/cheats.txt"))
                                })
                                .is_ok()
                            {
                                let _ = std::process::Command::new("explorer").arg(list).spawn();
                            }
                        }
                        ui.small(tr(
                            "Backspace opens cheats. Use ↑/↓ for history and Enter to submit.",
                        ));
                    });
                    ui.end_row();

                    ui.label(tr("Game resolution"));
                    ui.vertical(|ui| {
                        egui::ComboBox::from_id_salt("game-resolution")
                            .selected_text(
                                s.game_resolution.map_or_else(
                                    || tr("As in OBI.INI"),
                                    |(w, h)| format!("{w}x{h}"),
                                ),
                            )
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut s.game_resolution,
                                    None,
                                    tr("As in OBI.INI"),
                                );
                                for res in settings::RESOLUTIONS {
                                    ui.selectable_value(
                                        &mut s.game_resolution,
                                        Some(res),
                                        format!("{}x{}", res.0, res.1),
                                    );
                                }
                            });
                        ui.small(tr(
                            "Menus and subtitles keep their pixel size, so a higher\n\
                             resolution makes them smaller. For sharp 3D with full-size\n\
                             menus, use 640x480 and raise Internal resolution instead.\n\
                             Applies the next time the game starts.",
                        ));
                    });
                    ui.end_row();
                });

                ui.separator();
                ui.heading(tr("Display"));
                grid(ui, "display", &mut |ui| {
                    ui.label(tr("Internal resolution"));
                    egui::ComboBox::from_id_salt("internal-resolution")
                        .selected_text(format!("{}×", s.render_scale))
                        .show_ui(ui, |ui| resolutions(ui, s));
                    ui.end_row();
                    ui.label("");
                    ui.small(tr(
                        "3D detail as a multiple of the game resolution; menus stay full size.",
                    ));
                    ui.end_row();

                    ui.label(tr("Texture scaling"));
                    egui::ComboBox::from_id_salt("texture-filter")
                        .selected_text(filter_label(s.texture_filter))
                        .show_ui(ui, |ui| filters(ui, s));
                    ui.end_row();
                    ui.label(tr("Scaling"));
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut s.smooth, true, tr("Smooth"));
                        ui.radio_value(&mut s.smooth, false, tr("Sharp"));
                    });
                    ui.end_row();

                    ui.label(tr("Aspect ratio"));
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut s.keep_aspect, true, tr("Keep"));
                        ui.radio_value(&mut s.keep_aspect, false, tr("Stretch"));
                    });
                    ui.end_row();

                    ui.label(tr("Frame counter"));
                    ui.checkbox(&mut s.show_fps, tr("Show"));
                    ui.end_row();

                    ui.label(tr("Language"));
                    ui.vertical(|ui| {
                        let system = trf("System ({})", &[&i18n::system_locale()]);
                        let name = |language: &str| match language {
                            i18n::SYSTEM => system.clone(),
                            i18n::ENGLISH => tr("English"),
                            other => format!("{other}.json"),
                        };
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt("language")
                                .selected_text(name(&s.language))
                                .show_ui(ui, |ui| {
                                    for language in [i18n::SYSTEM, i18n::ENGLISH] {
                                        ui.selectable_value(
                                            &mut s.language,
                                            language.to_owned(),
                                            name(language),
                                        );
                                    }
                                    for language in i18n::available() {
                                        let label = name(&language);
                                        ui.selectable_value(&mut s.language, language, label);
                                    }
                                });
                            if ui.button(tr("Create custom.json")).clicked()
                                && i18n::create_custom().is_some()
                            {
                                s.language = i18n::CUSTOM.to_owned();
                            }
                            if ui.button(tr("Open locales folder")).clicked()
                                && let Some(dir) = i18n::locales_dir()
                            {
                                let _ = std::fs::create_dir_all(&dir);
                                let _ = std::process::Command::new("explorer").arg(dir).spawn();
                            }
                        });
                        ui.small(tr(
                            "English is built in. Other languages come from locales/*.json\n\
                             beside the executable; Create custom.json writes every English\n\
                             text into locales/custom.json to translate.",
                        ));
                        let status = i18n::status();
                        if !status.is_empty() {
                            ui.small(status);
                        }
                    });
                    ui.end_row();
                });

                ui.separator();
                ui.heading(tr("Sound"));
                grid(ui, "sound", &mut |ui| {
                    ui.label(tr("Volume"));
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut s.muted, tr("Mute"));
                        ui.add_enabled(
                            !s.muted,
                            egui::Slider::new(&mut s.volume, 0..=100).suffix("%"),
                        );
                    });
                    ui.end_row();
                });

                ui.separator();
                ui.heading(tr("Mouse"));
                ui.label(tr(
                    "Click the game to give it the mouse; Ctrl+Alt gives it back.",
                ));
                ui.small(tr(
                    "In play the mouse aims and turns; in menus it moves the game's own arrow.",
                ));
            });
        if pick && let Some(iso) = self.pick_iso() {
            self.open(iso);
        }
        if !open {
            self.show_settings = false;
        }
    }

    /// The latest GPU frame as an egui texture, when the GPU drew the
    /// latest frame.
    fn gpu_image(&mut self, frame: &eframe::Frame) -> Option<(egui::TextureId, egui::Vec2)> {
        let gpu = super::present::latest_gpu_frame()?;
        let rs = frame.wgpu_render_state()?;
        let smooth = self.settings.smooth;
        let id = match self.gpu_texture {
            Some((frame_id, was_smooth, id)) if frame_id == gpu.id && was_smooth == smooth => id,
            old => {
                let mut renderer = rs.renderer.write();
                if let Some((_, _, old_id)) = old {
                    renderer.free_texture(&old_id);
                }
                let filter = if smooth {
                    eframe::wgpu::FilterMode::Linear
                } else {
                    eframe::wgpu::FilterMode::Nearest
                };
                let id = renderer.register_native_texture(&rs.device, &gpu.view, filter);
                self.gpu_texture = Some((gpu.id, smooth, id));
                id
            }
        };
        Some((id, egui::vec2(gpu.width as f32, gpu.height as f32)))
    }

    /// Gives the mouse to the game or takes it back.
    fn set_mouse_captured(&mut self, ctx: &egui::Context, captured: bool) {
        if self.mouse_captured == captured {
            return;
        }
        self.mouse_captured = captured;
        super::log::log!("mouse {}", if captured { "captured" } else { "released" });
        let grab = if captured {
            egui::CursorGrab::Confined
        } else {
            egui::CursorGrab::None
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(grab));
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(!captured));
    }

    /// Ctrl+Alt, losing focus, pausing or the game stopping take the mouse
    /// back.
    fn update_mouse_capture(&mut self, ctx: &egui::Context, focused: bool) {
        if !self.mouse_captured {
            return;
        }
        let release = ctx.input(|i| i.modifiers.ctrl && i.modifiers.alt);
        if release
            || !focused
            || (!self.remote.guest()
                && (present::paused() || present::state() != GameState::Running))
        {
            self.set_mouse_captured(ctx, false);
        }
    }

    /// In menus and cutscenes, where the game reads no mouse, the mouse
    /// works their keys: left click Enter, right click Escape, the wheel
    /// the up and down arrows. `response` is the game image's.
    /// Releases the keys `menu_mouse` pressed once they were held 100 ms
    /// (so the game sees them in a frame), or all of them at once when
    /// `now_all`: a click that ends a conversation must not leave Enter
    /// held into play, where it talks to whoever is near again.
    fn release_menu_keys(&mut self, ctx: &egui::Context, now_all: bool) {
        let now = std::time::Instant::now();
        self.menu_keys.retain(|&(dik, until)| {
            let held = !now_all && until > now;
            if !held {
                super::input::menu_key(dik, false, self.remote.guest());
            }
            held
        });
        if !self.menu_keys.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(20));
        }
        if now_all && self.menu_button_down {
            use super::tweaks::MENU_CURSOR_HOME as HOME;
            use super::window as w;
            w::post_mouse(w::WM_LBUTTONUP, 0, HOME.0, HOME.1);
            self.menu_button_down = false;
        }
    }

    fn menu_mouse(&mut self, ctx: &egui::Context, response: &egui::Response) {
        const DIK_ESCAPE: u8 = 0x01;
        const DIK_RETURN: u8 = 0x1C;
        const DIK_UP: u8 = 0xC8;
        const DIK_DOWN: u8 = 0xD0;
        /// Scroll distance (points) per arrow press: about one wheel notch.
        const NOTCH: f32 = 40.0;
        let now = std::time::Instant::now();
        // Menus with their own arrow take the mouse itself; elsewhere a
        // click is Enter.
        let pointer = (!self.remote.guest())
            .then(super::tweaks::menu_pointer_origin)
            .flatten();
        match pointer {
            Some(origin) => self.menu_pointer(ctx, response, origin),
            None => self.menu_pointer_at = None,
        }
        let guest = self.remote.guest();
        let mut press = |dik: u8| {
            super::input::menu_key(dik, true, guest);
            self.menu_keys.push((
                dik,
                now.checked_add(std::time::Duration::from_millis(100))
                    .unwrap_or(now),
            ));
            ctx.request_repaint_after(std::time::Duration::from_millis(20));
        };
        if guest && self.remote.mouse_mode() == 2 {
            self.remote.menu_pointer(response);
        } else if pointer.is_none() && response.clicked() {
            press(DIK_RETURN);
        }
        if response.secondary_clicked() {
            press(DIK_ESCAPE);
        }
        if response.hovered() {
            self.menu_wheel += ctx.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::MouseWheel { unit, delta, .. } => Some(match unit {
                            egui::MouseWheelUnit::Point => delta.y,
                            egui::MouseWheelUnit::Line => delta.y * NOTCH,
                            egui::MouseWheelUnit::Page => delta.y * NOTCH * 3.0,
                        }),
                        _ => None,
                    })
                    .sum::<f32>()
            });
        }
        // One press per notch; at most one a frame keeps every press visible.
        if self.menu_wheel >= NOTCH {
            self.menu_wheel -= NOTCH;
            press(DIK_UP);
        } else if self.menu_wheel <= -NOTCH {
            self.menu_wheel += NOTCH;
            press(DIK_DOWN);
        }
        if self.menu_wheel.abs() >= NOTCH {
            ctx.request_repaint();
        }
    }

    /// Menus that draw their own arrow follow the window's mouse messages:
    /// the arrow goes where the mouse is over the game image, and the left
    /// button clicks there.
    fn menu_pointer(&mut self, ctx: &egui::Context, response: &egui::Response, origin: (i32, i32)) {
        use super::tweaks::{MENU_CURSOR_HOME as HOME, MENU_SIZE};
        use super::window as w;
        let Some(pos) = response.hover_pos() else {
            return;
        };
        // The game draws the arrow; the window's own cursor would double it.
        ctx.set_cursor_icon(egui::CursorIcon::None);
        let rect = response.rect;
        // The game's screen is the menu area centred on it.
        let screen = (
            origin.0.saturating_mul(2).saturating_add(MENU_SIZE.0),
            origin.1.saturating_mul(2).saturating_add(MENU_SIZE.1),
        );
        let to_game = |v: f32, min: f32, size: f32, pixels: i32| {
            (((v - min) / size.max(1.0)) * pixels as f32).floor() as i32
        };
        let target = (
            to_game(pos.x, rect.min.x, rect.width(), screen.0).clamp(
                origin.0,
                origin.0.saturating_add(MENU_SIZE.0).saturating_sub(1),
            ),
            to_game(pos.y, rect.min.y, rect.height(), screen.1).clamp(
                origin.1,
                origin.1.saturating_add(MENU_SIZE.1).saturating_sub(1),
            ),
        );
        if self.menu_pointer_at != Some(target) {
            w::menu_point_to(origin, target);
            self.menu_pointer_at = Some(target);
        }
        // Clicks at HOME do not move the arrow.
        let (pressed, released) =
            ctx.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_released()));
        if pressed {
            w::post_mouse(w::WM_LBUTTONDOWN, w::MK_LBUTTON, HOME.0, HOME.1);
            self.menu_button_down = true;
        }
        if released && self.menu_button_down {
            w::post_mouse(w::WM_LBUTTONUP, 0, HOME.0, HOME.1);
            self.menu_button_down = false;
        }
    }

    /// Lets the user pick a disc image; returns it once chosen.
    fn pick_iso(&self) -> Option<std::path::PathBuf> {
        let mut dialog = rfd::FileDialog::new()
            .set_title(tr(
                "Choose the Star Wars Episode I: The Phantom Menace disc image",
            ))
            .add_filter(tr("Disc image (*.iso)"), &["iso", "ISO"])
            .add_filter(tr("All files"), &["*"]);
        if let Some(dir) = self
            .settings
            .iso
            .as_deref()
            .and_then(std::path::Path::parent)
        {
            dialog = dialog.set_directory(dir);
        }
        dialog.pick_file()
    }

    /// Opens `iso`: remembers it, then plays it now or, if a game is
    /// running, after confirmation.
    fn open(&mut self, iso: std::path::PathBuf) {
        self.settings.iso = Some(iso.clone());
        if super::started() {
            self.confirm = Some(Confirm::Open(iso));
        } else {
            super::launch(iso);
        }
    }

    /// Ends this process and starts the loader again (see `relaunch`).
    fn relaunch(&mut self, ctx: &egui::Context, iso: Option<&std::path::Path>) {
        self.sync_cheats();
        settings::save(&self.settings);
        let window = ctx.input(|i| {
            let vp = i.viewport();
            let pos = vp.outer_rect.map(|r| r.min)?;
            let size = vp.inner_rect.map(|r| r.size())?;
            Some([pos.x, pos.y, size.x, size.y])
        });
        if let Err(e) = super::relaunch(iso, window) {
            self.error = Some(trf("cannot restart: {}", &[&e]));
        }
    }

    /// Asks before ending the running game.
    fn confirm_window(&mut self, ctx: &egui::Context) {
        let Some(confirm) = &self.confirm else {
            return;
        };
        let question = match confirm {
            Confirm::Reset => tr("Restart the game?"),
            Confirm::Stop => tr("Stop the game?"),
            Confirm::Open(_) => tr("Stop the game and start the new disc image?"),
        };
        let mut answer = None;
        egui::Window::new(tr("Confirm"))
            .id(egui::Id::unique("confirm-window"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(question);
                ui.small(tr("Progress since the last save is lost."));
                ui.horizontal(|ui| {
                    if ui.button(tr("OK")).clicked() {
                        answer = Some(true);
                    }
                    if ui.button(tr("Cancel")).clicked() {
                        answer = Some(false);
                    }
                });
            });
        match answer {
            Some(true) => match self.confirm.take() {
                Some(Confirm::Reset) => {
                    let iso = super::current_iso().or_else(|| self.settings.iso.clone());
                    self.relaunch(ctx, iso.as_deref());
                }
                Some(Confirm::Stop) => self.relaunch(ctx, None),
                Some(Confirm::Open(iso)) => self.relaunch(ctx, Some(&iso)),
                None => {}
            },
            Some(false) => self.confirm = None,
            None => {}
        }
    }

    /// Play/Pause/Reset/Stop and the disc image, left of the status.
    fn controls(&mut self, ui: &mut egui::Ui, state: &GameState) {
        if ui.button(tr("Open ISO…")).clicked()
            && let Some(iso) = self.pick_iso()
        {
            self.open(iso);
        }
        if !super::started() {
            let iso = self.settings.iso.clone();
            if ui
                .add_enabled(iso.is_some(), egui::Button::new(tr("Play")))
                .clicked()
                && let Some(iso) = iso
            {
                super::launch(iso);
            }
            return;
        }
        let running = *state == GameState::Running;
        let paused = present::paused();
        let label = if paused { tr("Resume") } else { tr("Pause") };
        if ui.add_enabled(running, egui::Button::new(label)).clicked() {
            present::set_paused(!paused);
        }
        if ui.button(tr("Reset")).clicked() {
            self.confirm = Some(Confirm::Reset);
        }
        if ui.button(tr("Stop")).clicked() {
            self.confirm = Some(Confirm::Stop);
        }
    }

    /// Shown before a game starts: the chosen image and how to start it.
    fn start_screen(&mut self, ui: &mut egui::Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() / 3.0);
            ui.heading(
                egui::RichText::new(tr("Star Wars Episode I: The Phantom Menace"))
                    .color(egui::Color32::WHITE),
            );
            ui.add_space(12.0);
            match &self.settings.iso {
                Some(iso) => ui.label(trf("Disc image: {}", &[&iso.display()])),
                None => ui.label(tr("Choose the game's disc image (.iso) to start.")),
            };
            ui.add_space(12.0);
            if let Some(iso) = self.settings.iso.clone()
                && ui
                    .add(egui::Button::new(tr("Play")).min_size(egui::vec2(160.0, 32.0)))
                    .clicked()
            {
                super::launch(iso);
            }
            ui.add_space(6.0);
            if ui
                .add(egui::Button::new(tr("Choose ISO…")).min_size(egui::vec2(160.0, 24.0)))
                .clicked()
                && let Some(iso) = self.pick_iso()
            {
                self.open(iso);
            }
            if let Some(e) = &self.error {
                ui.colored_label(egui::Color32::LIGHT_RED, e);
            }
        });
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
        let state = present::state();
        let was_guest = self.remote.guest();
        #[cfg(feature = "remote-smoke")]
        if self.scripted && super::window::QUIET_DIALOGS.load(std::sync::atomic::Ordering::Relaxed)
        {
            self.remote.smoke_test();
        }
        super::bridge::cheats::expire_request();
        self.remote.poll(&ctx, &state);
        if self.remote.open {
            self.remote.window(&ctx, &state);
        }
        let guest = self.remote.guest();
        if was_guest != guest {
            self.texture = None;
            self.shown_serial = u64::MAX;
            self.menu_keys.clear();
            self.menu_wheel = 0.;
            self.menu_pointer_at = None;
            self.set_mouse_captured(&ctx, false);
            super::input::feed(&ctx, false, false, was_guest);
            if !guest && self.resume_after_guest {
                present::set_paused(false);
                self.resume_after_guest = false;
            }
        }
        if guest && state == GameState::Running && !present::paused() {
            present::set_paused(true);
            self.resume_after_guest = true;
        }
        let controlled = self.remote.controlled();
        // Remote video only carries the game framebuffer.
        super::bridge::subtitles::enable(self.settings.hd_subtitles && !controlled && !guest);
        let focused = ctx.input(|i| i.focused) && !self.remote.open && !controlled;
        self.update_mouse_capture(&ctx, focused);
        if !self.scripted && !controlled && !guest {
            super::input::feed(&ctx, focused, self.mouse_captured, false);
        }
        super::gamepad::set_active(focused && !self.scripted && !guest);
        self.window_screenshots(&ctx);
        let (since, first) = self.fps_window;
        let elapsed = since.elapsed().as_secs_f64();
        if elapsed >= 1.0 {
            let serial = present::frame_serial();
            self.fps = serial.saturating_sub(first) as f64 / elapsed;
            self.fps_window = (std::time::Instant::now(), serial);
        }

        egui::Panel::top("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                if guest {
                    self.remote.button(ui);
                    ui.menu_button(tr("Scaling"), |ui| {
                        ui.radio_value(&mut self.settings.smooth, true, tr("Smooth"));
                        ui.radio_value(&mut self.settings.smooth, false, tr("Sharp"));
                        ui.separator();
                        ui.label(tr("Aspect ratio"));
                        ui.radio_value(&mut self.settings.keep_aspect, true, tr("Keep"));
                        ui.radio_value(&mut self.settings.keep_aspect, false, tr("Stretch"));
                    });
                    if self.mouse_captured {
                        ui.label(tr("Mouse captured: Ctrl+Alt to release"));
                    } else if self.remote.mouse_mode() == 1 {
                        ui.label(tr(
                            "Click the game to give it the mouse; Ctrl+Alt gives it back.",
                        ));
                    }
                    return;
                }
                self.controls(ui, &state);
                if self.mouse_captured {
                    ui.separator();
                    ui.label(tr("Mouse captured: Ctrl+Alt to release"));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.toggle_value(&mut self.show_settings, tr("Settings"));
                    if !self.scripted {
                        self.remote.button(ui);
                    }
                });
            });
        });
        if !guest {
            self.status_bar(ui, &state);
        }
        if let Some((w, h)) = super::script::take_resize() {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(w, h)));
        }
        if super::script::take_open_settings() {
            self.show_settings = true;
        }
        if self.show_settings {
            self.settings_window(&ctx);
        }
        self.confirm_window(&ctx);
        super::gpu::set_scale(self.settings.render_scale);
        super::gpu::set_texture_filter(self.settings.texture_filter);
        // The running game switches its text size on the fly.
        if (self.settings.text_height != self.text_asked.height
            || self.settings.font_face != self.text_asked.face)
            && super::fonts::started()
        {
            self.text_asked = self.settings.font();
            super::fonts::request(self.text_asked.clone());
        }
        super::tweaks::set_fps60(self.settings.fps60);
        if self.settings.language != self.saved.language {
            i18n::set_language(&self.settings.language);
            if self.scripted {
                self.saved.language.clone_from(&self.settings.language);
            }
        }
        if !self.scripted
            && (self.settings.volume != self.saved.volume
                || self.settings.muted != self.saved.muted)
        {
            dsound::set_master(self.settings.volume, self.settings.muted);
        }

        self.update_texture(&ctx);
        let gpu_image = if guest { None } else { self.gpu_image(frame) };
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(egui::Color32::BLACK))
            .show(ui, |ui| {
                match gpu_image
                    .or_else(|| self.texture.as_ref().map(|t| (t.id(), t.resolution_vec2())))
                {
                    Some((texture_id, size)) => {
                        // Letterbox the game image at its aspect ratio, or fill.
                        let available = ui.available_size();
                        let shown = if self.settings.keep_aspect {
                            let scale = (available.x / size.x).min(available.y / size.y).max(0.0);
                            egui::vec2(size.x * scale, size.y * scale)
                        } else {
                            available
                        };
                        let response = ui
                            .centered_and_justified(|ui| {
                                ui.add(
                                    egui::Image::new((texture_id, shown))
                                        .sense(egui::Sense::click()),
                                )
                            })
                            .inner;
                        if !guest {
                            let rect = egui::Rect::from_center_size(response.rect.center(), shown);
                            self.subtitles.paint(
                                &ui.painter_at(rect),
                                rect,
                                self.settings.text_height,
                            );
                        }
                        let playing = (guest
                            || (state == GameState::Running && !present::paused()))
                            && !self.scripted
                            && !controlled
                            && !self.remote.open;
                        let uses_mouse = if guest {
                            Some(self.remote.mouse_mode() == 1)
                        } else {
                            super::tweaks::game_uses_mouse()
                        };
                        self.release_menu_keys(&ctx, uses_mouse != Some(false) || !playing);
                        match uses_mouse {
                            // In play a click gives the game the mouse.
                            Some(true) => {
                                if playing
                                    && focused
                                    && (response.clicked()
                                        || (guest
                                            && response.hovered()
                                            && ctx.input(|i| i.pointer.primary_pressed())))
                                {
                                    self.set_mouse_captured(&ctx, true);
                                }
                            }
                            // Menus and cutscenes: the mouse stays free and
                            // works their keys.
                            Some(false) => {
                                self.set_mouse_captured(&ctx, false);
                                if playing {
                                    self.menu_mouse(&ctx, &response);
                                }
                            }
                            None => {}
                        }
                    }
                    None if guest => {
                        ui.centered_and_justified(|ui| ui.label(tr("Waiting for video…")));
                    }
                    None if state == GameState::Idle => self.start_screen(ui),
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
                }
            });

        // Capture may have started on this very press. Sample the client
        // after the image handled it so the first button-down isn't lost.
        if guest && !self.scripted {
            super::input::feed(&ctx, focused, self.mouse_captured, true);
        }
        self.remote.send_input(focused);

        self.sync_cheats();
        // Whatever changed this frame (the settings window, the start
        // screen, the status bar) is written once it differs from the file.
        if self.settings != self.saved && !self.scripted {
            settings::save(&self.settings);
            self.saved = self.settings.clone();
        }

        if matches!(state, GameState::Preparing | GameState::Running) && !present::paused() {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }
}

//! The eframe window: shows the game's frames, or its state and log while
//! there is nothing to show yet.

use crate::x86::i18n::Msg;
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
    geometry_changed: Option<std::time::Instant>,
    /// Input comes from an automation script, not the window.
    scripted: bool,
    /// The GPU frame texture registered with egui: frame id, smooth, egui id.
    gpu_texture: Option<(u64, bool, egui::TextureId)>,
    show_settings: bool,
    panel: Option<std::sync::Arc<std::sync::Mutex<SettingsPanel>>>,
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
        (Msg::CheatGod, &GOD),
        (Msg::CheatInfiniteJump, &JUMP),
        (Msg::CheatAirNoclip, &NOCLIP),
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
        _ => tr(Msg::DisplayOff),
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

fn cheat_guide(ui: &mut egui::Ui) {
    ui.set_max_width(420.);
    ui.small(tr(Msg::CheatHint));
    for (name, help, code) in [
        (Msg::CheatGod, Msg::CheatGodHelp, "god"),
        (Msg::CheatInfiniteJump, Msg::CheatJumpHelp, "infjump"),
        (Msg::CheatAirNoclip, Msg::CheatAirHelp, "noclip"),
        (Msg::CheatGiveAll, Msg::CheatGrantHelp, "giveall"),
        (Msg::CheatWeapons, Msg::CheatWeaponsHelp, "allweapons"),
        (Msg::CheatItems, Msg::CheatItemsHelp, "allitems"),
        (Msg::CheatHeal, Msg::CheatLimitHelp, "give me life"),
    ] {
        ui.horizontal(|ui| {
            ui.strong(tr(name));
            ui.code(code);
        });
        ui.label(tr(help));
    }
    ui.small(tr(Msg::CheatPages));
}
fn cheat_menu(ui: &mut egui::Ui, enabled: bool) {
    use super::bridge::cheats;
    cheat_switches(ui);
    ui.collapsing(tr(Msg::CheatGuide), |ui| {
        egui::ScrollArea::vertical()
            .id_salt("guide")
            .max_height(165.)
            .show(ui, cheat_guide);
    });
    ui.separator();
    ui.add_enabled_ui(enabled && cheats::available(), |ui| {
        egui::ScrollArea::vertical()
            .max_height(290.0)
            .show(ui, |ui| {
                for (i, &(label, code)) in cheats::CODES.iter().enumerate() {
                    if ui
                        .selectable_label(false, tr(label))
                        .on_hover_ui(|ui| {
                            ui.code(code);
                            if let Some(help) = match label {
                                Msg::CheatGiveAll => Some(Msg::CheatGrantHelp),
                                Msg::CheatItems => Some(Msg::CheatItemsHelp),
                                Msg::CheatWeapons => Some(Msg::CheatWeaponsHelp),
                                Msg::CheatHeal | Msg::CheatAmmo => Some(Msg::CheatLimitHelp),
                                _ => None,
                            } {
                                ui.label(tr(help));
                            }
                        })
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
    hint: Msg,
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
                            tr(Msg::AudioMute)
                        } else {
                            format!("{} {}%", tr(Msg::SettingsVolume), s.volume)
                        };
                        quick_control(
                            ui,
                            volume,
                            Msg::SettingsVolume,
                            Color32::from_rgb(145, 205, 255),
                            |ui| {
                                ui.checkbox(&mut s.muted, tr(Msg::AudioMute));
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
                            tr(Msg::GameFps60)
                        } else {
                            tr(Msg::GameFps30)
                        };
                        quick_control(
                            ui,
                            fps,
                            Msg::GameFrameRate,
                            Color32::from_rgb(124, 220, 174),
                            |ui| {
                                ui.horizontal(|ui| {
                                    ui.selectable_value(&mut s.fps60, false, tr(Msg::GameFps30));
                                    ui.selectable_value(&mut s.fps60, true, tr(Msg::GameFps60));
                                });
                            },
                        );
                        quick_control(
                            ui,
                            format!("{} {}%", tr(Msg::DisplayZoom), s.zoom),
                            Msg::DisplayZoom,
                            Color32::from_rgb(255, 179, 144),
                            |ui| {
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::Slider::new(
                                            &mut s.zoom,
                                            super::bridge::camera::MIN_ZOOM
                                                ..=super::bridge::camera::MAX_ZOOM,
                                        )
                                        .suffix("%"),
                                    );
                                    if ui.small_button("100%").clicked() {
                                        s.zoom = 100;
                                    }
                                });
                            },
                        );
                        if ui.available_width() > 320.0 {
                            let label = if s.texture_filter == 0 {
                                tr(Msg::DisplayTextureFilter)
                            } else {
                                filter_label(s.texture_filter)
                            };
                            quick_control(
                                ui,
                                label,
                                Msg::DisplayTextureFilter,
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
                                Msg::DisplayInternalResolution,
                                Color32::from_rgb(193, 167, 255),
                                |ui| resolutions(ui, s),
                            );
                        }
                        let god = GOD.load(Relaxed);
                        let jump = JUMP.load(Relaxed);
                        let jump_label = if NOCLIP.load(Relaxed) {
                            Msg::CheatAirNoclip
                        } else {
                            Msg::CheatInfiniteJump
                        };
                        let cheats = match (god, jump) {
                            (true, true) => format!("{} · {}", tr(Msg::CheatGod), tr(jump_label)),
                            (true, false) => tr(Msg::CheatGod),
                            (false, true) => tr(jump_label),
                            _ => tr(Msg::CheatTitle),
                        };
                        let tint = if god || jump {
                            Color32::from_rgb(255, 202, 114)
                        } else {
                            ui.visuals().text_color()
                        };
                        quick_control(ui, cheats, Msg::CheatTitle, tint, |ui| {
                            cheat_menu(ui, running && !self.remote.controlled())
                        });
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            if ui.available_width() > 70.0 {
                                let status = match state {
                                    GameState::Idle => tr(Msg::StatusIdle),
                                    GameState::Preparing => tr(Msg::StatusPreparing),
                                    GameState::Running if present::paused() => {
                                        tr(Msg::StatusPaused)
                                    }
                                    GameState::Running
                                        if super::bridge::controller::LOCK_MODE.load(Relaxed) =>
                                    {
                                        tr(Msg::ControlsLock)
                                    }
                                    GameState::Running => tr(Msg::StatusRunning),
                                    GameState::Exited(code) => trf(Msg::StatusExited, &[code]),
                                    GameState::Failed(e) => trf(Msg::StatusFailed, &[e]),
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
        i18n::install_fonts(&cc.egui_ctx, settings.font_face.as_deref());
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
            geometry_changed: None,
            settings,
            scripted,
            gpu_texture: None,
            show_settings: false,
            panel: None,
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

#[derive(Default)]
struct SettingsPanel {
    settings: Settings,
    capture_key: Option<usize>,
    keyboard_tab: bool,
    preset_picker: super::gamepad::controls::PresetPicker,
    pick: bool,
    close: bool,
    focused: bool,
    blocked: bool,
}

impl SettingsPanel {
    fn recording(&self) -> bool {
        self.capture_key.is_some() || self.preset_picker.recording.is_some()
    }
    fn ui(&mut self, ui: &mut egui::Ui, play: bool, guest: bool) {
        let ctx = ui.ctx().clone();
        LoaderApp::window_screenshots(&ctx);
        let recording = self.recording();
        let focused = ctx.input(|i| i.focused);
        self.close |= ctx.input(|i| i.viewport().close_requested());
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let s = &mut self.settings;
                    let grid = |ui: &mut egui::Ui, id: &str, add: &mut dyn FnMut(&mut egui::Ui)| {
                        egui::Grid::new(id)
                            .num_columns(2)
                            .spacing([24.0, 8.0])
                            .min_col_width(130.0)
                            .show(ui, |ui| add(ui));
                    };

                    let controls = egui::CollapsingHeader::new(tr(Msg::ControlsTitle))
                        .default_open(true)
                        .show(ui, |ui| {
                            super::gamepad::controls::settings(
                                ui,
                                &mut s.controls,
                                &mut self.preset_picker,
                                &mut self.capture_key,
                                &mut self.keyboard_tab,
                            );
                        });
                    if controls.body_returned.is_none() {
                        self.preset_picker.recording = None;
                        self.capture_key = None;
                    }
                    ui.separator();
                    ui.heading(tr(Msg::GameTitle));
                    grid(ui, "game", &mut |ui| {
                        ui.label(tr(Msg::GameDisc));
                        ui.horizontal(|ui| {
                            let shown = s
                                .iso
                                .as_ref()
                                .map_or_else(|| tr(Msg::GameNone), |p| p.display().to_string());
                            ui.label(shown);
                            if ui.button(tr(Msg::GameChange)).clicked() {
                                self.pick = true;
                            }
                        });
                        ui.end_row();

                        ui.label(tr(Msg::GameStartup));
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut s.auto_start, true, tr(Msg::GameAutoStart));
                            ui.radio_value(&mut s.auto_start, false, tr(Msg::GameManualStart));
                        });
                        ui.end_row();

                        ui.label(tr(Msg::GameFrameRate));
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.radio_value(&mut s.fps60, false, tr(Msg::GameFps30));
                                ui.radio_value(&mut s.fps60, true, tr(Msg::GameFps60));
                            });
                            if s.fps60 {
                                ui.small(tr(Msg::GameTimingHint));
                            }
                        });
                        ui.end_row();

                        ui.label(tr(Msg::GameTextSize));
                        ui.vertical(|ui| {
                            ui.checkbox(&mut s.hd_subtitles, tr(Msg::TextHdSubtitles));
                            ui.horizontal(|ui| {
                                for (height, label) in [
                                    (13, Msg::TextOriginal),
                                    (16, Msg::TextLarge),
                                    (18, Msg::TextLarger),
                                    (20, Msg::TextLargest),
                                ] {
                                    ui.radio_value(&mut s.text_height, height, tr(label));
                                }
                            });
                            let shown = s
                                .font_face
                                .clone()
                                .unwrap_or_else(|| tr(Msg::TextOriginalFont));
                            egui::ComboBox::from_id_salt("font-face")
                                .selected_text(shown)
                                .height(400.0)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut s.font_face,
                                        None,
                                        tr(Msg::TextOriginalFont),
                                    );
                                    for face in super::fonts::installed_faces() {
                                        if ui
                                            .selectable_label(
                                                s.font_face.as_ref() == Some(face),
                                                face.as_str(),
                                            )
                                            .clicked()
                                        {
                                            s.font_face = Some(face.clone());
                                        }
                                    }
                                });
                            if s.hd_subtitles {
                                let id = egui::FontId::new(
                                    s.text_height as f32 * 1.35,
                                    egui::FontFamily::Name("subtitle".into()),
                                );
                                ui.label(egui::RichText::new(tr(Msg::TextPreview)).font(id));
                            }
                            ui.small(tr(Msg::TextFontHint));
                            let status = super::fonts::status();
                            if !status.is_empty() {
                                ui.small(status);
                            }
                        });
                        ui.end_row();

                        ui.label(tr(Msg::TextGameText));
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                if ui.button(tr(Msg::TextExportText)).clicked()
                                    && let Some(data) = super::data_dir()
                                {
                                    super::translation::export(&data);
                                }
                                if ui.button(tr(Msg::TextOpenFolder)).clicked()
                                    && let Some(data) = super::data_dir()
                                {
                                    let _ =
                                        std::process::Command::new("explorer").arg(&data).spawn();
                                }
                            });
                            ui.small(tr(Msg::TextTranslationHint));
                            let status = super::translation::status();
                            if !status.is_empty() {
                                ui.small(status);
                            }
                        });
                        ui.end_row();

                        ui.label(tr(Msg::CheatTitle));
                        ui.vertical(|ui| {
                            ui.horizontal(cheat_switches);
                            ui.collapsing(tr(Msg::CheatGuide), cheat_guide);
                        });
                        ui.end_row();

                        ui.label(tr(Msg::DisplayResolution));
                        ui.vertical(|ui| {
                            egui::ComboBox::from_id_salt("game-resolution")
                                .selected_text(s.game_resolution.map_or_else(
                                    || tr(Msg::DisplayNativeResolution),
                                    |(w, h)| format!("{w}x{h}"),
                                ))
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut s.game_resolution,
                                        None,
                                        tr(Msg::DisplayNativeResolution),
                                    );
                                    for res in settings::RESOLUTIONS {
                                        ui.selectable_value(
                                            &mut s.game_resolution,
                                            Some(res),
                                            format!("{}x{}", res.0, res.1),
                                        );
                                    }
                                });
                            ui.small(tr(Msg::DisplayResolutionHint));
                        });
                        ui.end_row();
                    });

                    ui.separator();
                    ui.heading(tr(Msg::DisplayTitle));
                    grid(ui, "display", &mut |ui| {
                        ui.label(tr(Msg::DisplayInternalResolution));
                        egui::ComboBox::from_id_salt("internal-resolution")
                            .selected_text(format!("{}×", s.render_scale))
                            .show_ui(ui, |ui| resolutions(ui, s));
                        ui.end_row();
                        ui.label("");
                        ui.small(tr(Msg::DisplayScaleHint));
                        ui.end_row();

                        ui.label(tr(Msg::DisplayDrawDistance));
                        ui.add_enabled(
                            s.controls.enabled,
                            egui::Slider::new(
                                &mut s.draw_distance,
                                100..=super::bridge::MAX_DISTANCE,
                            )
                            .step_by(5.0)
                            .suffix("%"),
                        );
                        ui.end_row();
                        ui.label("");
                        ui.small(tr(Msg::DisplayDistanceHint));
                        ui.end_row();

                        ui.label(tr(Msg::DisplayTextureFilter));
                        egui::ComboBox::from_id_salt("texture-filter")
                            .selected_text(filter_label(s.texture_filter))
                            .show_ui(ui, |ui| filters(ui, s));
                        ui.end_row();
                        ui.label(tr(Msg::DisplayScaling));
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut s.smooth, true, tr(Msg::DisplaySmooth));
                            ui.radio_value(&mut s.smooth, false, tr(Msg::DisplaySharp));
                        });
                        ui.end_row();

                        ui.label(tr(Msg::DisplayAspect));
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut s.keep_aspect, true, tr(Msg::DisplayKeep));
                            ui.radio_value(&mut s.keep_aspect, false, tr(Msg::DisplayStretch));
                        });
                        ui.end_row();

                        ui.label(tr(Msg::DisplayFpsCounter));
                        ui.checkbox(&mut s.show_fps, tr(Msg::DisplayShow));
                        ui.end_row();

                        ui.label(tr(Msg::LocaleLanguage));
                        ui.vertical(|ui| {
                            let system = trf(Msg::LocaleSystem, &[&i18n::system_locale()]);
                            let name = |language: &str| match language {
                                i18n::SYSTEM => system.clone(),
                                i18n::ENGLISH => tr(Msg::LocaleEnglish),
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
                                if ui.button(tr(Msg::LocaleCreateCustom)).clicked()
                                    && i18n::create_custom().is_some()
                                {
                                    s.language = i18n::CUSTOM.to_owned();
                                }
                                if ui.button(tr(Msg::LocaleOpenFolder)).clicked()
                                    && let Some(dir) = i18n::locales_dir()
                                {
                                    let _ = std::fs::create_dir_all(&dir);
                                    let _ = std::process::Command::new("explorer").arg(dir).spawn();
                                }
                            });
                            ui.small(tr(Msg::LocaleHint));
                            let status = i18n::status();
                            if !status.is_empty() {
                                ui.small(status);
                            }
                        });
                        ui.end_row();
                    });

                    ui.separator();
                    ui.heading(tr(Msg::SettingsSound));
                    grid(ui, "sound", &mut |ui| {
                        ui.label(tr(Msg::SettingsVolume));
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut s.muted, tr(Msg::AudioMute));
                            ui.add_enabled(
                                !s.muted,
                                egui::Slider::new(&mut s.volume, 0..=100).suffix("%"),
                            );
                        });
                        ui.end_row();
                    });

                    ui.separator();
                    ui.heading(tr(Msg::SettingsMouse));
                    ui.label(tr(Msg::SettingsCaptureHint));
                    ui.small(tr(Msg::SettingsMouseHint));
                });
        });
        let blocked = recording || self.recording() || ctx.output(|o| o.ime.is_some());
        if play && (focused || self.focused) {
            super::input::feed(&ctx, focused && !blocked && !self.close, false, guest);
        }
        if focused != self.focused
            || blocked != self.blocked
            || self.close
            || self.pick
            || recording
            || ctx.input(|i| !i.events.is_empty())
        {
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
        self.focused = focused;
        self.blocked = blocked;
    }
}

impl LoaderApp {
    fn receive_settings(&mut self) {
        let Some(panel) = &self.panel else {
            return;
        };
        let (close, pick) = {
            let mut panel = panel.lock().unwrap();
            if panel.settings != self.settings {
                self.settings.clone_from(&panel.settings);
            }
            (panel.close, std::mem::take(&mut panel.pick))
        };
        if close {
            self.show_settings = false;
            self.panel = None;
        }
        if pick && let Some(iso) = self.pick_iso() {
            self.open(iso);
        }
    }

    fn settings_window(&mut self, ctx: &egui::Context, play: bool, guest: bool) -> (bool, bool) {
        if !self.show_settings {
            self.panel = None;
            return (false, false);
        }
        let id = egui::ViewportId::from_hash_of("pmre-settings");
        let panel = self
            .panel
            .get_or_insert_with(|| {
                std::sync::Arc::new(std::sync::Mutex::new(SettingsPanel::default()))
            })
            .clone();
        let state = {
            let mut p = panel.lock().unwrap();
            if p.settings != self.settings {
                p.settings.clone_from(&self.settings);
                ctx.request_repaint_of(id);
            }
            (p.focused, p.blocked)
        };
        let mut builder = egui::ViewportBuilder::default()
            .with_title(tr(Msg::ToolbarSettings))
            .with_inner_size([580., 740.])
            .with_min_inner_size([440., 360.]);
        if super::window::QUIET_DIALOGS.load(Relaxed) {
            builder = builder
                .with_position([-32000., -32000.])
                .with_active(false)
                .with_taskbar(false);
        }
        ctx.show_viewport_deferred(id, builder, move |ui, _| {
            panel.lock().unwrap().ui(ui, play, guest)
        });
        state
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
            .set_title(tr(Msg::StartPickerTitle))
            .add_filter(tr(Msg::StartIsoFilter), &["iso", "ISO"])
            .add_filter(tr(Msg::StartAllFiles), &["*"]);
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
    fn relaunch(&mut self, iso: Option<&std::path::Path>) {
        self.sync_cheats();
        settings::save(&self.settings);
        let window = self.settings.window.normal.map(|r| r.map(|v| v as f32));
        if let Err(e) = super::relaunch(iso, window) {
            self.error = Some(trf(Msg::StartRestartError, &[&e]));
        }
    }

    /// Asks before ending the running game.
    fn confirm_window(&mut self, ctx: &egui::Context) {
        let Some(confirm) = &self.confirm else {
            return;
        };
        let question = match confirm {
            Confirm::Reset => tr(Msg::DialogRestart),
            Confirm::Stop => tr(Msg::DialogStop),
            Confirm::Open(_) => tr(Msg::DialogReplace),
        };
        let mut answer = None;
        egui::Window::new(tr(Msg::DialogConfirm))
            .id(egui::Id::unique("confirm-window"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(question);
                ui.small(tr(Msg::DialogLoseProgress));
                ui.horizontal(|ui| {
                    if ui.button(tr(Msg::DialogOk)).clicked() {
                        answer = Some(true);
                    }
                    if ui.button(tr(Msg::DialogCancel)).clicked() {
                        answer = Some(false);
                    }
                });
            });
        match answer {
            Some(true) => match self.confirm.take() {
                Some(Confirm::Reset) => {
                    let iso = super::current_iso().or_else(|| self.settings.iso.clone());
                    self.relaunch(iso.as_deref());
                }
                Some(Confirm::Stop) => self.relaunch(None),
                Some(Confirm::Open(iso)) => self.relaunch(Some(&iso)),
                None => {}
            },
            Some(false) => self.confirm = None,
            None => {}
        }
    }

    /// Play/Pause/Reset/Stop and the disc image, left of the status.
    fn controls(&mut self, ui: &mut egui::Ui, state: &GameState) {
        if ui.button(tr(Msg::ToolbarOpenIso)).clicked()
            && let Some(iso) = self.pick_iso()
        {
            self.open(iso);
        }
        if !super::started() {
            let iso = self.settings.iso.clone();
            if ui
                .add_enabled(iso.is_some(), egui::Button::new(tr(Msg::ToolbarPlay)))
                .clicked()
                && let Some(iso) = iso
            {
                super::launch(iso);
            }
            return;
        }
        let running = *state == GameState::Running;
        let paused = present::paused();
        let label = if paused {
            tr(Msg::ToolbarResume)
        } else {
            tr(Msg::ToolbarPause)
        };
        if ui.add_enabled(running, egui::Button::new(label)).clicked() {
            present::set_paused(!paused);
        }
        if ui.button(tr(Msg::ToolbarReset)).clicked() {
            self.confirm = Some(Confirm::Reset);
        }
        if ui.button(tr(Msg::ToolbarStop)).clicked() {
            self.confirm = Some(Confirm::Stop);
        }
    }

    /// Shown before a game starts: the chosen image and how to start it.
    fn start_screen(&mut self, ui: &mut egui::Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() / 3.0);
            ui.heading(egui::RichText::new(tr(Msg::StartTitle)).color(egui::Color32::WHITE));
            ui.add_space(12.0);
            match &self.settings.iso {
                Some(iso) => ui.label(trf(Msg::StartDiscPath, &[&iso.display()])),
                None => ui.label(tr(Msg::StartDiscHint)),
            };
            ui.add_space(12.0);
            if let Some(iso) = self.settings.iso.clone()
                && ui
                    .add(egui::Button::new(tr(Msg::ToolbarPlay)).min_size(egui::vec2(160.0, 32.0)))
                    .clicked()
            {
                super::launch(iso);
            }
            ui.add_space(6.0);
            if ui
                .add(egui::Button::new(tr(Msg::StartChooseIso)).min_size(egui::vec2(160.0, 24.0)))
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
    fn window_screenshots(ctx: &egui::Context) {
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
        self.receive_settings();
        if !self.scripted
            && !super::window::QUIET_DIALOGS.load(std::sync::atomic::Ordering::Relaxed)
        {
            let previous = self.settings.window;
            ctx.input(|i| self.settings.window.update(i.viewport()));
            if previous != self.settings.window {
                self.geometry_changed = Some(std::time::Instant::now());
            }
        }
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
        if !self.show_settings {
            Self::window_screenshots(&ctx);
        } else if self.scripted {
            ctx.request_repaint_of(egui::ViewportId::from_hash_of("pmre-settings"));
        }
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
                    ui.menu_button(tr(Msg::DisplayScaling), |ui| {
                        ui.radio_value(&mut self.settings.smooth, true, tr(Msg::DisplaySmooth));
                        ui.radio_value(&mut self.settings.smooth, false, tr(Msg::DisplaySharp));
                        ui.separator();
                        ui.label(tr(Msg::DisplayAspect));
                        ui.radio_value(&mut self.settings.keep_aspect, true, tr(Msg::DisplayKeep));
                        ui.radio_value(
                            &mut self.settings.keep_aspect,
                            false,
                            tr(Msg::DisplayStretch),
                        );
                    });
                    if self.mouse_captured {
                        ui.label(tr(Msg::StatusCaptured));
                    } else if self.remote.mouse_mode() == 1 {
                        ui.label(tr(Msg::SettingsCaptureHint));
                    }
                    return;
                }
                self.controls(ui, &state);
                if self.mouse_captured {
                    ui.separator();
                    ui.label(tr(Msg::StatusCaptured));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.toggle_value(&mut self.show_settings, tr(Msg::ToolbarSettings));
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
        self.confirm_window(&ctx);
        self.sync_cheats();
        let allow = !self.remote.open && !controlled && self.confirm.is_none();
        let (panel_focus, blocked) = self.settings_window(&ctx, allow && !self.scripted, guest);
        let game_focus = (focused || panel_focus) && allow && !blocked;
        let mouse_focus =
            focused && game_focus && !ctx.input(|i| i.modifiers.ctrl && i.modifiers.alt);
        self.update_mouse_capture(&ctx, mouse_focus);
        // Sample before the image can capture the mouse. The first click
        // belongs to the window, for both local play and remote clients.
        if !self.scripted && !controlled && (focused || !panel_focus || !game_focus) {
            super::input::feed(&ctx, focused && game_focus, self.mouse_captured, guest);
        }
        super::gamepad::controls::configure(self.settings.controls);
        super::gamepad::set_active(game_focus && !self.scripted && !guest);
        super::input::poll_pad();
        super::bridge::camera::set_zoom(self.settings.zoom);
        super::bridge::set_draw_distance(self.settings.draw_distance);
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
                        if !guest && super::tweaks::menu_pointer_origin().is_none() {
                            let rect = egui::Rect::from_center_size(response.rect.center(), shown);
                            if state == GameState::Running && !present::paused() {
                                super::bridge::camera::paint(&ui.painter_at(rect), rect);
                            }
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
                        self.release_menu_keys(
                            &ctx,
                            uses_mouse != Some(false) || !playing || !mouse_focus,
                        );
                        match uses_mouse {
                            // In play a click gives the game the mouse.
                            Some(true) => {
                                if playing && mouse_focus && response.clicked() {
                                    self.set_mouse_captured(&ctx, true);
                                }
                            }
                            // Menus and cutscenes: the mouse stays free and
                            // works their keys.
                            Some(false) => {
                                self.set_mouse_captured(&ctx, false);
                                if playing && mouse_focus {
                                    self.menu_mouse(&ctx, &response);
                                }
                            }
                            None => {}
                        }
                    }
                    None if guest => {
                        ui.centered_and_justified(|ui| ui.label(tr(Msg::RemoteWaitingVideo)));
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

        self.remote.send_input(game_focus);

        // egui activates new fonts on the next pass. Refresh after painting
        // so all cached subtitle layouts switch at the same time.
        if self.settings.font_face != self.saved.font_face {
            i18n::change_subtitle_face(&ctx, self.settings.font_face.as_deref());
            if self.scripted {
                self.saved.font_face.clone_from(&self.settings.font_face);
            }
        }
        // Whatever changed this frame (the settings window, the start
        // screen, the status bar) is written once it differs from the file.
        if self.settings != self.saved && !self.scripted {
            let delay = self
                .geometry_changed
                .map_or(std::time::Duration::ZERO, |t| {
                    std::time::Duration::from_millis(250).saturating_sub(t.elapsed())
                });
            if delay.is_zero() || ctx.input(|i| i.viewport().close_requested()) {
                settings::save(&self.settings);
                self.saved = self.settings.clone();
                self.geometry_changed = None;
            } else {
                ctx.request_repaint_after(delay);
            }
        }

        if matches!(state, GameState::Preparing | GameState::Running) && !present::paused() {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }
}

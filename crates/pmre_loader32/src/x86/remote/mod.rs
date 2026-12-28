//! Single guest remote play. The host runs the game. A guest needs no disc.
mod addresses;
mod audio;
mod channel;
mod probe;
mod session;
#[cfg(feature = "remote-smoke")]
pub(crate) mod smoke;
mod video;

use std::io;
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::sync::{Arc, atomic::Ordering::Relaxed};
use std::thread::JoinHandle;
use std::time::Duration;

use super::i18n::tr;
use super::{gamepad, input, present::GameState, tweaks, window};
use eframe::egui;
use session::{Controls, Shared};

struct Session {
    host: bool,
    shared: Arc<Shared>,
    worker: JoinHandle<io::Result<()>>,
    connected: bool,
    last_frame: Option<Arc<egui::ColorImage>>,
    pointer: Option<([f32; 2], bool)>,
    last_target: Option<(i32, i32)>,
    pressed: bool,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Mode {
    Client,
    Host,
}

pub struct Remote {
    pub open: bool,
    mode: Mode,
    probe: probe::Probe,
    addresses: addresses::Candidates,
    ip: String,
    port: u16,
    key: String,
    session: Option<Session>,
    error: Option<String>,
}

impl Default for Remote {
    fn default() -> Self {
        Self {
            open: false,
            mode: Mode::Client,
            probe: probe::Probe::default(),
            addresses: addresses::Candidates::default(),
            ip: String::new(),
            port: 48622,
            key: String::new(),
            session: None,
            error: None,
        }
    }
}

fn parse_key(text: &str) -> io::Result<[u8; 32]> {
    let key = text.trim();
    if key.len() != 64 || !key.is_ascii() {
        return Err(io::Error::other(tr("Invalid session key")));
    }
    let mut bytes = [0; 32];
    for (byte, pair) in bytes.iter_mut().zip(key.as_bytes().as_chunks::<2>().0) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16)
            .map_err(|_| io::Error::other(tr("Invalid session key")))?;
    }
    Ok(bytes)
}

impl Remote {
    pub fn guest(&self) -> bool {
        self.session.as_ref().is_some_and(|s| !s.host)
    }

    pub fn controlled(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| s.host && s.shared.peer.lock().unwrap().is_some())
    }

    pub fn mouse_mode(&self) -> u8 {
        self.session
            .as_ref()
            .map_or(0, |s| s.shared.mouse.load(Relaxed))
    }

    pub fn menu_pointer(&mut self, response: &egui::Response) {
        if let Some(s) = &mut self.session
            && let Some(pos) = response.hover_pos()
        {
            let rect = response.rect;
            s.pointer = Some((
                [
                    egui::remap_clamp(pos.x, rect.left()..=rect.right(), 0.0..=1.0),
                    egui::remap_clamp(pos.y, rect.top()..=rect.bottom(), 0.0..=1.0),
                ],
                response.ctx.input(|i| i.pointer.primary_down()) || response.clicked(),
            ));
        }
    }

    pub fn send_input(&mut self, focused: bool) {
        if let Some(s) = &mut self.session
            && !s.host
        {
            s.shared
                .enqueue(Controls::current(s.pointer.take(), focused));
        }
    }

    fn address(&self) -> Option<SocketAddr> {
        let ip = self.ip.trim().parse::<std::net::Ipv4Addr>().ok()?;
        if ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast() {
            return None;
        }
        Some(SocketAddr::new(IpAddr::V4(ip), self.port))
    }

    fn start(&mut self) -> io::Result<()> {
        let host = self.mode == Mode::Host;
        let address = if host {
            SocketAddr::from(([0; 4], self.port))
        } else {
            self.address()
                .ok_or_else(|| io::Error::other(tr("Enter a valid host IP")))?
        };
        let key = if host {
            let mut key = [0; 32];
            getrandom::fill(&mut key).map_err(io::Error::other)?;
            self.key = key.iter().map(|b| format!("{b:02x}")).collect();
            key
        } else {
            parse_key(&self.key)?
        };
        let listener = host.then(|| TcpListener::bind(address)).transpose()?;
        self.connect(address, key, listener)
    }

    fn connect(
        &mut self,
        address: SocketAddr,
        key: [u8; 32],
        listener: Option<TcpListener>,
    ) -> io::Result<()> {
        let host = listener.is_some();
        let shared = Arc::new(Shared::default());
        let worker = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("remote".into())
                .spawn(move || shared.run(address, key, listener))?
        };
        self.session = Some(Session {
            connected: false,
            last_frame: None,
            pointer: None,
            last_target: None,
            pressed: false,
            host,
            shared,
            worker,
        });
        self.error = None;
        self.probe = probe::Probe::default();
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(mut s) = self.session.take() {
            s.pointer_button(false);
            s.shared.stop();
            input::disconnect_remote();
            gamepad::set_remote(None);
            if s.host || s.connected {
                self.key.clear();
            }
            if s.worker.is_finished() {
                self.error = s
                    .worker
                    .join()
                    .unwrap_or_else(|_| Err(io::Error::other("Remote worker stopped")))
                    .err()
                    .map(|e| e.to_string());
                self.open = true;
            }
        }
    }

    pub fn poll(&mut self, ctx: &egui::Context, state: &GameState) {
        let Some(s) = &mut self.session else { return };
        if s.worker.is_finished()
            || (s.host && matches!(state, GameState::Exited(_) | GameState::Failed(_)))
        {
            self.stop();
            return;
        }
        if !s.connected && s.shared.peer.lock().unwrap().is_some() {
            s.connected = true;
            self.open = false;
        }
        if s.host && s.connected {
            // DirectInput during play, absolute window messages in menus,
            // key shortcuts in cutscenes.
            let origin = tweaks::menu_pointer_origin();
            let relative = origin.is_none() && tweaks::game_uses_mouse().unwrap_or(true);
            s.shared.mouse.store(
                if relative {
                    1
                } else if origin.is_some() {
                    2
                } else {
                    0
                },
                Relaxed,
            );
            // Keep the queue allocation, but bound work per UI update.
            for _ in 0..16 {
                let Some(controls) = s.shared.pop_input() else {
                    break;
                };
                if let (Some(origin), Some((pos, down))) = (origin, controls.pointer) {
                    let axis = |value: f32, start: i32, size: i32| {
                        let extent = start.saturating_mul(2).saturating_add(size);
                        let pixel = (value.clamp(0., 1.) * extent as f32) as i32;
                        pixel.clamp(start, start.saturating_add(size).saturating_sub(1))
                    };
                    let (w, h) = tweaks::MENU_SIZE;
                    let target = (axis(pos[0], origin.0, w), axis(pos[1], origin.1, h));
                    if s.last_target != Some(target) {
                        window::menu_point_to(origin, target);
                        s.last_target = Some(target);
                    }
                    s.pointer_button(down);
                } else {
                    s.last_target = None;
                    s.pointer_button(false);
                }
                controls.apply();
            }
        }
        ctx.request_repaint_after(Duration::from_millis(if s.host { 100 } else { 16 }));
    }

    /// Keep the last frame for filter changes while the host is paused.
    pub fn guest_frame(&mut self, filter_changed: bool) -> Option<Arc<egui::ColorImage>> {
        let s = self.session.as_mut()?;
        if let Some(image) = s.shared.frame.lock().unwrap().take() {
            s.last_frame = Some(Arc::new(image));
        } else if !filter_changed {
            return None;
        }
        s.last_frame.clone()
    }

    pub fn button(&mut self, ui: &mut egui::Ui) {
        let label = if self.session.is_some() {
            "● Remote"
        } else {
            "Remote"
        };
        if ui.toggle_value(&mut self.open, tr(label)).clicked() {
            self.probe = probe::Probe::default();
            if self.open && self.mode == Mode::Host {
                self.addresses.refresh();
            }
        }
    }

    pub fn window(&mut self, ctx: &egui::Context, state: &GameState) {
        let mut open = self.open;
        egui::Window::new(tr("Remote Desktop"))
            .open(&mut open)
            .resizable(false)
            .show(ctx, |ui| {
                let old = self.mode;
                ui.add_enabled_ui(self.session.is_none(), |ui| {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.mode, Mode::Client, tr("Client"));
                        ui.selectable_value(&mut self.mode, Mode::Host, tr("Host"));
                    });
                });
                if old != self.mode {
                    if self.mode == Mode::Host {
                        self.addresses.refresh();
                    }
                    self.error = None;
                    self.probe = probe::Probe::default();
                    self.key.clear();
                }
                ui.separator();
                if self.mode == Mode::Host {
                    self.addresses.show(ui);
                    ui.separator();
                }
                if let Some(s) = &self.session {
                    if let Some(peer) = *s.shared.peer.lock().unwrap() {
                        ui.label(format!("{} {peer}", tr("Connected")));
                        if s.shared.audio.failed.load(Relaxed) {
                            ui.label(tr("Remote audio unavailable"));
                        }
                        if !s.host {
                            let mut muted = s.shared.audio.muted.load(Relaxed);
                            if ui.checkbox(&mut muted, tr("Mute")).changed() {
                                s.shared.audio.muted.store(muted, Relaxed);
                            }
                        }
                    } else if s.host {
                        let label = if *state == GameState::Running {
                            tr("Waiting for guest")
                        } else {
                            tr("Waiting for game")
                        };
                        ui.label(format!("{label}  TCP {}", self.port));
                        ui.label(tr(
                            "Share your IP and key privately. The guest can control the game.",
                        ));
                        if ui.button(tr("Copy session key")).clicked() {
                            ctx.copy_text(self.key.clone());
                        }
                    } else {
                        ui.label(tr("Connecting…"));
                    }
                    if ui.button(tr("Disconnect")).clicked() {
                        self.stop();
                    }
                    return;
                }
                let host = self.mode == Mode::Host;
                if host {
                    if *state != GameState::Running {
                        ui.label(tr("Start the game to accept a client."));
                    }
                    ui.label(tr(
                        "Share your IP and key privately. The guest can control the game.",
                    ));
                } else {
                    if *state == GameState::Running {
                        ui.label(tr("Your local game will pause while connected."));
                    }
                    ui.horizontal(|ui| {
                        ui.label(tr("Host IP"));
                        if ui
                            .add(egui::TextEdit::singleline(&mut self.ip).hint_text("192.168.1.10"))
                            .changed()
                        {
                            self.error = None;
                        }
                    });
                }
                ui.horizontal(|ui| {
                    ui.label(tr("TCP port"));
                    if ui
                        .add(egui::DragValue::new(&mut self.port).range(1..=65535))
                        .changed()
                    {
                        self.error = None;
                    }
                });
                let enabled = if host {
                    !matches!(state, GameState::Failed(_) | GameState::Exited(_))
                } else {
                    let ready = self.probe.show(ui, self.address());
                    ui.horizontal(|ui| {
                        ui.label(tr("Session key"));
                        if ui
                            .add(egui::TextEdit::singleline(&mut self.key).password(true))
                            .changed()
                        {
                            self.error = None;
                        }
                    });
                    ready && !self.key.trim().is_empty()
                };
                let action = if host {
                    tr("Host game")
                } else {
                    tr("Join game")
                };
                if ui.add_enabled(enabled, egui::Button::new(action)).clicked()
                    && let Err(e) = self.start()
                {
                    self.error = Some(e.to_string());
                }
                if let Some(error) = &self.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
            });
        self.open = open;
    }
}

impl Session {
    fn pointer_button(&mut self, down: bool) {
        if self.pressed == down {
            return;
        }
        self.pressed = down;
        let (x, y) = tweaks::MENU_CURSOR_HOME;
        if down {
            window::post_mouse(window::WM_LBUTTONDOWN, window::MK_LBUTTON, x, y);
        } else {
            window::post_mouse(window::WM_LBUTTONUP, 0, x, y);
        }
    }
}

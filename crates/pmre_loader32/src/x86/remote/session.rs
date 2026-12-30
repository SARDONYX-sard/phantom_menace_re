use crate::x86::i18n::Msg;
use std::collections::VecDeque;
use std::io;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};
use std::thread;
use std::time::{Duration, Instant};

use super::super::{gamepad, input, present};
use super::{
    audio::Audio,
    channel::Channel,
    probe::{self, Status},
    video,
};
use eframe::egui;

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Controls {
    keys: input::HeldKeys,
    motion: [i32; 3],
    buttons: [bool; 8],
    pad: gamepad::Pad,
    pub pointer: Option<([f32; 2], bool)>,
}

impl Controls {
    pub fn current(pointer: Option<([f32; 2], bool)>, focused: bool) -> Self {
        let (keys, motion, buttons) = input::client_snapshot();
        Self {
            keys,
            motion,
            buttons,
            pad: gamepad::snapshot(focused),
            pointer,
        }
    }

    pub fn apply(self) {
        input::remote(&self.keys, self.buttons, self.motion);
        gamepad::set_remote(Some(self.pad));
    }
}

#[derive(Default)]
pub(super) struct Shared {
    pub peer: Mutex<Option<SocketAddr>>,
    pub frame: Mutex<Option<egui::ColorImage>>,
    pub mouse: AtomicU8,
    pub audio: Audio,
    controls: Mutex<VecDeque<Controls>>,
    stop: AtomicBool,
    socket: Mutex<Option<TcpStream>>,
}

impl Shared {
    pub fn stop(&self) {
        self.stop.store(true, Relaxed);
        if let Some(socket) = &*self.socket.lock().unwrap() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    fn authenticate(&self, socket: TcpStream, key: &[u8; 32], host: bool) -> io::Result<Channel> {
        *self.socket.lock().unwrap() = Some(socket.try_clone()?);
        let result = Channel::open(socket, key, host);
        if result.is_err() {
            self.socket.lock().unwrap().take();
        }
        result
    }

    pub fn run(
        &self,
        address: SocketAddr,
        key: [u8; 32],
        listener: Option<TcpListener>,
    ) -> io::Result<()> {
        let host = listener.is_some();
        let channel = if let Some(listener) = &listener {
            listener.set_nonblocking(true)?;
            loop {
                if self.stop.load(Relaxed) {
                    return Ok(());
                }
                let status = if present::state() == present::GameState::Running {
                    Status::Ready
                } else {
                    Status::Preparing
                };
                if let Some(socket) = probe::accept(listener, status)?
                    && let Ok(channel) = self.authenticate(socket, &key, true)
                {
                    break channel;
                }
            }
        } else {
            self.authenticate(probe::join(address)?, &key, false)
                .map_err(|_| io::Error::other(super::tr(Msg::RemoteAuthFailed)))?
        };
        if self.stop.load(Relaxed) {
            return Ok(());
        }
        *self.peer.lock().unwrap() = Some(channel.socket.peer_addr()?);
        present::wake_window();
        thread::scope(|scope| {
            if let Some(listener) = &listener {
                scope.spawn(|| {
                    while !self.stop.load(Relaxed) {
                        if probe::accept(listener, Status::Busy).is_err() {
                            break;
                        }
                    }
                });
            }
            if !cfg!(test) && !(cfg!(feature = "remote-smoke") && address.ip().is_loopback()) {
                scope.spawn(|| self.audio.run(host, &self.stop));
            }
            let reader = scope.spawn(|| {
                let result = self.read(&channel, host);
                self.stop();
                result
            });
            let result = if host {
                self.stream(&channel)
            } else {
                self.send_input(&channel)
            };
            self.stop();
            result.and(reader.join().unwrap())
        })
    }

    fn send_input(&self, channel: &Channel) -> io::Result<()> {
        let mut beat = Instant::now();
        let mut data = Vec::with_capacity(256);
        while !self.stop.load(Relaxed) {
            let next = self.pop_input();
            if let Some(input) = next {
                data.clear();
                serde_json::to_writer(&mut data, &input)?;
                channel.send(&data)?;
                beat = Instant::now();
            } else if beat.elapsed() >= Duration::from_millis(250) {
                channel.send(&[])?;
                beat = Instant::now();
            } else {
                thread::sleep(Duration::from_millis(2));
            }
        }
        Ok(())
    }

    // Media records carry mouse mode, audio status, PCM byte count, PCM and optional JPEG.
    fn stream(&self, channel: &Channel) -> io::Result<()> {
        let mut last = None;
        let mut data = Vec::new();
        let mut encoder = video::Encoder::default();
        while !self.stop.load(Relaxed) {
            let start = Instant::now();
            let serial = present::frame_serial();
            data.clear();
            data.extend_from_slice(&[
                self.mouse.load(Relaxed),
                u8::from(self.audio.failed.load(Relaxed)),
                0,
                0,
            ]);
            self.audio.append_to(&mut data);
            let pcm_len = data.len().saturating_sub(4) as u16;
            data[2..4].copy_from_slice(&pcm_len.to_be_bytes());
            if last != Some(serial) {
                let start = data.len();
                encoder.capture(&mut data)?;
                if data.len() != start {
                    last = Some(serial);
                }
            }
            channel.send(&data)?;
            thread::sleep(Duration::from_millis(33).saturating_sub(start.elapsed()));
        }
        Ok(())
    }

    fn read(&self, channel: &Channel, host: bool) -> io::Result<()> {
        let mut data = Vec::new();
        while !self.stop.load(Relaxed) {
            if host {
                channel.receive_into(2048, &mut data)?;
                if data.is_empty() {
                    continue;
                }
                let input = serde_json::from_slice(&data)?;
                self.enqueue(input);
            } else {
                channel.receive_into(4 << 20, &mut data)?;
                let [mouse, failed, hi, lo, rest @ ..] = data.as_slice() else {
                    return Err(io::Error::other("Missing media header"));
                };
                self.mouse.store(*mouse, Relaxed);
                if *failed != 0 {
                    self.audio.failed.store(true, Relaxed);
                }
                let n = usize::from(u16::from_be_bytes([*hi, *lo]));
                if n > rest.len() || !n.is_multiple_of(4) {
                    return Err(io::Error::other("Invalid audio"));
                }
                self.audio.push(&rest[..n]);
                if n == rest.len() {
                    continue;
                }
                *self.frame.lock().unwrap() = Some(video::decode(&rest[n..])?);
            }
            present::wake_window();
        }
        Ok(())
    }

    pub fn pop_input(&self) -> Option<Controls> {
        self.controls.lock().unwrap().pop_front()
    }

    pub fn enqueue(&self, mut input: Controls) {
        let mut queue = self.controls.lock().unwrap();
        if queue.len() >= 16 {
            // Positions and buttons are snapshots but relative deltas must
            // survive backpressure. Carry them into the next packet.
            if let Some(old) = queue.pop_front() {
                let next = queue.front_mut().unwrap_or(&mut input);
                for (axis, delta) in next.motion.iter_mut().zip(old.motion) {
                    *axis = axis.saturating_add(delta);
                }
            }
        }
        queue.push_back(input);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_media_and_input() {
        // Exercise the actual send and receive loops without an audio device.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host = Shared::default();
        let guest = Shared::default();
        present::set_state(present::GameState::Running);
        present::publish(present::Frame {
            width: 64,
            height: 48,
            rgba: vec![255; 64 * 48 * 4],
        });
        host.audio.push(&[1, 2, 3, 4]);
        host.mouse.store(2, Relaxed);
        // Drive the same egui -> client -> encrypted stream -> DirectInput path
        // that the guest uses. Some desktops never send raw MouseMoved events.
        let ctx = egui::Context::default();
        let feed = |events, capture| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ui| input::feed(ui.ctx(), capture, capture, true))
                .textures_delta
                .clear();
        };
        use egui::{Event, pos2, vec2};
        feed(vec![Event::PointerMoved(pos2(10., 20.))], true);
        let _ = input::client_snapshot();
        feed(
            vec![
                Event::PointerMoved(pos2(12., 19.)),
                Event::PointerButton {
                    pos: pos2(12., 19.),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            true,
        );
        let mut controls = Controls::current(Some(([0.5, 0.25], true)), true);
        controls.keys.push(28);
        guest.enqueue(controls);
        feed(
            vec![
                Event::PointerMoved(pos2(14., 24.)),
                Event::MouseMoved(vec2(-7., 3.)),
            ],
            true,
        );
        guest.enqueue(Controls::current(None, true));
        feed(vec![], false);
        guest.enqueue(Controls::current(None, false));
        // Short clicks must appear in at least one snapshot.
        feed(
            [true, false]
                .map(|pressed| Event::PointerButton {
                    pos: pos2(14., 24.),
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                })
                .into(),
            true,
        );
        guest.enqueue(Controls::current(None, true));
        guest.enqueue(Controls::current(None, true));
        thread::scope(|scope| {
            scope.spawn(|| host.run(addr, [9; 32], Some(listener)));
            scope.spawn(|| guest.run(addr, [9; 32], None));
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(3) {
                if guest.frame.lock().unwrap().is_some() && host.controls.lock().unwrap().len() == 5
                {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            host.stop();
            guest.stop();
        });
        present::set_state(present::GameState::Idle);
        assert_eq!(*guest.peer.lock().unwrap(), Some(addr));
        let input = host.controls.lock().unwrap().pop_front().unwrap();
        assert_eq!(input.keys.as_slice(), [28]);
        assert_eq!(input.motion, [2, -1, 0]);
        assert_eq!(input.pointer, Some(([0.5, 0.25], true)));
        input.apply();
        let (motion, buttons) = input::take_mouse_state();
        assert_eq!(motion, [2, -1, 0]);
        assert!(buttons[0]);
        host.pop_input().unwrap().apply();
        assert_eq!(input::take_mouse_state().0, [-7, 3, 0]);
        host.pop_input().unwrap().apply();
        assert_eq!(input::take_mouse_state(), ([0; 3], [false; 8]));
        host.pop_input().unwrap().apply();
        host.pop_input().unwrap().apply();
        // The host received both edges before the game polled.
        assert!(input::take_mouse_state().1[1]);
        assert!(!input::take_mouse_state().1[1]);
        gamepad::set_remote(None);
        // Saturating the queue should retain all relative displacement.
        for _ in 0..20 {
            let mut controls = Controls::current(None, true);
            controls.motion = [2, 0, 0];
            guest.enqueue(controls);
        }
        assert_eq!(
            std::iter::from_fn(|| guest.pop_input())
                .map(|c| c.motion[0])
                .sum::<i32>(),
            40
        );
        assert_eq!(guest.mouse.load(Relaxed), 2);
        let mut pcm = Vec::new();
        guest.audio.append_to(&mut pcm);
        assert_eq!(pcm, [1, 2, 3, 4]);
        assert_eq!(
            guest.frame.lock().unwrap().take().unwrap().resolution(),
            [64, 48]
        );
    }
}

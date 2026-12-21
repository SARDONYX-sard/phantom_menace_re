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
    keys: Vec<u8>,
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
    pub controls: Mutex<VecDeque<Controls>>,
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
                .map_err(|_| {
                    io::Error::other(super::tr("Authentication failed. Check the session key."))
                })?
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
            if !cfg!(test) {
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
        while !self.stop.load(Relaxed) {
            let next = self.controls.lock().unwrap().pop_front();
            if let Some(input) = next {
                channel.send(&serde_json::to_vec(&input)?)?;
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
        while !self.stop.load(Relaxed) {
            let start = Instant::now();
            let serial = present::frame_serial();
            let mut data = vec![
                self.mouse.load(Relaxed),
                u8::from(self.audio.failed.load(Relaxed)),
            ];
            let pcm = self.audio.take();
            data.extend_from_slice(&(pcm.len() as u16).to_be_bytes());
            data.extend_from_slice(&pcm);
            if last != Some(serial) {
                let jpeg = video::capture()?;
                if !jpeg.is_empty() {
                    data.extend_from_slice(&jpeg);
                    last = Some(serial);
                }
            }
            channel.send(&data)?;
            thread::sleep(Duration::from_millis(33).saturating_sub(start.elapsed()));
        }
        Ok(())
    }

    fn read(&self, channel: &Channel, host: bool) -> io::Result<()> {
        while !self.stop.load(Relaxed) {
            if host {
                let data = channel.receive(2048)?;
                if data.is_empty() {
                    continue;
                }
                let input = serde_json::from_slice(&data)?;
                self.enqueue(input);
            } else {
                let data = channel.receive(4 << 20)?;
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

    pub fn enqueue(&self, input: Controls) {
        let mut queue = self.controls.lock().unwrap();
        if queue.len() >= 16 {
            queue.pop_front();
        }
        queue.push_back(input);
    }
}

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
    let mut controls = Controls::current(Some(([0.5, 0.25], true)), true);
    controls.keys = vec![28];
    controls.motion = [2, -1, 0];
    guest.enqueue(controls);
    thread::scope(|scope| {
        scope.spawn(|| host.run(addr, [9; 32], Some(listener)));
        scope.spawn(|| guest.run(addr, [9; 32], None));
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            if guest.frame.lock().unwrap().is_some() && !host.controls.lock().unwrap().is_empty() {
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
    assert_eq!(input.keys, [28]);
    assert_eq!(input.motion, [2, -1, 0]);
    assert_eq!(input.pointer, Some(([0.5, 0.25], true)));
    assert_eq!(guest.mouse.load(Relaxed), 2);
    assert_eq!(guest.audio.take(), [1, 2, 3, 4]);
    assert_eq!(
        guest.frame.lock().unwrap().take().unwrap().resolution(),
        [64, 48]
    );
}

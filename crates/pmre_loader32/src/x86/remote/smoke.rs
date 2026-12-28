//! Opt-in scripted exercise with a separate guest process on localhost.
use super::super::log::log;
use super::{Controls, Remote, Shared, input, tweaks};
use eframe::egui;
use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener},
    process::{Command, Stdio},
    sync::{Once, atomic::Ordering::Relaxed},
    thread,
    time::{Duration, Instant},
};

impl Remote {
    pub fn smoke_test(&mut self) {
        static START: Once = Once::new();
        if !START.is_completed() && tweaks::game_clock().is_some_and(|t| t >= 80.) {
            START.call_once(|| {
                if let Err(e) = self.launch_guest() {
                    log!("loopback: {e}");
                }
            });
        }
    }

    fn launch_guest(&mut self) -> io::Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let mut key = [0; 32];
        getrandom::fill(&mut key).map_err(io::Error::other)?;
        self.connect(addr, key, Some(listener))?;
        let mut child = Command::new(std::env::current_exe()?)
            .arg("--loopback-guest")
            .env_remove("PMRE_ENGINE_PIPE")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        log!("loopback: started guest {}", child.id());
        let mut pipe = child.stdin.take().unwrap();
        thread::spawn(move || log!("loopback: guest exit {:?}", child.wait()));
        pipe.write_all(&addr.port().to_le_bytes())?;
        pipe.write_all(&key)
    }
}

pub fn guest() -> io::Result<()> {
    let mut port = [0; 2];
    let mut key = [0; 32];
    io::stdin().read_exact(&mut port)?;
    io::stdin().read_exact(&mut key)?;
    let address = SocketAddr::from(([127, 0, 0, 1], u16::from_le_bytes(port)));
    let peer = Shared::default();
    thread::scope(|scope| {
        scope.spawn(|| peer.run(address, key, None));
        let start = Instant::now();
        while peer.mouse.load(Relaxed) != 1 || peer.frame.lock().unwrap().is_none() {
            if start.elapsed() > Duration::from_secs(8) {
                peer.stop();
                return Err(io::Error::other("no playable frame"));
            }
            thread::sleep(Duration::from_millis(10));
        }
        let ctx = egui::Context::default();
        for _ in 0..60 {
            let raw = egui::RawInput {
                events: vec![egui::Event::MouseMoved(egui::vec2(6., 0.))],
                ..Default::default()
            };
            let _ = ctx.run_ui(raw, |ui| input::feed(ui.ctx(), true, true, true));
            peer.enqueue(Controls::current(None, true));
            thread::sleep(Duration::from_millis(16));
        }
        thread::sleep(Duration::from_millis(300));
        peer.stop();
        Ok(())
    })
}

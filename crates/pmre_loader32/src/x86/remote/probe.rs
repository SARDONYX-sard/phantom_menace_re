//! A status request uses the same TCP port as a session, without consuming
//! the guest slot. Only a successful Noise handshake grants game access.
use crate::x86::i18n::Msg;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::super::i18n::tr;
use eframe::egui;

const TIMEOUT: Duration = Duration::from_millis(900);
const PROBE: &[u8; 5] = b"PMR1?";
const JOIN: &[u8; 5] = b"PMR1+";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Preparing,
    Ready,
    Busy,
}

impl Status {
    fn reply(self) -> &'static [u8; 5] {
        match self {
            Self::Preparing => b"PMR1P",
            Self::Ready => b"PMR1R",
            Self::Busy => b"PMR1B",
        }
    }
}

pub fn accept(listener: &TcpListener, status: Status) -> io::Result<Option<TcpStream>> {
    let (mut socket, _) = match listener.accept() {
        Ok(pair) => pair,
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
            std::thread::sleep(Duration::from_millis(25));
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(TIMEOUT))?;
    socket.set_write_timeout(Some(TIMEOUT))?;
    let mut request = [0; 5];
    if socket.read_exact(&mut request).is_err()
        || (&request != PROBE && &request != JOIN)
        || socket.write_all(status.reply()).is_err()
    {
        return Ok(None);
    }
    Ok((&request == JOIN && status == Status::Ready).then_some(socket))
}

fn query(address: SocketAddr, join: bool) -> io::Result<(Status, TcpStream)> {
    let mut socket = TcpStream::connect_timeout(&address, TIMEOUT)?;
    socket.set_read_timeout(Some(TIMEOUT))?;
    socket.set_write_timeout(Some(TIMEOUT))?;
    socket.write_all(if join { JOIN } else { PROBE })?;
    let mut reply = [0; 5];
    socket.read_exact(&mut reply)?;
    let status = [Status::Ready, Status::Busy, Status::Preparing]
        .into_iter()
        .find(|s| s.reply() == &reply)
        .ok_or_else(|| io::Error::other("Unexpected host reply"))?;
    Ok((status, socket))
}

pub fn join(address: SocketAddr) -> io::Result<TcpStream> {
    match query(address, true)? {
        (Status::Ready, socket) => Ok(socket),
        (Status::Busy, _) => Err(io::Error::other(tr(Msg::RemoteBusy))),
        _ => Err(io::Error::other(tr(Msg::RemoteWaitingGame))),
    }
}

#[derive(Default)]
pub struct Probe {
    address: Option<SocketAddr>,
    worker: Option<JoinHandle<(SocketAddr, Option<Status>)>>,
    result: Option<Option<Status>>,
    next: Option<Instant>,
}

impl Probe {
    pub fn show(&mut self, ui: &mut egui::Ui, address: Option<SocketAddr>) -> bool {
        let now = Instant::now();
        if address != self.address {
            self.address = address;
            self.result = None;
            self.next = now.checked_add(Duration::from_millis(250));
        }
        let Some(address) = address else {
            ui.label(tr(Msg::RemoteInvalidIp));
            return false;
        };
        if self.worker.as_ref().is_some_and(|w| w.is_finished())
            && let Ok((target, result)) = self.worker.take().unwrap().join()
            && target == address
        {
            self.result = Some(result);
            self.next = now.checked_add(Duration::from_secs(1));
        }
        if self.worker.is_none() && self.next.is_none_or(|t| t <= now) {
            self.worker = Some(std::thread::spawn(move || {
                (address, query(address, false).ok().map(|p| p.0))
            }));
        }
        ui.ctx().request_repaint_after(Duration::from_millis(100));
        let (color, label) = match self.result {
            None => (ui.visuals().text_color(), tr(Msg::RemoteChecking)),
            Some(None) => (ui.visuals().error_fg_color, tr(Msg::RemoteUnreachable)),
            Some(Some(Status::Ready)) => {
                (egui::Color32::from_rgb(52, 180, 95), tr(Msg::RemoteReady))
            }
            Some(Some(Status::Preparing)) => {
                (ui.visuals().warn_fg_color, tr(Msg::RemoteWaitingGame))
            }
            Some(Some(Status::Busy)) => (ui.visuals().warn_fg_color, tr(Msg::RemoteBusy)),
        };
        ui.colored_label(color, format!("● {label}"));
        self.result == Some(Some(Status::Ready))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_before_join_and_retry_authentication() {
        use super::super::channel::Channel;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host = std::thread::spawn(move || {
            assert!(accept(&listener, Status::Preparing).unwrap().is_none());
            listener.set_nonblocking(true).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            let next = || {
                loop {
                    assert!(Instant::now() < deadline);
                    if let Some(socket) = accept(&listener, Status::Ready).unwrap() {
                        return socket;
                    }
                }
            };
            assert!(Channel::open(next(), &[3; 32], true).is_err());
            let channel = Channel::open(next(), &[3; 32], true).unwrap();
            channel.send(b"connected").unwrap();
            listener.set_nonblocking(false).unwrap();
            assert!(accept(&listener, Status::Busy).unwrap().is_none());
        });
        assert_eq!(query(addr, false).unwrap().0, Status::Preparing);
        assert_eq!(query(addr, false).unwrap().0, Status::Ready);
        assert!(Channel::open(join(addr).unwrap(), &[4; 32], false).is_err());
        assert_eq!(query(addr, false).unwrap().0, Status::Ready);
        let client = Channel::open(join(addr).unwrap(), &[3; 32], false).unwrap();
        assert_eq!(client.receive(32).unwrap(), b"connected");
        assert_eq!(query(addr, false).unwrap().0, Status::Busy);
        host.join().unwrap();
    }
}

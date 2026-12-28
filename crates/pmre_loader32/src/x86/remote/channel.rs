//! Authenticated, length-bounded messages. One reader and one writer share
//! Noise's independent directional states. Never hold the lock over I/O.
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::Mutex;
use std::time::Duration;

const MAX_PACKET: usize = 65535;
const CHUNK: usize = MAX_PACKET - 16;
const TIMEOUT: Duration = Duration::from_secs(3);

pub(super) struct Channel {
    pub socket: TcpStream,
    state: Mutex<snow::TransportState>,
    tx: Mutex<Vec<u8>>,
    rx: Mutex<Vec<u8>>,
}

fn write(mut socket: &TcpStream, bytes: &[u8]) -> io::Result<()> {
    socket.write_all(&(bytes.len() as u16).to_be_bytes())?;
    socket.write_all(bytes)
}

fn read<'a>(mut socket: &TcpStream, buf: &'a mut [u8]) -> io::Result<&'a [u8]> {
    let mut len = [0; 2];
    socket.read_exact(&mut len)?;
    let packet = buf
        .get_mut(..usize::from(u16::from_be_bytes(len)))
        .ok_or_else(|| io::Error::other("Oversized packet"))?;
    socket.read_exact(packet)?;
    Ok(packet)
}

impl Channel {
    pub fn open(socket: TcpStream, key: &[u8; 32], host: bool) -> io::Result<Self> {
        socket.set_nonblocking(false)?;
        socket.set_nodelay(true)?;
        socket.set_read_timeout(Some(TIMEOUT))?;
        socket.set_write_timeout(Some(TIMEOUT))?;
        let builder = snow::Builder::new(
            "Noise_NNpsk0_25519_ChaChaPoly_SHA256"
                .parse()
                .map_err(io::Error::other)?,
        )
        .prologue(b"pmre-remote-v1")
        .map_err(io::Error::other)?
        .psk(0, key)
        .map_err(io::Error::other)?;
        let mut handshake = if host {
            builder.build_responder()
        } else {
            builder.build_initiator()
        }
        .map_err(io::Error::other)?;
        let mut packet = [0; 256];
        while !handshake.is_handshake_finished() {
            if handshake.is_my_turn() {
                let n = handshake
                    .write_message(&[], &mut packet)
                    .map_err(io::Error::other)?;
                write(&socket, &packet[..n])?;
            } else {
                let data = read(&socket, &mut packet)?;
                handshake
                    .read_message(data, &mut [])
                    .map_err(io::Error::other)?;
            }
        }
        let state = Mutex::new(handshake.into_transport_mode().map_err(io::Error::other)?);
        Ok(Self {
            socket,
            state,
            tx: Mutex::new(vec![0; MAX_PACKET]),
            rx: Mutex::new(vec![0; MAX_PACKET]),
        })
    }

    pub fn send(&self, data: &[u8]) -> io::Result<()> {
        let len = (data.len() as u32).to_be_bytes();
        let mut packet = self.tx.lock().unwrap();
        for chunk in std::iter::once(len.as_slice()).chain(data.chunks(CHUNK)) {
            let n = self
                .state
                .lock()
                .unwrap()
                .write_message(chunk, &mut packet)
                .map_err(io::Error::other)?;
            write(&self.socket, &packet[..n])?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn receive(&self, limit: usize) -> io::Result<Vec<u8>> {
        let mut data = Vec::new();
        self.receive_into(limit, &mut data)?;
        Ok(data)
    }

    pub fn receive_into(&self, limit: usize, data: &mut Vec<u8>) -> io::Result<()> {
        let mut packet = self.rx.lock().unwrap();
        let mut decrypt = |out: &mut [u8]| -> io::Result<()> {
            let bytes = read(&self.socket, &mut packet)?;
            if bytes.len() != out.len().saturating_add(16) {
                return Err(io::Error::other("Invalid record"));
            }
            self.state
                .lock()
                .unwrap()
                .read_message(bytes, out)
                .map_err(io::Error::other)?;
            Ok(())
        };
        let mut len = [0; 4];
        decrypt(&mut len)?;
        let len = u32::from_be_bytes(len) as usize;
        if len > limit {
            return Err(io::Error::other("Oversized message"));
        }
        data.resize(len, 0);
        for chunk in data.chunks_mut(CHUNK) {
            decrypt(chunk)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn encrypted_round_trip_and_bounds() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host = std::thread::spawn(move || {
            let c = Channel::open(listener.accept().unwrap().0, &[7; 32], true).unwrap();
            c.send(&vec![42; 140000]).unwrap();
            assert_eq!(c.receive(5).unwrap(), b"input");
            c.send(&[0; 8]).unwrap();
        });
        let c = Channel::open(TcpStream::connect(addr).unwrap(), &[7; 32], false).unwrap();
        assert_eq!(c.receive(140000).unwrap(), vec![42; 140000]);
        c.send(b"input").unwrap();
        assert!(c.receive(7).is_err());
        host.join().unwrap();
    }

    #[test]
    fn rejects_wrong_key() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host = std::thread::spawn(move || {
            assert!(Channel::open(listener.accept().unwrap().0, &[1; 32], true).is_err());
        });
        assert!(Channel::open(TcpStream::connect(addr).unwrap(), &[2; 32], false).is_err());
        host.join().unwrap();
    }
}

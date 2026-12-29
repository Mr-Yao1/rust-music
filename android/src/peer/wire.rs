//! Encrypted peer transport. The first connection is trusted only after users
//! compare the same short authentication string on both devices. Later connections
//! must match the full remote static key before any catalog or audio is sent.
use super::{Key, Result};
use serde::{de::DeserializeOwned, Serialize};
use snow::{Builder, TransportState};
use std::{
    io::{Read, Write},
    net::TcpStream,
    time::{Duration, Instant},
};
const IO: &str = "设备连接已中断或超时";
const BAD: &str = "对端数据格式错误或版本不兼容";
const AUTH: &str = "安全连接失败，请核对设备身份";
const FRAME: usize = 64_000;
const WAIT: Duration = Duration::from_secs(8);
const PROTOCOL: &str = "Noise_XX_25519_ChaChaPoly_SHA256";
pub(super) const BLOCK: usize = 32 * 1024;

pub(super) struct Session {
    socket: TcpStream,
    noise: TransportState,
    pub key: Key,
    pub code: String,
    scratch: Vec<u8>,
}
fn write_packet(s: &mut TcpStream, data: &[u8]) -> Result<()> {
    let n = u16::try_from(data.len()).map_err(|_| BAD)?;
    s.write_all(&n.to_be_bytes())
        .and_then(|_| s.write_all(data))
        .map_err(|_| IO)
}
fn read_packet<'a>(s: &mut TcpStream, buf: &'a mut [u8]) -> Result<&'a [u8]> {
    let mut len = [0; 2];
    s.read_exact(&mut len).map_err(|_| IO)?;
    let n = u16::from_be_bytes(len) as usize;
    if n == 0 || n > buf.len() {
        return Err(BAD);
    }
    let start = Instant::now();
    let mut pos = 0;
    while pos < n {
        if start.elapsed() > WAIT {
            return Err(IO);
        }
        let got = s.read(&mut buf[pos..n]).map_err(|_| IO)?;
        if got == 0 {
            return Err(IO);
        }
        pos += got;
    }
    Ok(&buf[..n])
}
impl Session {
    pub fn handshake(mut s: TcpStream, our: &Key, initiator: bool) -> Result<Self> {
        // Accepted Winsock sockets may inherit the nonblocking listener mode.
        s.set_nonblocking(false).map_err(|_| IO)?;
        s.set_nodelay(true).map_err(|_| IO)?;
        s.set_read_timeout(Some(WAIT)).map_err(|_| IO)?;
        s.set_write_timeout(Some(WAIT)).map_err(|_| IO)?;
        let builder = Builder::new(PROTOCOL.parse().map_err(|_| AUTH)?)
            .prologue(b"Rust Music private transfer v1")
            .map_err(|_| AUTH)?
            .local_private_key(our)
            .map_err(|_| AUTH)?;
        let mut state = if initiator {
            builder.build_initiator()
        } else {
            builder.build_responder()
        }
        .map_err(|_| AUTH)?;
        let mut buf = [0; 512];
        while !state.is_handshake_finished() {
            if state.is_my_turn() {
                let n = state.write_message(&[], &mut buf).map_err(|_| AUTH)?;
                write_packet(&mut s, &buf[..n])?;
            } else {
                let pkt = read_packet(&mut s, &mut buf)?;
                let mut padding = [0; 512];
                if state.read_message(pkt, &mut padding).map_err(|_| AUTH)? != 0 {
                    return Err(BAD);
                }
            }
        }
        let key: Key = state
            .get_remote_static()
            .ok_or(AUTH)?
            .try_into()
            .map_err(|_| AUTH)?;
        let digits = super::hex(&state.get_handshake_hash()[..6]).to_ascii_uppercase();
        let code = format!("{} {} {}", &digits[..4], &digits[4..8], &digits[8..]);
        let noise = state.into_transport_mode().map_err(|_| AUTH)?;
        Ok(Self {
            socket: s,
            noise,
            key,
            code,
            scratch: vec![0; FRAME + 16],
        })
    }
    pub fn send(&mut self, msg: &impl Serialize) -> Result<()> {
        self.send_bytes(&serde_json::to_vec(msg).map_err(|_| BAD)?)
    }
    pub fn recv<T: DeserializeOwned>(&mut self) -> Result<T> {
        let mut body = vec![0u8; FRAME];
        let n = self.recv_bytes(&mut body)?;
        serde_json::from_slice(&body[..n]).map_err(|_| BAD)
    }
    pub fn send_bytes(&mut self, data: &[u8]) -> Result<()> {
        if data.is_empty() || data.len() > FRAME {
            return Err(BAD);
        }
        let n = self
            .noise
            .write_message(data, &mut self.scratch)
            .map_err(|_| AUTH)?;
        write_packet(&mut self.socket, &self.scratch[..n])
    }
    pub fn recv_bytes(&mut self, out: &mut [u8]) -> Result<usize> {
        let data = read_packet(&mut self.socket, &mut self.scratch)?;
        if data.len() <= 16 || data.len() > out.len() + 16 {
            return Err(BAD);
        }
        self.noise.read_message(data, out).map_err(|_| AUTH)
    }
    pub fn wait_for_peer(&self, timeout: Duration) -> Result<()> {
        self.socket.set_read_timeout(Some(timeout)).map_err(|_| IO)
    }

    /// A rate-limited client may take longer than the handshake timeout to
    /// consume one piece. Periodically re-check revocation during that gap.
    pub fn wait_request(&self, allowed: impl Fn() -> Result<()>) -> Result<()> {
        let start = Instant::now();
        self.wait_for_peer(Duration::from_millis(250))?;
        loop {
            allowed()?;
            match self.socket.peek(&mut [0; 1]) {
                Ok(0) => return Err(IO),
                Ok(_) => return self.wait_for_peer(WAIT),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::TimedOut
                            | std::io::ErrorKind::Interrupted
                    ) => {}
                Err(_) => return Err(IO),
            }
            if start.elapsed() > Duration::from_secs(65) {
                return Err(IO);
            }
        }
    }
    pub fn readable(&self) -> bool {
        if self.socket.set_nonblocking(true).is_err() {
            return false;
        }
        let ready = matches!(self.socket.peek(&mut [0u8;1]),Ok(n) if n>0);
        self.socket.set_nonblocking(false).is_ok() && ready
    }
    pub fn ended(&self) -> bool {
        if self.socket.set_nonblocking(true).is_err() {
            return true;
        }
        let closed = match self.socket.peek(&mut [0u8; 1]) {
            Ok(n) => n == 0,
            Err(e) => e.kind() != std::io::ErrorKind::WouldBlock,
        };
        closed || self.socket.set_nonblocking(false).is_err()
    }
}

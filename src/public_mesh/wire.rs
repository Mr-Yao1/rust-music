//! Unauthenticated Noise NN sessions, with a dedicated protocol prologue.
//! Catalog file hashes are authoritative, never the anonymous remote. Control
//! messages have fixed fields. There is no "list", path, URL or redirect opcode.
use super::super::community::Report;
use super::*;
use snow::{Builder, TransportState};
use std::{
    io::{Read, Write},
    sync::mpsc::Receiver,
};
const MAX: usize = PART + 64;
const PROTOCOL: &str = "Noise_NN_25519_ChaChaPoly_SHA256";
const PREFACE: &[u8] = b"Rust Music public/1";
const ALIVE: Duration = Duration::from_secs(26);
const WAIT: Duration = Duration::from_secs(4);

pub(super) enum Out {
    Request(u64, Id, u32),
    Serve(u64, Id, u32),
}
pub(super) struct Channel {
    serial: u64,
    vote_id: Id,
    s: TcpStream,
    noise: Arc<Mutex<TransportState>>,
    rx: Receiver<Out>,
    tx: SyncSender<Out>,
}
fn packet(s: &mut TcpStream, data: &[u8]) -> Result<()> {
    let n = u16::try_from(data.len()).map_err(|_| ())?;
    s.write_all(&n.to_be_bytes())
        .and_then(|_| s.write_all(data))
        .map_err(|_| ())
}
// Winsock may leave a blocking read on a duplicated socket waiting even
// after shutdown. Bound every wait and recheck the session without discarding
// partially received frames or extending the total read deadline.
fn exact(s: &mut TcpStream, mut out: &mut [u8], wait: Duration, mesh: &Mesh) -> Result<()> {
    let end = Instant::now() + wait;
    let tick = if wait > WAIT {
        Duration::from_millis(950)
    } else {
        Duration::from_millis(220)
    };
    s.set_read_timeout(Some(tick)).map_err(|_| ())?;
    while !out.is_empty() && mesh.active() && Instant::now() < end {
        match s.read(out) {
            Ok(0) => return Err(()),
            Ok(n) => out = &mut out[n..],
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::Interrupted
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::WouldBlock
                ) =>
            {
                continue
            }
            Err(_) => return Err(()),
        }
    }
    (out.is_empty() && mesh.active()).then_some(()).ok_or(())
}
fn read(s: &mut TcpStream, buf: &mut [u8], wait: Duration, mesh: &Mesh) -> Result<usize> {
    let mut len = [0; 2];
    exact(s, &mut len[..1], wait, mesh)?;
    exact(s, &mut len[1..], WAIT, mesh)?;
    let n = u16::from_be_bytes(len) as usize;
    if n == 0 || n > buf.len() {
        return Err(());
    }
    exact(s, &mut buf[..n], WAIT, mesh)?;
    Ok(n)
}
impl Mesh {
    pub(super) fn handshake(self: &Arc<Self>, s: TcpStream, outbound: bool) -> Result<Channel> {
        let serial = self.next.fetch_add(1, Ordering::Relaxed);
        let pending = s.try_clone().map_err(|_| ())?;
        {
            let mut handshakes = self.handshakes.lock().unwrap();
            if !self.active() {
                return Err(());
            }
            handshakes.insert(serial, pending);
        }
        // Do not hold either registry lock during blocking I/O. Keep this
        // socket interruptible until it has joined the established links.
        let result = self.negotiate(s, outbound, serial);
        self.handshakes.lock().unwrap().remove(&serial);
        result
    }
    fn negotiate(&self, mut s: TcpStream, outbound: bool, serial: u64) -> Result<Channel> {
        s.set_nonblocking(false).map_err(|_| ())?;
        s.set_nodelay(true).map_err(|_| ())?;
        s.set_write_timeout(Some(WAIT)).map_err(|_| ())?;
        let b = Builder::new(PROTOCOL.parse().map_err(|_| ())?)
            .prologue(PREFACE)
            .map_err(|_| ())?;
        let mut h = if outbound {
            b.build_initiator()
        } else {
            b.build_responder()
        }
        .map_err(|_| ())?;
        let mut buf = [0u8; 128];
        while !h.is_handshake_finished() {
            if h.is_my_turn() {
                let n = h.write_message(&[], &mut buf).map_err(|_| ())?;
                if !self.active() {
                    return Err(());
                }
                packet(&mut s, &buf[..n])?
            } else {
                let n = read(&mut s, &mut buf, WAIT, self)?;
                if h.read_message(&buf[..n], &mut [0; 128]).map_err(|_| ())? != 0 {
                    return Err(());
                }
            }
        }
        let mut transport = h.into_transport_mode().map_err(|_| ())?;
        let n = transport
            .write_message(&self.session, &mut buf)
            .map_err(|_| ())?;
        if !self.active() {
            return Err(());
        }
        packet(&mut s, &buf[..n])?;
        let n = read(&mut s, &mut buf, WAIT, self)?;
        let mut remote = [0; 16];
        if n != 32
            || transport
                .read_message(&buf[..n], &mut remote)
                .map_err(|_| ())?
                != 16
            || remote == self.session
            || remote == [0; 16]
        {
            return Err(());
        }
        let socket = s.try_clone().map_err(|_| ())?;
        let (tx, rx) = mpsc::sync_channel(24);
        let mut links = self.links.lock().unwrap();
        // Several inbound handshakes can finish at once. Recheck capacity
        // under the insertion lock before replacing an existing connection.
        if !self.active()
            || (!outbound && links.values().filter(|l| !l.outbound).count() >= MAX_PEERS - 2)
        {
            return Err(());
        }
        // If peers dialed simultaneously, both ends choose the same connection.
        if let Some(old) = links.values().find(|l| l.remote == remote) {
            if old.outbound == outbound || outbound != (self.session < remote) {
                return Err(());
            }
            let _ = old.socket.shutdown(Shutdown::Both);
            links.retain(|_, l| l.remote != remote)
        }
        if links.len() >= MAX_PEERS {
            return Err(());
        }
        let mut vote_id = [0; 32];
        vote_id[..16].copy_from_slice(&remote);
        links.insert(
            serial,
            Link {
                remote,
                socket,
                tx: tx.clone(),
                outbound,
            },
        );
        Ok(Channel {
            serial,
            vote_id,
            s,
            noise: Arc::new(Mutex::new(transport)),
            rx,
            tx,
        })
    }
    fn allow_send(&self, n: usize) -> Result<()> {
        let due = {
            let mut t = self.scheduled.lock().unwrap();
            *t = (*t).max(Instant::now()) + Duration::from_secs_f64(n as f64 / (512.0 * 1024.0));
            *t
        };
        while self.active() {
            let now = Instant::now();
            if now >= due {
                return Ok(());
            }
            thread::sleep((due - now).min(Duration::from_millis(40)))
        }
        Err(())
    }
    fn outgoing(&self, msg: Out, out: &mut Vec<u8>) -> Result<usize> {
        match msg {
            Out::Request(ticket, id, index) => {
                out.push(1);
                out.extend(ticket.to_be_bytes());
                out.extend(id);
                out.extend(index.to_be_bytes());
            }
            Out::Serve(ticket, id, index) => {
                let data = self.seeds.lock().unwrap().get(&id);
                out.push(if data.is_some() { 2 } else { 3 });
                out.extend(ticket.to_be_bytes());
                out.extend(index.to_be_bytes());
                if let Some(d) = data.filter(|_| index != PROBE) {
                    let start = (index as usize).checked_mul(PART).ok_or(())?;
                    let block = d
                        .get(start..start.saturating_add(PART).min(d.len()))
                        .filter(|b| !b.is_empty())
                        .ok_or(())?;
                    self.allow_send(block.len())?;
                    out.extend(block);
                    return Ok(block.len());
                }
            }
        }
        Ok(0)
    }
    fn writer(
        &self,
        mut socket: TcpStream,
        noise: Arc<Mutex<TransportState>>,
        rx: Receiver<Out>,
    ) -> Result<()> {
        let mut plain = Vec::with_capacity(MAX);
        let mut encrypted = vec![0u8; MAX];
        let mut next = Instant::now();
        while self.active() {
            plain.clear();
            let n = if Instant::now() >= next {
                let now = Instant::now();
                next = now + ALIVE;
                plain.push(0);
                serde_json::to_writer(
                    &mut plain,
                    &(self.sources.report(now), self.gateways.report(now)),
                )
                .map_err(|_| ())?;
                0
            } else {
                match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
                    Ok(m) => self.outgoing(m, &mut plain)?,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(_) => continue,
                }
            };
            if !self.active() {
                break;
            }
            let len = noise
                .lock()
                .unwrap()
                .write_message(&plain, &mut encrypted)
                .map_err(|_| ())?;
            if !self.active() {
                break;
            }
            packet(&mut socket, &encrypted[..len])?;
            self.traffic.up.fetch_add(n as u64, Ordering::Relaxed);
        }
        Ok(())
    }
}
impl Channel {
    pub(super) fn serve(self, m: &Arc<Mesh>) {
        let Self {
            serial,
            vote_id,
            mut s,
            noise,
            rx,
            tx,
        } = self;
        let start = || {
            let write = s.try_clone().map_err(|_| ())?;
            let end = write.try_clone().map_err(|_| ())?;
            let owner = m.clone();
            let send = noise.clone();
            thread::Builder::new()
                .name("public-send".into())
                .spawn(move || {
                    let _ = owner.writer(write, send, rx);
                    let _ = end.shutdown(Shutdown::Both);
                })
                .map_err(|_| ())?;
            let mut raw = vec![0; MAX];
            let mut msg = vec![0; MAX];
            let mut previous = None;
            let mut window = Instant::now();
            let mut count = 0;
            while m.active() {
                let n = read(&mut s, &mut raw, ALIVE * 3, m)?;
                let now = Instant::now();
                if now.duration_since(window) > Duration::from_secs(1) {
                    count = 0;
                    window = now
                }
                count += 1;
                if count > 128 || n < 17 || !m.active() {
                    return Err(());
                }
                let len = noise
                    .lock()
                    .unwrap()
                    .read_message(&raw[..n], &mut msg)
                    .map_err(|_| ())?;
                let b = &msg[..len];
                match b.first() {
                    Some(0) if len <= 1024 => {
                        if previous
                            .is_some_and(|at| now.duration_since(at) < Duration::from_secs(5))
                        {
                            return Err(());
                        }
                        previous = Some(now);
                        let (sources, gateways): (Option<Report>, Option<Report>) =
                            serde_json::from_slice(&b[1..]).map_err(|_| ())?;
                        if sources.is_some_and(|r| !m.sources.accept(vote_id, r, now))
                            || gateways.is_some_and(|r| !m.gateways.accept(vote_id, r, now))
                        {
                            return Err(());
                        }
                    }
                    Some(1) if len == 45 => {
                        let ticket = u64::from_be_bytes(b[1..9].try_into().unwrap());
                        let id = b[9..41].try_into().unwrap();
                        let index = u32::from_be_bytes(b[41..45].try_into().unwrap());
                        tx.try_send(Out::Serve(ticket, id, index)).map_err(|_| ())?
                    }
                    Some(2 | 3) if (13..=PART + 13).contains(&len) => {
                        let ticket = u64::from_be_bytes(b[1..9].try_into().unwrap());
                        let index = u32::from_be_bytes(b[9..13].try_into().unwrap());
                        if (b[0] == 3 || index == PROBE) && len != 13 {
                            return Err(());
                        }
                        m.reply(serial, ticket, index, b[0] == 2, &b[13..])?;
                    }
                    _ => return Err(()),
                }
            }
            Ok(())
        };
        let _ = start();
        let _ = s.shutdown(Shutdown::Both);
        let mut links = m.links.lock().unwrap();
        if links.remove(&serial).is_some() {
            m.sources.forget(&vote_id);
            m.gateways.forget(&vote_id)
        }
    }
}

//! Public rendezvous over the IPv4 Mainline DHT. Only one application key,
//! an ephemeral DHT id and the *public* listener port are advertised. We never
//! send song identifiers, the private device key, or answer incoming DHT queries.
//! BEP 5 (KRPC) https://www.bittorrent.org/beps/bep_0005.html
//! BEP 42 (node IDs) https://www.bittorrent.org/beps/bep_0042.html
//! BEP 43 (read-only routing) https://www.bittorrent.org/beps/bep_0043.html
use super::PORT;
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, ToSocketAddrs, UdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

type Id = [u8; 20];
type Tx = [u8; 8];
const TOPIC: Id = *b"rust-music-mesh/0001";
const BOOTSTRAP: [&str; 3] = [
    "router.bittorrent.com:6881",
    "dht.transmissionbt.com:6881",
    "dht.libtorrent.org:25401",
];
const TICK: Duration = Duration::from_millis(150);
const K: usize = 8;
const MAX_PACKET: usize = 2048;
const BATCH: usize = 4;

// Treat even valid replies as untrusted hints. No private, reserved, diagnostic,
// relay, loopback, link-local or metadata endpoints, including fake-IP ranges.
fn public(ip: &Ipv4Addr) -> bool {
    !ip.is_private()
        && !ip.is_documentation()
        && !matches!(
            ip.octets(),
            [0 | 127 | 224.., ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [168, 63, 129, 16]
                | [192, 0, 0, _]
                | [192, 31, 196, _]
                | [192, 52, 193, _]
                | [192, 88, 99, _]
                | [192, 175, 48, _]
                | [198, 18 | 19, ..]
        )
}
pub(super) fn allowed(addr: SocketAddrV4) -> bool {
    addr.port() == PORT && public(addr.ip())
}
fn router(addr: SocketAddrV4) -> bool {
    addr.port() >= 1024 && public(addr.ip())
}
fn compact(s: &[u8]) -> Option<SocketAddrV4> {
    let [a, b, c, d, p, q] = *s else { return None };
    Some(SocketAddrV4::new(
        Ipv4Addr::new(a, b, c, d),
        u16::from_be_bytes([p, q]),
    ))
}
fn random<const N: usize>() -> Option<[u8; N]> {
    let mut data = [0; N];
    SystemRandom::new().fill(&mut data).ok()?;
    Some(data)
}
fn distance(id: Id) -> Id {
    std::array::from_fn(|i| id[i] ^ TOPIC[i])
}

// The prefix is a BEP 42 CRC32C, not an identity or authentication mechanism.
fn set_prefix(id: &mut Id, ip: Ipv4Addr) {
    let masked = (u32::from(ip) & 0x030f_3fff) | (u32::from(id[19] & 7) << 29);
    let mut crc = !0_u32;
    for b in masked.to_be_bytes() {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ ((crc & 1).wrapping_neg() & 0x82f6_3b78);
        }
    }
    let [a, b, c, _] = (!crc).to_be_bytes();
    id[..2].copy_from_slice(&[a, b]);
    id[2] = c & 0xf8 | id[2] & 7;
}

fn query(id: &Id, tx: &Tx, token: Option<&[u8]>) -> Vec<u8> {
    let mut q = Vec::with_capacity(216);
    q.extend(b"d1:ad2:id20:");
    q.extend(id);
    q.extend(b"9:info_hash20:");
    q.extend(TOPIC);
    if let Some(t) = token {
        q.extend(format!("4:porti{PORT}e5:token{}:", t.len()).as_bytes());
        q.extend(t);
        q.extend(b"e1:q13:announce_peer");
    } else {
        q.extend(b"e1:q9:get_peers");
    }
    q.extend(b"2:roi1e1:t8:");
    q.extend(tx);
    q.extend(b"1:y1:qe");
    q
}

// Small bounded bencode reader. Accept unsorted keys (seen in DHT clients)
// but reject duplicates, truncated data and trailing messages.
enum Value<'a> {
    Bytes(&'a [u8]),
    Int,
    Dict(BTreeMap<&'a [u8], Self>),
    List(Vec<Self>),
}
impl<'a> Value<'a> {
    fn parse(packet: &'a [u8]) -> Option<Self> {
        if packet.len() > MAX_PACKET {
            return None;
        }
        let mut input = packet;
        let v = Self::decode(&mut input, 5)?;
        input.is_empty().then_some(v)
    }
    fn string(input: &mut &'a [u8]) -> Option<&'a [u8]> {
        let p = input.iter().take(5).position(|&b| b == b':')?;
        let n = std::str::from_utf8(&input[..p])
            .ok()?
            .parse::<usize>()
            .ok()?;
        if n.to_string().as_bytes() != &input[..p] {
            return None;
        }
        *input = &input[p + 1..];
        let (data, rest) = input.split_at_checked(n)?;
        *input = rest;
        Some(data)
    }
    fn decode(input: &mut &'a [u8], depth: u8) -> Option<Self> {
        if depth == 0 {
            return None;
        }
        let (&kind, rest) = input.split_first()?;
        if kind.is_ascii_digit() {
            return Some(Self::Bytes(Self::string(input)?));
        }
        *input = rest;
        let result = match kind {
            b'd' => {
                let mut dict = BTreeMap::new();
                while *input.first()? != b'e' {
                    let k = Self::string(input)?;
                    if dict.len() >= 32 || dict.insert(k, Self::decode(input, depth - 1)?).is_some()
                    {
                        return None;
                    }
                }
                Self::Dict(dict)
            }
            b'l' => {
                let mut list = Vec::new();
                while *input.first()? != b'e' {
                    if list.len() >= 192 {
                        return None;
                    }
                    list.push(Self::decode(input, depth - 1)?);
                }
                Self::List(list)
            }
            b'i' => {
                let end = input.iter().take(21).position(|&b| b == b'e')?;
                let n = std::str::from_utf8(&input[..end])
                    .ok()?
                    .parse::<i64>()
                    .ok()?;
                if n.to_string().as_bytes() != &input[..end] {
                    return None;
                }
                *input = &input[end..];
                Self::Int
            }
            _ => return None,
        };
        *input = &input[1..];
        Some(result)
    }
    fn get(&self, key: &[u8]) -> Option<&Self> {
        if let Self::Dict(d) = self {
            d.get(key)
        } else {
            None
        }
    }
    fn bytes(&self, key: &[u8]) -> Option<&'a [u8]> {
        if let Self::Bytes(b) = self.get(key)? {
            Some(b)
        } else {
            None
        }
    }
}

// Tokens are opaque and scoped to one issuer, the querying UDP socket,
// and sometimes the exact node id used before BEP 42 address consensus.
struct Receipt {
    issuer: SocketAddrV4,
    sent_id: Id,
    token: Vec<u8>,
}

#[derive(Default)]
struct Lookup {
    queue: BTreeSet<(Id, SocketAddrV4)>,
    // At most one outbound query per /24 network per lookup.
    visited: BTreeSet<u32>,
    closest: BTreeMap<Id, Receipt>,
    votes: BTreeMap<Ipv4Addr, u8>,
    peers: BTreeSet<SocketAddrV4>,
}
impl Lookup {
    fn next(&mut self) -> Option<SocketAddrV4> {
        while let Some((d, addr)) = self.queue.pop_first() {
            if self.closest.len() == K && self.closest.keys().all(|answered| *answered <= d) {
                return None;
            }
            if self.visited.insert(u32::from(*addr.ip()) >> 8) {
                return Some(addr);
            }
        }
        None
    }
    fn peer(&mut self, value: &[u8]) {
        if let Some(p) = compact(value).filter(|a| allowed(*a)) {
            if self.peers.len() < 48 {
                self.peers.insert(p);
            }
        }
    }
    fn answer(&mut self, packet: &[u8], addr: SocketAddrV4, tx: &Tx, sent_id: Id) -> Option<()> {
        let root = Value::parse(packet)?;
        if root.bytes(b"t")? != tx {
            return None;
        }
        let ip = root
            .bytes(b"ip")
            .and_then(compact)
            .filter(|ip| public(ip.ip()));
        // BEP 42 enforcers can report our observed address in an error
        // response. Such replies are never allowed to supply any contacts.
        let y = root.bytes(b"y")?;
        if y == b"e" && matches!(root.get(b"e"), Some(Value::List(_))) {
            *self.votes.entry(*ip?.ip()).or_default() += 1;
            return Some(());
        }
        if y != b"r" {
            return None;
        }
        let r = root.get(b"r")?;
        let id: Id = r.bytes(b"id")?.try_into().ok()?;
        if let Some(ip) = ip {
            *self.votes.entry(*ip.ip()).or_default() += 1;
        }
        if let Some(nodes) = r.bytes(b"nodes") {
            for n in nodes.as_chunks::<26>().0.iter().take(16) {
                // Only addresses learned as DHT routers can receive UDP queries.
                // A returned TCP peer must independently pass allowed().
                let node = compact(&n[20..])?;
                if router(node) {
                    self.queue
                        .insert((distance(n[..20].try_into().ok()?), node));
                }
            }
        }
        match r.get(b"values") {
            Some(Value::List(values)) => {
                for v in values {
                    if let Value::Bytes(value) = v {
                        self.peer(value);
                    }
                }
            }
            // Some IPv4 implementations pack peers into a single byte string.
            Some(Value::Bytes(values)) if values.len().is_multiple_of(6) => {
                for value in values.as_chunks::<6>().0 {
                    self.peer(value);
                }
            }
            _ => {}
        }
        // Full routers may omit a token. They provide useful referrals, but
        // must not displace writable routers or terminate the traversal.
        if let Some(token) = r.bytes(b"token").filter(|t| (1..=64).contains(&t.len())) {
            self.closest.entry(distance(id)).or_insert_with(|| Receipt {
                issuer: addr,
                sent_id,
                token: token.to_vec(),
            });
            if self.closest.len() > K {
                self.closest.pop_last();
            }
        }
        Some(())
    }
}

// DNS may block in a system library. Never pin the discovery loop (or its
// sockets) on it, and never queue unbounded resolvers on repeated toggles.
fn bootstrap(active: &impl Fn() -> bool) -> Vec<SocketAddrV4> {
    static BUSY: [AtomicBool; BOOTSTRAP.len()] =
        [const { AtomicBool::new(false) }; BOOTSTRAP.len()];
    let (tx, rx) = mpsc::sync_channel(BOOTSTRAP.len());
    // Resolve seeds independently. A single broken resolver route must not
    // prevent the other bootstrap services from starting discovery.
    for (seed, busy) in BOOTSTRAP.into_iter().zip(&BUSY) {
        if !active() {
            return Vec::new();
        }
        if busy.swap(true, Ordering::AcqRel) {
            continue;
        }
        let reply = tx.clone();
        let resolver = thread::Builder::new()
            .name("mesh-dns".into())
            .spawn(move || {
                if let Ok(mut addrs) = seed.to_socket_addrs() {
                    if let Some(addr) = addrs.find_map(|addr| match addr {
                        SocketAddr::V4(v4) if router(v4) => Some(v4),
                        _ => None,
                    }) {
                        let _ = reply.send(addr);
                    }
                }
                busy.store(false, Ordering::Release);
            });
        if resolver.is_err() {
            busy.store(false, Ordering::Release);
        }
    }
    drop(tx);
    let mut out = Vec::new();
    let mut end = Instant::now() + Duration::from_secs(6);
    while active() && Instant::now() < end {
        match rx.recv_timeout(TICK) {
            Ok(addr) => {
                out.push(addr);
                end = end.min(Instant::now() + Duration::from_secs(1));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            _ => {}
        }
    }
    out
}
fn wait(until: Instant, active: &impl Fn() -> bool) {
    while active() && Instant::now() < until {
        thread::sleep(TICK.min(until.saturating_duration_since(Instant::now())));
    }
}

struct Client {
    socket: UdpSocket,
    id: Id,
}
impl Client {
    fn bind(id: Id) -> Option<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
        socket.set_read_timeout(Some(TICK)).ok()?;
        socket.set_write_timeout(Some(TICK)).ok()?;
        Some(Self { socket, id })
    }
    fn send(&self, dst: SocketAddrV4, id: &Id, token: Option<&[u8]>) -> Option<Tx> {
        let tx = random()?;
        self.socket.send_to(&query(id, &tx, token), dst).ok()?;
        Some(tx)
    }
    fn lookup(
        &mut self,
        seeds: &[SocketAddrV4],
        active: &impl Fn() -> bool,
        found: &impl Fn(SocketAddrV4),
    ) -> Lookup {
        let mut l = Lookup::default();
        l.queue.extend(seeds.iter().map(|a| ([0; 20], *a)));
        let mut delivered = BTreeSet::new();
        let mut buf = [0; MAX_PACKET + 1];
        // At most 36 get_peers requests, 4 in flight. Never retry within a
        // lookup, not even when a peer returns its own address repeatedly.
        for _ in 0..9 {
            let mut pending = BTreeMap::new();
            let start = Instant::now();
            for _ in 0..BATCH {
                if !active() {
                    return l;
                }
                let Some(target) = l.next() else { break };
                if let Some(tx) = self.send(target, &self.id, None) {
                    pending.insert(target, tx);
                }
            }
            if pending.is_empty() {
                break;
            }
            // Ignore queries, oversized packets, wrong sources, wrong
            // transactions and replayed packets. Bound CPU even under a flood.
            for _ in 0..64 {
                if !active() {
                    return l;
                }
                if pending.is_empty() || start.elapsed() > Duration::from_millis(1100) {
                    break;
                }
                let Ok((n, SocketAddr::V4(from))) = self.socket.recv_from(&mut buf) else {
                    continue;
                };
                let Some(tx) = pending.get(&from) else {
                    continue;
                };
                if l.answer(&buf[..n], from, tx, self.id).is_some() {
                    pending.remove(&from);
                }
            }
            // One vote per responding /24. Never trust a lone report to
            // select our address or to rewrite the DHT id prefix.
            if let Some((&ip, _)) = l
                .votes
                .iter()
                .filter(|(_, n)| **n >= 2)
                .max_by_key(|(_, n)| **n)
            {
                set_prefix(&mut self.id, ip);
            }
            for &peer in &l.peers {
                if l.votes.get(peer.ip()).copied().unwrap_or(0) < 2
                    && delivered.insert(peer)
                    && active()
                {
                    found(peer);
                }
            }
            wait(start + Duration::from_millis(300), active);
        }
        l
    }
    fn announce(&self, lookup: &Lookup, permitted: impl Fn() -> bool) -> bool {
        let mut sent = false;
        for r in lookup.closest.values() {
            if !permitted() {
                break;
            }
            sent |= self.send(r.issuer, &r.sent_id, Some(&r.token)).is_some();
        }
        sent
    }
}

pub(super) fn run(
    active: impl Fn() -> bool,
    found: impl Fn(SocketAddrV4),
    listening: impl Fn() -> bool,
) {
    let Some(mut id) = random() else { return };
    let mut seeds = Vec::new();
    let mut announce_at = Instant::now();
    let mut delay = 60;
    while active() {
        if seeds.len() < 2 {
            seeds.extend(bootstrap(&active));
        }
        if !active() {
            break;
        }
        let mut success = false;
        if !seeds.is_empty() {
            if let Some(mut client) = Client::bind(id) {
                let result = client.lookup(&seeds, &active, &found);
                id = client.id;
                if Instant::now() >= announce_at
                    && client.announce(&result, || active() && listening())
                {
                    let refresh = if result.closest.len() < K / 2 {
                        60
                    } else {
                        480
                    };
                    announce_at = Instant::now() + Duration::from_secs(refresh);
                }
                // Reuse only live routers. If all fail, start afresh at DNS.
                seeds = result.closest.into_values().map(|r| r.issuer).collect();
                success = !seeds.is_empty();
            }
        }
        wait(Instant::now() + Duration::from_secs(delay), &active);
        delay = if success { 240 } else { (delay * 2).min(360) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn only_global_ipv4_at_the_public_port() {
        for ip in [
            "0.0.0.1",
            "10.0.1.255",
            "100.96.0.1",
            "127.1.2.3",
            "169.254.169.254",
            "172.31.44.99",
            "192.168.0.1",
            "192.0.2.5",
            "192.0.0.3",
            "198.18.0.1",
            "198.19.255.1",
            "198.51.100.1",
            "203.0.113.7",
            "224.0.0.1",
            "254.1.2.3",
            "255.255.255.255",
            "168.63.129.16",
        ] {
            let addr = SocketAddrV4::new(ip.parse().unwrap(), PORT);
            assert!(!allowed(addr) && !router(addr), "{ip}");
        }
        let mut addr = "8.8.8.8:49157".parse().unwrap();
        assert!(allowed(addr));
        addr.set_port(49156);
        assert!(!allowed(addr));
        addr.set_port(80);
        assert!(!allowed(addr) && !router(addr));
    }
    #[test]
    fn bep42_id_prefix_and_closest_first() {
        let mut id = [1; 20];
        set_prefix(&mut id, "124.31.75.21".parse().unwrap());
        assert_eq!(id[0..2], [0x5f, 0xbf]);
        assert_eq!(id[2] & 0xf8, 0xb8);
        assert_eq!(id[19], 1);
        let mut l = Lookup::default();
        for n in 1..=4_u8 {
            let mut key = TOPIC;
            key[19] ^= 5 - n;
            let addr = SocketAddrV4::new(Ipv4Addr::new(n, 1, 2, 3), 6881);
            l.queue.insert((distance(key), addr));
            l.queue.insert((
                distance(key),
                SocketAddrV4::new(Ipv4Addr::new(n, 1, 2, 4), 6881),
            ));
        }
        for n in (1..=4).rev() {
            assert_eq!(l.next().unwrap().ip().octets(), [n, 1, 2, 3]);
        }
        assert!(l.next().is_none());
    }
    #[test]
    fn malformed_and_unmatched_replies_cannot_insert_hints() {
        let mut l = Lookup::default();
        let addr = "1.1.1.1:6881".parse().unwrap();
        let tx = *b"12345678";
        let good = b"d1:rd2:id20:abcdefghijklmnopqrst5:nodes26:abcdefghijklmnopqrst\x01\x02\x03\x04\x1a\xe1e1:t8:123456781:y1:re";
        assert!(l.answer(good, addr, &[0; 8], [1; 20]).is_none());
        for n in 0..good.len() {
            assert!(l.answer(&good[..n], addr, &tx, [1; 20]).is_none());
        }
        for bad in [
            &b"de1:a"[..],
            b"d1:ale1:alee",
            b"999999999:a",
            b"d3:b",
            b"llllllleeeeeee",
            b"i9223372036854775808e",
            b"00:",
            b"1:",
            b"i-0e",
            b"i+1e",
            b"i01e",
            &[b'e'; MAX_PACKET + 1],
        ] {
            assert!(Value::parse(bad).is_none());
        }
        assert!(l.closest.is_empty() && l.queue.is_empty());
        l.answer(good, addr, &tx, [1; 20]).unwrap();
        assert_eq!(l.next().unwrap(), "1.2.3.4:6881".parse().unwrap());
    }

    #[test]
    fn packed_peer_list_filters_by_address_and_service_port() {
        let reply = b"d1:rd2:id20:abcdefghijklmnopqrst6:values18:\x08\x08\x08\x08\xc0\x05\x01\x02\x03\x04\xc0\x04\x7f\0\0\x01\xc0\x05e1:t8:123456781:y1:re";
        let mut l = Lookup::default();
        l.answer(reply, "1.2.3.4:6881".parse().unwrap(), b"12345678", [1; 20])
            .unwrap();
        assert_eq!(l.peers, BTreeSet::from(["8.8.8.8:49157".parse().unwrap()]));
    }
    #[test]
    fn issuer_and_request_id_survive_reordered_queries_and_full_routers() {
        let mut lookup = Lookup::default();
        let c = Client::bind([9; 20]).unwrap();
        let routers = [1, 2].map(|n| {
            let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let SocketAddr::V4(addr) = socket.local_addr().unwrap() else {
                panic!()
            };
            (socket, addr, n)
        });
        for (_, addr, n) in routers.iter().rev() {
            let mut reply = b"d1:rd2:id20:".to_vec();
            reply.extend([*n; 20]);
            reply.extend(b"5:token2:");
            reply.extend([0, *n]);
            reply.extend(b"e1:t8:");
            reply.extend([*n; 8]);
            reply.extend(b"1:y1:re");
            assert!(lookup
                .answer(&reply, *addr, &[3 - *n; 8], [*n; 20])
                .is_none());
            lookup.answer(&reply, *addr, &[*n; 8], [*n; 20]).unwrap();
        }
        for i in 0..K {
            let mut id = TOPIC;
            id[19] ^= i as u8;
            let mut full = b"d1:rd2:id20:".to_vec();
            full.extend(id);
            full.extend(b"e1:t8:123456781:y1:re");
            lookup
                .answer(&full, routers[0].1, b"12345678", [4; 20])
                .unwrap();
        }
        assert_eq!(lookup.closest.len(), 2);
        assert!(c.announce(&lookup, || true));
        for (socket, _, n) in routers {
            let mut buf = [0; 1024];
            let (len, from) = socket.recv_from(&mut buf).unwrap();
            assert_eq!(from.port(), c.socket.local_addr().unwrap().port());
            let q = Value::parse(&buf[..len]).unwrap();
            let args = q.get(b"a").unwrap();
            assert_eq!(args.bytes(b"token").unwrap(), [0, n]);
            assert_eq!(args.bytes(b"id").unwrap(), [n; 20]);
        }
    }
    #[test]
    fn error_votes_cannot_contribute_tokens_or_candidates() {
        let packet=b"d1:eli203e3:bade2:ip6:\x08\x08\x08\x08\x1a\xe1\
            1:rd2:id20:abcdefghijklmnopqrst5:token3:bad6:valuesl6:\x08\x08\x08\x08\xc0\x05ee1:t8:123456781:y1:ee";
        let mut l = Lookup::default();
        let ip = Ipv4Addr::new(8, 8, 8, 8);
        l.answer(
            packet,
            "1.2.3.4:6881".parse().unwrap(),
            b"12345678",
            [4; 20],
        )
        .unwrap();
        assert_eq!(l.votes.get(&ip), Some(&1));
        assert!(l.peers.is_empty() && l.closest.is_empty() && l.queue.is_empty());
    }
    fn exercise(listen: bool) {
        // Only the injected loopback router is contacted. Returned peers are
        // inert fixture data and never passed to a real network connector.
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let SocketAddr::V4(seed) = server.local_addr().unwrap() else {
            panic!()
        };
        let t = thread::spawn(move || {
            let mut buf = [0; 1024];
            let (n, source) = server.recv_from(&mut buf).unwrap();
            let q = Value::parse(&buf[..n]).unwrap();
            assert_eq!(q.bytes(b"q").unwrap(), b"get_peers");
            assert!(matches!(q.get(b"ro"), Some(Value::Int)));
            assert_eq!(q.get(b"a").unwrap().bytes(b"info_hash").unwrap(), TOPIC);
            let mut reply = b"d1:rd2:id20:abcdefghijklmnopqrst5:token3:\xffe\0\
                6:valuesl6:\x08\x08\x08\x08\xc0\x05\
                6:\x08\x08\x08\x08\xc0\x05\
                6:\x01\x02\x03\x04\xc0\x04\
                6:\x7f\0\0\x01\xc0\x05\
                ee1:t8:"
                .to_vec();
            reply.extend(q.bytes(b"t").unwrap());
            reply.extend(b"1:y1:re");
            server.send_to(&reply, source).unwrap();
            server
                .set_read_timeout(Some(Duration::from_millis(if listen { 2000 } else { 700 })))
                .unwrap();
            if listen {
                let (len, from) = server.recv_from(&mut buf).unwrap();
                assert_eq!(from, source);
                let announce = Value::parse(&buf[..len]).unwrap();
                assert_eq!(announce.bytes(b"q").unwrap(), b"announce_peer");
                let args = announce.get(b"a").unwrap();
                assert_eq!(args.bytes(b"token").unwrap(), b"\xffe\0");
                assert_eq!(args.bytes(b"info_hash").unwrap(), TOPIC);
                assert!(buf[..len].windows(12).any(|s| s == b"4:porti49157"));
            } else {
                assert!(server.recv_from(&mut buf).is_err());
            }
        });
        let peers = RefCell::new(Vec::new());
        let mut c = Client::bind([1; 20]).unwrap();
        let l = c.lookup(&[seed], &|| true, &|p| peers.borrow_mut().push(p));
        assert_eq!(
            peers.into_inner(),
            ["8.8.8.8:49157".parse::<SocketAddrV4>().unwrap()]
        );
        assert_eq!(c.announce(&l, || listen), listen);
        t.join().unwrap();
    }
    #[test]
    fn loopback_find_and_announce() {
        exercise(true)
    }
    #[test]
    fn no_listener_no_announce() {
        exercise(false)
    }
    #[test]
    fn stopping_cancels_inflight_lookup_before_announce() {
        use std::sync::Arc;
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let SocketAddr::V4(seed) = server.local_addr().unwrap() else {
            panic!()
        };
        let live = Arc::new(AtomicBool::new(true));
        let enabled = live.clone();
        let t = thread::spawn(move || {
            let mut c = Client::bind([1; 20]).unwrap();
            let active = || enabled.load(Ordering::Acquire);
            let l = c.lookup(&[seed], &active, &|_| panic!());
            assert!(!c.announce(&l, active));
        });
        let mut buf = [0; 1024];
        server.recv_from(&mut buf).unwrap();
        live.store(false, Ordering::Release);
        let start = Instant::now();
        t.join().unwrap();
        assert!(start.elapsed() < Duration::from_secs(1));
    }
    #[test]
    fn disabled_before_start() {
        run(|| false, |_| panic!(), || panic!());
    }
}

//! No discovery or external servers. Each peer gets a disposable directory and
//! a kernel-assigned loopback port, including in the mobile core suites.
use super::super::{sources::Outcome, tests::wav};
use super::*;

static FIXTURE: AtomicU64 = AtomicU64::new(0);
struct Device(Arc<Node>);
impl std::ops::Deref for Device {
    type Target = Arc<Node>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.mode("enabled", false);
        if let Some(dir) = self.dir.parent() {
            if dir
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("rustmusic-peer-test-")
            {
                let _ = fs::remove_dir_all(dir);
            }
        }
    }
}
fn new_device(seed: u8, mobile: bool) -> Device {
    let dir = std::env::temp_dir().join(format!(
        "rustmusic-peer-test-{}-{}-{}",
        std::process::id(),
        FIXTURE.fetch_add(1, Ordering::SeqCst),
        random_label()
    ));
    fs::create_dir(&dir).unwrap();
    let d = Device(Node::load(
        dir.join("peers"),
        Arc::new(Hub::default()),
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0),
        mobile,
    ));
    assert!(!d.snapshot()["enabled"].as_bool().unwrap());
    assert!(d.mode("enabled", true).is_err());
    d.identify([seed; 32]).unwrap();
    d.mode("enabled", true).unwrap();
    d.limit("up_limit", 0).unwrap();
    d
}
fn address(n: &Node) -> SocketAddrV4 {
    SocketAddrV4::new(Ipv4Addr::LOCALHOST, n.state.lock().unwrap().port)
}
fn until(cond: impl Fn() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(
            start.elapsed() < Duration::from_secs(7),
            "peer test timed out"
        );
        thread::sleep(Duration::from_millis(12));
    }
}
fn pending_code(a: &Node) -> Option<String> {
    a.state
        .lock()
        .unwrap()
        .pending
        .as_ref()
        .map(|p| p.code.clone())
}
fn start_pair(a: &Device, b: &Device) -> String {
    a.pairing_window(true).unwrap();
    b.pairing_window(true).unwrap();
    a.dial(address(b)).unwrap();
    until(|| {
        let status = a.state.lock().unwrap().status.clone();
        assert!(
            status.starts_with("正在") || status.starts_with("请逐"),
            "pairing failed: {status}"
        );
        pending_code(a).is_some() && pending_code(b).is_some()
    });
    let code = pending_code(a).unwrap();
    assert_eq!(code, pending_code(b).unwrap());
    assert_eq!(code.len(), 14);
    code
}
fn pair(a: &Device, b: &Device) -> (String, String) {
    let code = start_pair(a, b);
    a.decide(&code, true).unwrap();
    b.decide(&code, true).unwrap();
    until(|| pending_code(a).is_none() && pending_code(b).is_none());
    let contact = |a: &Node, b: &Node| {
        let addr = address(b);
        a.state
            .lock()
            .unwrap()
            .cfg
            .peers
            .iter()
            .find(|(_, c)| c.addr == addr)
            .unwrap()
            .0
            .clone()
    };
    (contact(a, b), contact(b, a))
}
fn publish(n: &Device, data: &[u8]) -> String {
    let src = n.dir.parent().unwrap().join("test.wav");
    fs::write(&src, data).unwrap();
    n.mode("upload", true).unwrap();
    n.command(&json!({"action":"share","path":src,"title":"测试 WAV","authorized":true}))
        .unwrap();
    fs::remove_file(src).unwrap();
    library::digest(data)
}
#[test]
fn mutual_confirmation_transfer_and_offline_copy() {
    let a = new_device(7, false);
    let b = new_device(11, false);
    let (host, client) = pair(&a, &b);
    assert_eq!(a.snapshot()["pairing"], 0);
    let data = wav(24);
    let id = publish(&b, &data);
    a.sync(&host, address(&b)).unwrap();
    assert!(a.available().is_empty());
    a.mode("download", true).unwrap();
    a.sync(&host, address(&b)).unwrap();
    assert_eq!(a.available()[0].id, id);
    let args = a.begin_transfer(&id).unwrap();
    assert!(a.begin_transfer(&id).is_err());
    let path = a.receive(args, None).unwrap();
    assert_eq!(fs::read(&path).unwrap(), data);
    assert_eq!(a.snapshot()["peers"][0]["down"], data.len());
    assert_eq!(b.snapshot()["peers"][0]["up"], data.len());
    assert_eq!(a.snapshot()["shared"], json!([]));
    assert!(a.begin_transfer(&id).is_err());
    b.remove_file(&id, true).unwrap();
    assert!(b.manifest(&id).is_err());
    b.forget(&client).unwrap();
    assert!(a.sync(&host, address(&b)).is_err());
    a.mode("enabled", false).unwrap();
    assert_eq!(a.playback(&id, 0).unwrap().0, path);
    assert_eq!(a.export(&id).unwrap(), data);
    fs::write(&path, vec![0; data.len()]).unwrap();
    assert!(a.playback(&id, 0).is_err());
    assert!(a.export(&id).is_err());
    a.remove_file(&id, false).unwrap();
    assert!(!path.exists());
}
#[test]
fn no_implicit_trust_on_discovery_or_rejection() {
    let a = new_device(15, false);
    let b = new_device(21, false);
    assert!(a.dial(address(&b)).is_err());
    a.found(address(&b), "Near");
    assert_eq!(a.snapshot()["nearby"], json!([]));
    let code = start_pair(&a, &b);
    assert!(a.decide("not the code", true).is_err());
    a.decide(&code, true).unwrap();
    b.decide(&code, false).unwrap();
    until(|| pending_code(&a).is_none() && pending_code(&b).is_none());
    assert_eq!(a.snapshot()["peers"], json!([]));
    assert_eq!(b.snapshot()["peers"], json!([]));
    assert!(a.sync(&hex(&[1; 32]), address(&b)).is_err());
    assert!(a
        .command(&json!({"action":"share","path":"C:/private.wav"}))
        .is_err());
    assert!(a.command(&json!({"action":"pair","id":"8.8.8.8"})).is_err());
    assert!(endpoint("192.168.0.9:44111", false).is_ok());
    assert!(endpoint("192.168.0.9:80", true).is_err());
    assert!(endpoint("0.0.0.0:5555", false).is_err());
    assert!(endpoint("file:///disk", true).is_err());
    assert!(key(&"é".repeat(32)).is_err());
    assert_eq!(label(" \u{202e} <a>b/c ", 48), "abc");
}
#[test]
fn mobile_gate_and_reopen_while_blocked() {
    let n = new_device(25, true);
    assert!(!n.state.lock().unwrap().online());
    n.environment(true, true, false).unwrap();
    assert!(n.state.lock().unwrap().online());
    n.pairing_window(true).unwrap();
    n.environment(true, true, true).unwrap();
    assert_eq!(n.snapshot()["pairing"], 0);
    assert!(!n.state.lock().unwrap().online());
    n.environment(true, false, false).unwrap();
    assert!(!n.state.lock().unwrap().online());
    n.mode("wifi", false).unwrap();
    assert!(n.state.lock().unwrap().online());
    n.environment(false, true, false).unwrap();
    assert!(!n.state.lock().unwrap().online());
    let restored = Node::load(n.dir.clone(), Arc::new(Hub::default()), n.bind, true);
    assert!(!restored.state.lock().unwrap().cfg.wifi_only);
    assert!(restored.state.lock().unwrap().cfg.enabled);
    assert!(restored.secret.get().is_none());
    assert!(!restored.state.lock().unwrap().listening);
}
#[test]
fn no_cache_export_and_immediate_unshare() {
    let a = new_device(27, false);
    let b = new_device(39, false);
    let (host, _) = pair(&a, &b);
    let data = wav(21);
    let id = publish(&b, &data);
    let forbidden = b.dir.parent().unwrap().join("cache");
    fs::create_dir(&forbidden).unwrap();
    let file = forbidden.join("music.wav");
    fs::write(&file, wav(12)).unwrap();
    assert!(b.publish(&file, "cached").unwrap_err().contains("缓存"));
    a.mode("download", true).unwrap();
    a.sync(&host, address(&b)).unwrap();
    let (task, item, _) = a.begin_transfer(&id).unwrap();
    let (mut link, m) = a.open_file(&host, &item).unwrap();
    assert!(!m.check_piece(0, &data[1..=library::PIECE]));
    assert!(m.item.length(usize::MAX).is_err());
    assert_eq!(
        link.read_piece(&a, &m, 0, task).unwrap(),
        &data[..library::PIECE]
    );
    b.mode("upload", false).unwrap();
    assert!(link.read_piece(&a, &m, 1, task).is_err());
    assert!(a.open_file(&host, &item).is_err());
    assert!(a.command(&json!({"action":"cancel"})).is_ok());
    assert!(!a.check_task(task));
}
#[test]
fn opted_in_aggregate_uses_authenticated_contact_only() {
    let a = new_device(41, false);
    let b = new_device(43, false);
    let (host, _) = pair(&a, &b);
    b.hub.enable(true);
    let now = Instant::now();
    for _ in 0..3 {
        b.hub.record(0, Outcome::Failed, now, now)
    }
    a.sync(&host, address(&b)).unwrap();
    a.hub.enable(true);
    assert_eq!(a.hub.label(0, Instant::now()), "");
    a.sync(&host, address(&b)).unwrap();
    assert!(a.hub.label(0, Instant::now()).contains("暂无成功"));
    a.forget(&host).unwrap();
    assert_eq!(a.hub.label(0, Instant::now()), "");
}

fn paired_source(receiver: &Device, host: &Device, data: &[u8]) -> (String, String) {
    let (key, _) = pair(receiver, host);
    let id = publish(host, data);
    receiver.mode("download", true).unwrap();
    receiver.sync(&key, address(host)).unwrap();
    (key, id)
}
fn received(n: &Node, key: &str) -> u64 {
    n.state.lock().unwrap().presence.get(key).unwrap().down
}
fn published(n: &Node, id: &str) -> PathBuf {
    n.state.lock().unwrap().cfg.shared[id].file(&n.dir, true)
}

#[test]
fn two_sources_supply_distinct_pieces_of_one_file() {
    let client = new_device(1, false);
    let b = new_device(2, false);
    let c = new_device(3, false);
    let data = wav(92);
    let (b_key, id) = paired_source(&client, &b, &data);
    let (c_key, _) = paired_source(&client, &c, &data);
    let candidates = client.begin_transfer(&id).unwrap();
    assert_eq!(candidates.2.len(), 2);
    let copy = client.receive(candidates, None).unwrap();
    assert_eq!(fs::read(copy).unwrap(), data);
    let first = received(&client, &b_key);
    let second = received(&client, &c_key);
    assert!(first > 0 && second > 0);
    assert_eq!(first + second, data.len() as u64);
    eprintln!("Two encrypted senders: {first} + {second} bytes. No duplicate requests.");
    let summary = client.snapshot();
    assert_eq!(summary["tracks"][0]["peers"], 2);
    assert_eq!(summary["partials"], 0);
    assert_eq!(summary["used"], data.len());
    assert_eq!(summary["tracks"][0]["saved"], true);
}
#[test]
fn reassign_from_damaged_node_and_reject_changed_manifest() {
    let client = new_device(6, false);
    let bad = new_device(35, false);
    let good = new_device(28, false);
    let data = wav(52);
    let (bad_key, id) = paired_source(&client, &bad, &data);
    let (good_key, _) = paired_source(&client, &good, &data);
    let mut manifest = bad.manifest(&id).unwrap();
    manifest.hashes[1] = library::digest(b"damaged");
    assert!(!manifest.valid(&manifest.item));
    // The connection closes after the sender detects that its copy changed.
    fs::write(published(&bad, &id), vec![1; data.len()]).unwrap();
    let args = client.begin_transfer(&id).unwrap();
    let path = client.receive(args, None).unwrap();
    assert_eq!(fs::read(path).unwrap(), data);
    assert_eq!(received(&client, &bad_key), 0);
    assert_eq!(received(&client, &good_key), data.len() as u64);
    assert_eq!(client.snapshot()["partials"], 0);
}
#[test]
fn restart_recovers_and_rechecks_individual_pieces() {
    let client = new_device(38, false);
    let host = new_device(73, false);
    let data = wav(61);
    let (host_key, id) = paired_source(&client, &host, &data);
    let path = published(&host, &id);
    let mut damaged = data.clone();
    damaged[2 * library::PIECE + 12] = 1;
    fs::write(&path, &damaged).unwrap();
    let args = client.begin_transfer(&id).unwrap();
    assert!(client.receive(args, None).is_err());
    assert_eq!(client.snapshot()["partials"], 1);
    assert_eq!(client.snapshot()["reserved"], data.len());
    assert_eq!(received(&client, &host_key), 2 * library::PIECE as u64);
    assert_eq!(client.snapshot()["tracks"][0]["saved"], false);
    let part = client.dir.join("partial").join(format!("{id}.part"));
    let mut local = fs::read(&part).unwrap();
    assert_eq!(local.len(), 2 * library::PIECE);
    local[7] ^= 1;
    fs::write(&part, local).unwrap();
    fs::write(&path, &data).unwrap();
    client.mode("enabled", false).unwrap();
    let recovered = Node::load(
        client.dir.clone(),
        Arc::new(Hub::default()),
        client.bind,
        false,
    );
    recovered.identify([38; 32]).unwrap();
    recovered.mode("enabled", true).unwrap();
    recovered.sync(&host_key, address(&host)).unwrap();
    let args = recovered.begin_transfer(&id).unwrap();
    let dest = recovered.receive(args, None).unwrap();
    assert_eq!(fs::read(dest).unwrap(), data);
    assert_eq!(
        received(&recovered, &host_key),
        data.len() as u64 - library::PIECE as u64
    );
    assert_eq!(recovered.snapshot()["partials"], 0);
    assert!(!part.exists());
    recovered.mode("enabled", false).unwrap();
}
#[test]
fn paused_transfers_are_private_and_can_be_cleared() {
    let client = new_device(19, false);
    let host = new_device(76, false);
    let data = wav(25);
    let (_, id) = paired_source(&client, &host, &data);
    let mut broken = data.clone();
    broken[library::PIECE + 5] = 8;
    fs::write(published(&host, &id), broken).unwrap();
    let args = client.begin_transfer(&id).unwrap();
    assert_eq!(client.clear_incomplete(), Err(BUSY));
    assert!(client.receive(args, None).is_err());
    assert!(client.state.lock().unwrap().cfg.saved.is_empty());
    assert_eq!(client.snapshot()["tracks"][0]["partial"], true);
    assert!(client.command(&json!({"action":"clear_partial"})).is_ok());
    assert_eq!(client.snapshot()["used"], 0);
    assert_eq!(client.snapshot()["partials"], 0);
    assert!(fs::read_dir(client.dir.join("partial"))
        .unwrap()
        .next()
        .is_none());
}

#[test]
fn aggregate_upload_limit_persistence_and_reset() {
    let host = new_device(55, false);
    let a = new_device(62, false);
    let b = new_device(90, false);
    let data = wav(10);
    let (a_key, id) = paired_source(&a, &host, &data);
    let (b_key, _) = pair(&b, &host);
    b.mode("download", true).unwrap();
    b.sync(&b_key, address(&host)).unwrap();
    host.command(&json!({"action":"limit","id":"up_limit","value":256}))
        .unwrap();
    let start = Instant::now();
    thread::scope(|s| {
        let x = s.spawn(|| a.receive(a.begin_transfer(&id).unwrap(), None));
        let y = s.spawn(|| b.receive(b.begin_transfer(&id).unwrap(), None));
        x.join().unwrap().unwrap();
        y.join().unwrap().unwrap();
    });
    let bytes = 2 * data.len() as u64;
    let elapsed = start.elapsed();
    let min = Duration::from_secs_f64(bytes as f64 / (256. * 1024.));
    eprintln!(
        "Shared 256 KiB/s upload of {bytes} bytes took {} ms",
        elapsed.as_millis()
    );
    assert!(elapsed >= min.saturating_sub(Duration::from_millis(15)));
    assert_eq!(received(&a, &a_key), data.len() as u64);
    assert_eq!(received(&b, &b_key), data.len() as u64);
    host.flush_counters().unwrap();
    assert_eq!(host.snapshot()["traffic"]["up"], bytes);
    let restored = Node::load(host.dir.clone(), Arc::new(Hub::default()), host.bind, false);
    assert_eq!(restored.snapshot()["up_limit"], 256);
    assert_eq!(restored.snapshot()["traffic"]["up"], bytes);
    assert_eq!(restored.snapshot()["traffic"]["session_up"], 0);
    host.command(&json!({"action":"reset_stats"})).unwrap();
    assert_eq!(host.snapshot()["traffic"]["up"], 0);
    assert_eq!(host.snapshot()["peers"][0]["up"], 0);
    assert_eq!(host.snapshot()["shared"][0]["id"], id);
    let restored = Node::load(host.dir.clone(), Arc::new(Hub::default()), host.bind, false);
    assert_eq!(restored.snapshot()["traffic"]["up"], 0);
}
#[test]
fn limits_validate_and_download_throttles_only_peer_payloads() {
    let a = new_device(50, false);
    let b = new_device(51, false);
    let data = wav(9);
    let (_, id) = paired_source(&a, &b, &data);
    for (key, v) in [
        ("connections", 0),
        ("connections", 13),
        ("quota", 3),
        ("down_limit", 1),
        ("up_limit", 65537),
        ("up_limit", u64::MAX),
    ] {
        assert!(a
            .command(&json!({"action":"limit","id":key,"value":v}))
            .is_err())
    }
    assert_eq!(a.snapshot()["connections"], 4);
    a.limit("quota", 1).unwrap();
    a.limit("connections", 1).unwrap();
    a.limit("down_limit", 256).unwrap();
    let start = Instant::now();
    let args = a.begin_transfer(&id).unwrap();
    let received = a.receive(args, None).unwrap();
    assert!(start.elapsed() >= Duration::from_millis(535));
    assert_eq!(fs::read(received).unwrap(), data);
    assert_eq!(a.snapshot()["traffic"]["down"], data.len());
    assert_eq!(a.snapshot()["traffic"]["session_down"], data.len());
    assert_eq!(a.snapshot()["traffic"]["up"], 0);
    assert_eq!(a.snapshot()["used"], data.len());
}
#[test]
fn paused_peer_stops_mid_transfer_and_address_changes_require_a_pin() {
    let a = new_device(91, false);
    let b = new_device(92, false);
    let impostor = new_device(93, false);
    let data = wav(28);
    let (host, id) = paired_source(&a, &b, &data);
    b.limit("up_limit", 256).unwrap();
    let args = a.begin_transfer(&id).unwrap();
    let node = a.0.clone();
    let download = thread::spawn(move || node.receive(args, None));
    until(|| received(&a, &host) > 0);
    a.pause_peer(&host, true).unwrap();
    assert!(download.join().unwrap().is_err());
    assert!(a.available().is_empty());
    assert!(a.sync(&host, address(&b)).is_err());
    assert_eq!(a.snapshot()["peers"][0]["paused"], true);
    a.pause_peer(&host, false).unwrap();
    impostor.pairing_window(true).unwrap();
    assert!(a.sync(&host, address(&impostor)).is_err());
    assert_eq!(a.state.lock().unwrap().cfg.peers[&host].addr, address(&b));
    b.limit("up_limit", 0).unwrap();
    a.sync(&host, address(&b)).unwrap();
    let copy = a.receive(a.begin_transfer(&id).unwrap(), None).unwrap();
    assert_eq!(fs::read(copy).unwrap(), data);
}
#[test]
fn quota_accounts_for_unfinished_and_shared_copies() {
    let n = new_device(109, false);
    let data = wav(5);
    let id = publish(&n, &data);
    let mut c = n.state.lock().unwrap().cfg.clone();
    c.quota = 1;
    let first = c.shared[&id].clone();
    let p = Item {
        id: library::digest(b"pending"),
        size: MAX_FILE,
        ..first
    };
    c.partials.insert(p.id.clone(), p);
    assert_eq!(library::usage(&c), MAX_FILE + data.len() as u64);
    assert!(library::check_space(&c, (1u64 << 30) - MAX_FILE).is_err());
    c.quota = 0;
    assert!(library::check_space(&c, 1024 * 1024 * 1024).is_ok());
}

#[test]
fn reducing_quota_during_an_import_rejects_the_pending_commit() {
    let node = new_device(115, false);
    let id = publish(&node, &wav(6));
    let item = node.state.lock().unwrap().cfg.shared[&id].clone();
    let next = Item {
        id: library::digest(b"staged"),
        size: MAX_FILE,
        ..item.clone()
    };
    node.edit(|cfg| {
        for i in 0..6u8 {
            let entry = Item {
                id: library::digest(&[i]),
                size: MAX_FILE,
                ..item.clone()
            };
            cfg.partials.insert(entry.id.clone(), entry);
        }
        library::check_space(cfg, next.size)
    })
    .unwrap();
    node.limit("quota", 1).unwrap();
    let config = fs::read(node.dir.join("node.json")).unwrap();
    let result = node.edit(|cfg| {
        cfg.shared.insert(next.id.clone(), next.clone());
        Ok(())
    });
    assert_eq!(
        result,
        library::check_space(&node.state.lock().unwrap().cfg, next.size)
    );
    assert!(result.is_err());
    assert!(!node.state.lock().unwrap().cfg.shared.contains_key(&next.id));
    assert_eq!(fs::read(node.dir.join("node.json")).unwrap(), config);
}

// A foreground generation is process-global. Isolate this scenario so another
// playback test cannot issue a genuine track change halfway through it.
#[cfg(feature = "desktop-discovery")]
#[test]
fn live_peer_audio_precedes_final_verified_file() {
    use super::super::{sources, stream};
    const FLAG: &str = "RUST_MUSIC_TEST_ISOLATED_STREAM";
    if std::env::var_os(FLAG).is_none() {
        let r = std::process::Command::new(std::env::current_exe().unwrap())
            .env(FLAG, "1")
            .args([
                "peer::tests::live_peer_audio_precedes_final_verified_file",
                "--nocapture",
                "--test-threads=1",
            ])
            .output()
            .unwrap();
        eprintln!("{}", String::from_utf8_lossy(&r.stderr));
        assert!(r.status.success() && String::from_utf8_lossy(&r.stdout).contains("1 passed"));
        return;
    }
    use std::io::Read;
    let a = new_device(87, false);
    let b = new_device(85, false);
    let data = wav(47);
    let (_, id) = paired_source(&a, &b, &data);
    b.limit("up_limit", 512).unwrap();
    let g = sources::begin();
    let node = a.0.clone();
    let start = Instant::now();
    let download = thread::spawn(move || node.playback(&id, g));
    until(|| stream::id(g) > 0);
    let start_playing = start.elapsed();
    assert!(!download.is_finished());
    assert!(!a.snapshot()["tracks"][0]["saved"].as_bool().unwrap());
    let mut reader = stream::open(stream::id(g)).unwrap();
    let mut header = [0; 12];
    reader.read_exact(&mut header).unwrap();
    assert_eq!(&header[..4], b"RIFF");
    let mut tail = Vec::new();
    reader.read_to_end(&mut tail).unwrap();
    let target = download.join().unwrap().unwrap().0;
    assert_eq!(&data[12..], tail.as_slice());
    assert_eq!(fs::read(target).unwrap(), data);
    eprintln!(
        "P2P first audio after {} ms, full verified copy after {} ms",
        start_playing.as_millis(),
        start.elapsed().as_millis()
    );
    stream::reset();
    let second = wav(49);
    let other = publish(&b, &second);
    let host = a
        .state
        .lock()
        .unwrap()
        .cfg
        .peers
        .keys()
        .next()
        .unwrap()
        .clone();
    a.sync(&host, address(&b)).unwrap();
    a.save(&other).unwrap();
    until(|| {
        a.state
            .lock()
            .unwrap()
            .progress
            .as_ref()
            .is_some_and(|p| p.done > 0)
    });
    let g = sources::begin();
    let task = a.0.clone();
    let listener = thread::spawn(move || task.playback(&other, g));
    until(|| stream::id(g) > 0);
    assert!(!listener.is_finished());
    let (path, _) = listener.join().unwrap().unwrap();
    assert_eq!(fs::read(path).unwrap(), second);
    assert_eq!(received(&a, &host), (data.len() + second.len()) as u64);
    stream::reset();
}

#[test]
fn stalled_catalog_does_not_block_other_peers_or_playback() {
    let a = new_device(118, false);
    let b = new_device(119, false);
    let (host, _) = pair(&a, &b);
    let data = wav(10);
    let id = publish(&b, &data);
    a.mode("download", true).unwrap();
    a.limit("connections", 3).unwrap();
    // The first paired address accepts TCP, but ignores the handshake until
    // we release it. A serial refresh would block this catalog for 8 seconds.
    let stalled = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, stalled.local_addr().unwrap().port());
    let key = hex(&[0; 32]);
    a.edit(|c| {
        c.peers.insert(
            key,
            Contact {
                name: "stalled".into(),
                paused: false,
                addr,
            },
        );
        Ok(())
    })
    .unwrap();
    a.state.lock().unwrap().presence.remove(&host);
    a.refresh().unwrap();
    until(|| !a.available().is_empty());
    assert!(a.state.lock().unwrap().refreshing);
    let target = a.receive(a.begin_transfer(&id).unwrap(), None).unwrap();
    assert_eq!(fs::read(target).unwrap(), data);
    assert!(a.state.lock().unwrap().refreshing);
    drop(stalled);
    until(|| !a.state.lock().unwrap().refreshing);
}

#[test]
fn an_occupied_connection_limit_preserves_the_last_catalog() {
    let a = new_device(120, false);
    let b = new_device(121, false);
    let (host, _) = pair(&a, &b);
    publish(&b, &wav(12));
    a.mode("download", true).unwrap();
    a.limit("connections", 1).unwrap();
    until(|| a.state.lock().unwrap().active == 0);
    a.sync(&host, address(&b)).unwrap();
    let entry = a.available().remove(0);
    let (mut link, _) = a.open_file(&host, &entry).unwrap();
    assert_eq!(a.refresh(), Err(BUSY));
    assert_eq!(a.available()[0], entry);
    link.close();
    drop(link);
    a.refresh().unwrap();
    until(|| !a.state.lock().unwrap().refreshing);
    assert_eq!(a.available()[0], entry);
}

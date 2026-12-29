use super::*;
fn mesh() -> Arc<Mesh> {
    Mesh::new(Arc::default()).unwrap()
}
fn origin(b: &[u8]) -> Origin {
    Origin::new(
        b.len() as u64,
        digest::digest(&digest::SHA256, b).as_ref().to_vec(),
    )
    .unwrap()
}
fn connect(a: &Arc<Mesh>, b: &Arc<Mesh>) {
    let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = server.local_addr().unwrap();
    let b = b.clone();
    let remote = thread::spawn(move || {
        let s = server.accept().unwrap().0;
        let link = b.handshake(s, false).unwrap();
        thread::spawn(move || link.serve(&b));
    });
    let a = a.clone();
    let link = a
        .handshake(TcpStream::connect(addr).unwrap(), true)
        .unwrap();
    thread::spawn(move || link.serve(&a));
    remote.join().unwrap();
}
fn wait(f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(4));
        thread::sleep(Duration::from_millis(8))
    }
}
#[test]
fn default_on_opt_out_and_mobile_restrictions() {
    let file = std::env::temp_dir().join(format!(
        "mesh-{}-{}.json",
        env!("CARGO_PKG_NAME"),
        std::process::id()
    ));
    assert!(!file.exists());
    let mut c = Control::load(&file, true);
    assert!(c.enabled);
    c.reconcile();
    assert!(c.mesh.is_none());
    c.foreground = true;
    c.reconcile();
    assert!(c.mesh.is_none());
    c.wifi = true;
    c.reconcile();
    let old = c.mesh.clone().unwrap();
    let data = super::super::tests::wav(2);
    old.seed(&origin(&data), &data);
    c.low = true;
    c.reconcile();
    assert!(c.mesh.is_none() && !old.active() && old.seeds.lock().unwrap().0.is_empty());
    c.low = false;
    c.reconcile();
    assert_ne!(old.session, c.mesh.as_ref().unwrap().session);
    c.set(false).unwrap();
    c.reconcile();
    assert!(c.mesh.is_none());
    let mut restarted = Control::load(&file, false);
    restarted.reconcile();
    assert!(!restarted.enabled && restarted.mesh.is_none());
    restarted.set(true).unwrap();
    assert!(Control::load(&file, false).enabled);
    fs::write(&file, b"broken").unwrap();
    assert!(!Control::load(&file, false).enabled);
    fs::remove_file(file).unwrap();
}
#[test]
fn anonymous_download_two_sources_without_pairing() {
    let (a, b, c) = (mesh(), mesh(), mesh());
    let bytes = super::super::tests::wav(40);
    let id = origin(&bytes);
    a.seed(&id, &bytes);
    b.seed(&id, &bytes);
    connect(&c, &a);
    connect(&b, &c); // outbound NAT links must work in reverse, too.
    let start = Instant::now();
    let data = c
        .fetch(&id, &Work::download(), 0, || panic!("miss"), |_, _| None)
        .unwrap();
    assert_eq!(data, bytes);
    let n = a.traffic.up.load(Ordering::Acquire);
    let m = b.traffic.up.load(Ordering::Acquire);
    assert!(n > 0 && m > 0);
    assert_eq!(n + m, bytes.len() as u64);
    assert_eq!(c.traffic.down.load(Ordering::Acquire), n + m);
    assert!(start.elapsed().as_secs_f64() >= 0.92 * n.max(m) as f64 / 524288.0);
    println!(
        "pairless swarm {n}+{m} bytes in {}ms",
        start.elapsed().as_millis()
    );
    c.stop();
    wait(|| a.links.lock().unwrap().is_empty() && b.links.lock().unwrap().is_empty());
    a.stop();
    b.stop()
}
#[test]
fn public_cache_cannot_serve_unverified_data() {
    let a = mesh();
    let bytes = super::super::tests::wav(1);
    let id = origin(&bytes);
    assert!(Origin::new(0, vec![1; 32]).is_none());
    assert!(Origin::new(1024, vec![1; 31]).is_none());
    assert!(Origin::new(2048, vec![0; 20]).is_none());
    assert!(Origin::new(LIMIT + 1, vec![1; 32]).is_none());
    let short = Origin::new(
        bytes.len() as u64,
        digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, &bytes)
            .as_ref()
            .to_vec(),
    )
    .unwrap();
    assert!(short.matches(&bytes));
    a.seed(&id, &vec![1; bytes.len()]);
    assert!(a.seeds.lock().unwrap().0.is_empty());
    a.seed(&id, &bytes);
    assert_eq!(
        a.fetch(
            &id,
            &Work::download(),
            0,
            || panic!("cache miss"),
            |_, _| None
        ),
        Some(bytes)
    );
    a.seeds.lock().unwrap().expire(Instant::now() + TTL);
    assert!(a.seeds.lock().unwrap().0.is_empty());
    assert!(a
        .fetch(&id, &Work::download(), 0, || Some(vec![0; 22]), |_, _| None)
        .is_none());
    a.stop()
}
#[test]
fn corrupt_sender_never_reaches_decoder_and_origin_wins() {
    let (a, b) = (mesh(), mesh());
    let bytes = super::super::tests::wav(3);
    let id = origin(&bytes);
    // Only a local test may bypass the seeding admission check.
    a.seeds.lock().unwrap().add(id.id, &vec![11; bytes.len()]);
    connect(&a, &b);
    let correct = bytes.clone();
    assert_eq!(
        b.fetch(
            &id,
            &Work::download(),
            0,
            || panic!(),
            move |_, _| Some(correct)
        ),
        Some(bytes)
    );
    assert_eq!(a.traffic.up.load(Ordering::Relaxed), id.size);
    assert!(b.seeds.lock().unwrap().0.is_empty());
    a.stop();
    b.stop()
}
#[test]
fn source_fallback_works_when_no_seed_and_after_disable() {
    let (a, b) = (mesh(), mesh());
    let bytes = super::super::tests::wav(2);
    let id = origin(&bytes);
    connect(&a, &b);
    for _ in 0..2 {
        assert_eq!(
            a.fetch(
                &id,
                &Work::download(),
                0,
                || Some(bytes.clone()),
                |_, _| panic!("double request")
            ),
            Some(bytes.clone())
        );
        assert_eq!(b.traffic.up.load(Ordering::Relaxed), 0);
        a.stop();
    }
    b.stop()
}
#[test]
fn interrupted_peer_reassigns_only_missing_pieces() {
    let (a, b, c) = (mesh(), mesh(), mesh());
    let bytes = super::super::tests::wav(53);
    let id = origin(&bytes);
    a.seed(&id, &bytes);
    b.seed(&id, &bytes);
    connect(&c, &a);
    connect(&c, &b);
    let host = a.clone();
    let t = thread::spawn(move || {
        wait(|| host.traffic.up.load(Ordering::Acquire) >= PART as u64);
        host.stop()
    });
    let copy = c
        .fetch(&id, &Work::download(), 0, || panic!(), |_, _| None)
        .unwrap();
    t.join().unwrap();
    assert_eq!(copy, bytes);
    assert_eq!(c.traffic.down.load(Ordering::Acquire), id.size);
    b.stop();
    c.stop()
}

#[test]
fn peers_only_influence_public_latency_with_recent_independent_votes() {
    let (a, b, c) = (mesh(), mesh(), mesh());
    let now = Instant::now();
    for peer in [&a, &b] {
        for _ in 0..3 {
            peer.gateways.record(0, Outcome::Failed, now, now);
            peer.gateways.record(
                catalog_slot(super::super::Platform::Kuwo).unwrap(),
                Outcome::Success,
                now - Duration::from_millis(1800),
                now,
            );
            peer.gateways.record(
                catalog_slot(super::super::Platform::Netease).unwrap(),
                Outcome::Success,
                now - Duration::from_millis(350),
                now,
            );
            peer.gateways
                .record(1, Outcome::Success, now - Duration::from_millis(500), now);
            peer.sources
                .record(0, Outcome::Success, now - Duration::from_millis(1000), now);
            peer.sources.record(4, Outcome::Success, now, now);
        }
    }
    connect(&c, &a);
    wait(|| c.sources.penalty(0, Instant::now()) > 0);
    assert!(!c.gateways.prefer(1, 0, Instant::now()));
    assert!(!c.gateways.prefer(3, 2, Instant::now()));
    connect(&c, &b);
    wait(|| c.gateways.prefer(1, 0, Instant::now()));
    assert!(c.gateways.prefer(3, 2, Instant::now()));
    assert_eq!(c.sources.penalty(4, now), 0);
    b.stop();
    wait(|| !c.gateways.prefer(1, 0, Instant::now()));
    assert!(!c.gateways.prefer(3, 2, Instant::now()));
    a.stop();
    c.stop()
}
#[test]
fn disable_interrupts_waiting_handshake() {
    let m = mesh();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let idle = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let socket = listener.accept().unwrap().0;
    let peer = m.clone();
    let worker = thread::spawn(move || peer.handshake(socket, false).is_err());
    wait(|| !m.handshakes.lock().unwrap().is_empty());
    let at = Instant::now();
    m.stop();
    assert!(worker.join().unwrap());
    assert!(at.elapsed() < Duration::from_secs(2));
    assert!(m.handshakes.lock().unwrap().is_empty());
    drop(idle)
}
#[test]
fn disables_even_when_settings_cannot_be_written() {
    let file = std::env::temp_dir().join(format!(
        "mesh-test-{}-{}",
        env!("CARGO_PKG_NAME"),
        std::process::id()
    ));
    let mut c = Control::load(&file.join("prefs"), false);
    c.reconcile();
    let active = c.mesh.as_ref().unwrap().clone();
    fs::write(&file, b"not a directory").unwrap();
    c.set(false).unwrap();
    assert!(!active.active() && c.persist_failed && !c.enabled);
    assert!(c.set(true).is_err());
    fs::remove_file(file).unwrap()
}
#[test]
fn lan_and_dht_use_disjoint_address_spaces() {
    let a = mesh();
    for (ip, lan) in [
        ("10.0.0.10:49157", false),
        ("8.8.8.8:49157", true),
        ("127.0.0.1:49157", true),
        ("192.168.2.1:49156", true),
        ("169.254.169.254:49157", true),
    ] {
        a.found(ip.parse().unwrap(), lan)
    }
    assert!(a.candidates.lock().unwrap().is_empty());
    for _ in 0..3 {
        a.found("192.168.2.10:49157".parse().unwrap(), true)
    }
    assert_eq!(a.candidates.lock().unwrap().len(), 1);
    a.stop();
    a.found("192.168.2.11:49157".parse().unwrap(), true);
    assert_eq!(a.candidates.lock().unwrap().len(), 1)
}
#[test]
fn original_is_quicker_than_a_slow_peer() {
    let (a, b) = (mesh(), mesh());
    let bytes = super::super::tests::wav(90);
    let id = origin(&bytes);
    a.seed(&id, &bytes);
    connect(&a, &b);
    let from_origin = bytes.clone();
    let data = b.fetch(
        &id,
        &Work::download(),
        0,
        || panic!("no seed"),
        move |_, notify| {
            for block in from_origin.chunks(32768) {
                notify(block)
            }
            Some(from_origin)
        },
    );
    assert_eq!(data, Some(bytes));
    assert!(b.traffic.down.load(Ordering::Relaxed) < id.size);
    assert!(b.flight.lock().unwrap().is_none());
    b.stop();
    a.stop()
}

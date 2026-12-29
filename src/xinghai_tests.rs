//! End-to-end tests of the real request/response and transfer paths.
//! Media tests only use loopback. The optional live probe stops at metadata.
use super::super::{fetch_lookup, xinghai};
use super::*;
use serde_json::json;
use std::{io::Write, net::TcpListener, thread};

fn fixture(answers: Vec<(u16, Vec<u8>)>) -> (String, thread::JoinHandle<Vec<String>>) {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    socket.set_nonblocking(true).unwrap();
    let waiter = thread::spawn(move || {
        let mut received = vec![];
        for (status, bytes) in answers {
            let start = Instant::now();
            let mut stream = loop {
                if let Ok((stream, _)) = socket.accept() {
                    break stream;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "expected another mock request"
                );
                thread::sleep(Duration::from_millis(3));
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut buf = [0; 2048];
                let n = stream.read(&mut buf).unwrap();
                assert!(n > 0 && request.len() < 16384);
                request.extend_from_slice(&buf[..n]);
            }
            received.push(String::from_utf8(request).unwrap());
            write!(
                stream,
                "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                bytes.len()
            )
            .unwrap();
            stream.write_all(&bytes).unwrap();
        }
        received
    });
    (base, waiter)
}
fn client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(3))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}
fn sample(p: Platform) -> Song {
    let mut s = tests::song();
    s.duration_secs = 6;
    s.platform = p;
    s.id = match p {
        Platform::Netease => "200",
        Platform::Kuwo => "119",
        Platform::QQ => "00TEST",
        Platform::Migu => "0000599",
        Platform::Kugou => "0123456789ABCDEF0123456789ABCDEF",
        _ => panic!("unexpected platform"),
    }
    .into();
    if p == Platform::Kugou {
        s.kugou = Some(Box::new(crate::model::KugouIds {
            song: "120".into(),
            album: "99".into(),
            hq: Some("A".repeat(32)),
            sq: Some("B".repeat(32)),
        }));
    }
    s
}
fn query(request: &str) -> std::collections::HashMap<String, String> {
    let path = request.split_whitespace().nth(1).unwrap();
    reqwest::Url::parse(&format!("http://fixture.invalid{path}"))
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}
#[test]
fn all_five_original_ids_use_real_protocol_for_playback_and_download() {
    verify_five_transfers(|_, _, _| {});
}

pub(crate) fn verify_five_transfers(verify: impl Fn(&Song, bool, &[u8])) {
    // A mathematically generated 1 kHz calibration tone at 8 kHz, never
    // sent to a sound device. Silence alone would miss a muted decoder.
    let mut signal = tests::wav(6);
    let cycle = [0i16, 1448, 2048, 1448, 0, -1448, -2048, -1448];
    for (i, b) in signal[44..].as_chunks_mut::<2>().0.iter_mut().enumerate() {
        b.copy_from_slice(&cycle[i % 8].to_le_bytes());
    }

    let client = client();
    for (p, route) in [
        (Platform::Netease, "netease"),
        (Platform::QQ, "qq"),
        (Platform::Kuwo, "kw"),
        (Platform::Kugou, "kg"),
        (Platform::Migu, "migu"),
    ] {
        for download in [false, true] {
            let s = sample(p);
            let mut answers = vec![];
            let gd = p == Platform::Netease && !download;
            if !gd {
                answers.push((200, br#"{"ip":"192.0.2.18"}"#.to_vec()));
            }
            answers.push((200,serde_json::to_vec(&json!({"code":200,"url":"https://fixture.invalid/test.wav","downloadable":true})).unwrap()));
            answers.push((200, signal.clone()));
            let (base, job) = fixture(answers);
            let work = download.then(sources::Work::download);
            let (data, v, _) = obtain_with(
                &s,
                Quality::Q320k,
                Lane::Full,
                None,
                work.as_ref(),
                &client,
                |song, q, r, _| {
                    assert_eq!(song, &s);
                    assert_eq!(
                        r,
                        if download && p == Platform::Netease {
                            Route::Secondary
                        } else {
                            Route::Primary
                        }
                    );
                    let mut audio = if gd {
                        xinghai::gd_request(&client, &format!("{base}/api.php"), song, q).unwrap()
                    } else {
                        let url = format!("{base}/lx/api/");
                        let token = xinghai::session(&client, &url, "test-device").unwrap();
                        let reply = fetch_lookup(
                            &client,
                            &url,
                            &xinghai::params(song, q).unwrap(),
                            &token,
                            true,
                        )
                        .unwrap();
                        xinghai::parse(&reply, false).unwrap()
                    };
                    assert_eq!(audio.url, "https://fixture.invalid/test.wav");
                    // Replace only the CDN origin so the transfer never leaves this machine.
                    audio.url = format!("{base}/test.wav");
                    Ok(audio)
                },
            )
            .map_err(|e| e.1)
            .unwrap();
            assert_eq!(data, signal);
            verify(&s, download, &data);
            assert!(v.downloadable != gd && v.ext == "wav" && valid_choice(&s, &v.source));
            assert_eq!(v.source.id, s.id);
            let requests = job.join().unwrap();
            let req = &requests[requests.len() - 2];
            let args = query(req);
            assert_eq!(args["source"], route);
            assert!(!requests
                .last()
                .unwrap()
                .to_ascii_lowercase()
                .contains("x-token"));
            if gd {
                assert_eq!(args["types"], "url");
                assert_eq!(args["br"], "320");
                assert_eq!(args["id"], s.id);
                assert!(!req.to_ascii_lowercase().contains("x-token"));
            } else {
                assert!(requests[0].starts_with("GET /ip.php "));
                assert!(req.to_ascii_lowercase().contains("x-token: "));
                assert_eq!(args["quality"], "320k");
                if p == Platform::Kugou {
                    assert_eq!(args["songmid"], "120");
                    assert_eq!(args["mainHash"], s.id);
                    assert_eq!(args["albumId"], "99");
                    assert_eq!(args["hash"], "A".repeat(32));
                    assert!(xinghai::params(&s, Quality::Flac)
                        .unwrap()
                        .contains(&("hash", "B".repeat(32))));
                } else {
                    assert_eq!(args["songmid"], s.id);
                    if p != Platform::Netease {
                        assert_eq!(args["interval"], "00:06");
                        assert_eq!(args["singer"], s.artist);
                    }
                }
            }
        }
    }
}

#[test]
fn failed_direct_request_and_bad_audio_switch_to_other_recording_source() {
    for download in [false, true] {
        for case in ["gateway", "transmission", "preview", "stream_only"] {
            if !download && case == "stream_only" {
                continue;
            }
            let target = sample(Platform::QQ);
            let fallback = sample(Platform::Netease);
            let v = Verified {
                source: fallback.clone(),
                quality: Quality::Q320k,
                route: Route::Primary,
                downloadable: true,
                ext: "wav".into(),
                digest: vec![],
            };
            let mut answers = vec![];
            match case {
                "gateway" => answers.push((503, vec![])),
                "preview" => answers.push((200, tests::wav(1))),
                "transmission" => answers.extend([(503, vec![]), (503, vec![])]),
                _ => (),
            }
            answers.push((200, tests::wav(6)));
            let (base, t) = fixture(answers);
            let c = client();
            let work = download.then(sources::Work::download);
            let mut attempts = Vec::new();
            let hit = obtain_with(
                &target,
                Quality::Q320k,
                Lane::Full,
                Some(&v),
                work.as_ref(),
                &c,
                |s, _, r, _| {
                    attempts.push((s.platform, r));
                    assert!(attempts.len() <= 2);
                    if s == &target && case == "gateway" {
                        return fetch_lookup(&c, &format!("{base}/lookup"), &[], "local", true)
                            .and_then(|json| xinghai::parse(&json, false));
                    }
                    Ok(ResolvedAudio {
                        url: format!("{base}/{}.wav", s.id),
                        via: "test".into(),
                        format: "wav".into(),
                        downloadable: s != &target || case != "stream_only",
                    })
                },
            )
            .map_err(|e| e.1)
            .unwrap();
            assert_eq!(hit.0, tests::wav(6));
            assert_eq!(hit.1.source, fallback);
            assert_eq!(
                attempts,
                [
                    (Platform::QQ, Route::Primary),
                    (
                        Platform::Netease,
                        if download {
                            Route::Secondary
                        } else {
                            Route::Primary
                        }
                    )
                ]
            );
            assert!(t
                .join()
                .unwrap()
                .last()
                .unwrap()
                .starts_with("GET /200.wav "));
        }
    }
}

#[test]
fn permission_and_url_checks_do_not_treat_a_link_as_approval() {
    let good = "https://fixture.invalid/test.wav";
    for input in [
        json!({"code":403,"url":good}),
        json!({"code":200,"url":good,"data":{"canPlay":false}}),
        json!({"code":200,"url":good,"ekey":"x"}),
        json!({"code":200,"url":good,"preview":true}),
        json!({"code":200,"url":"https://fixture.invalid/track.mflac"}),
        json!({"code":200,"url":"https://fixture.invalid/file?ekey=123"}),
        json!({"code":200,"url":"http://127.0.0.1/private"}),
        json!({"code":200,"url":"https://user:pass@fixture.invalid/track"}),
        json!({"code":200,"url":"file:///test.wav"}),
        json!({"code":429,"url":good}),
    ] {
        assert!(xinghai::parse(&input, false).is_err());
    }
    let stream = xinghai::parse(
        &json!({"code":200,"data":{"url":good,"canDownload":false}}),
        false,
    )
    .unwrap();
    assert!(!stream.downloadable);
    let mut legacy = serde_json::to_value(Verified {
        source: sample(Platform::Migu),
        quality: Quality::Q320k,
        route: Route::Primary,
        downloadable: true,
        ext: "wav".into(),
        digest: vec![],
    })
    .unwrap();
    legacy.as_object_mut().unwrap().remove("downloadable");
    assert!(
        !serde_json::from_value::<Verified>(legacy)
            .unwrap()
            .downloadable
    );
    let mut old = serde_json::to_value(sample(Platform::Kugou)).unwrap();
    old.as_object_mut().unwrap().remove("kugou");
    let song: Song = serde_json::from_value(old).unwrap();
    assert!(xinghai::params(&song, Quality::Q320k)
        .unwrap()
        .contains(&("mainHash", song.id)));
}

#[test]
fn rejection_and_cancellation_never_retry_the_same_service() {
    let song = sample(Platform::Migu);
    for issue in [Issue::Restricted, Issue::Http(429)] {
        let mut calls = 0;
        let result = obtain_with(
            &song,
            Quality::Q320k,
            Lane::Full,
            None,
            None,
            &client(),
            |_, _, _, _| {
                calls += 1;
                Err(issue)
            },
        );
        assert!(result.is_err());
        assert_eq!(calls, 1);
    }
    let r = routes::<()>(&song, Lane::Full, false, None, &|| false, |_, _| {
        panic!("cancelled")
    });
    assert!(r.is_err());
}

#[test]
fn no_saved_winner_matches_same_recording_after_primary_failure() {
    for (a, b) in [
        (Platform::QQ, Platform::Kugou),
        (Platform::Kugou, Platform::Migu),
        (Platform::Migu, Platform::Netease),
    ] {
        let mut first = sample(a);
        first.title = format!("local-fixture-{a:?}");
        let mut hit = sample(b);
        hit.title = first.title.clone();
        let mut other = hit.clone();
        other.title.push_str(" (Live)");
        other.id = "wrong".into();
        crate::search::seed_fixture(&[first.clone(), hit.clone(), other]);
        assert_eq!(catalog_order(&first)[0], b);
        let (url, job) = fixture(vec![(200, tests::wav(6))]);
        let mut attempts = vec![];
        let work = sources::Work::download();
        let (audio, v, _) = obtain_with(
            &first,
            Quality::Q128k,
            Lane::Full,
            None,
            Some(&work),
            &client(),
            |s, _, _, _| {
                attempts.push(s.id.clone());
                if *s == first {
                    return Err(Issue::ConnectTimeout);
                }
                assert_eq!(s, &hit);
                Ok(ResolvedAudio {
                    url: format!("{url}/test.wav"),
                    format: "wav".into(),
                    via: "fixture".into(),
                    downloadable: true,
                })
            },
        )
        .map_err(|e| e.1)
        .unwrap();
        assert_eq!(attempts, [first.id.clone(), hit.id.clone()]);
        assert_eq!(v.source, hit);
        assert_eq!(audio, tests::wav(6));
        job.join().unwrap();
    }
}

#[test]
fn flac_download_rejects_pcm_and_advances_to_next_route() {
    let (url, job) = fixture(vec![(200, tests::wav(6))]);
    let mut work = sources::Work::download();
    work.flac_only = true;
    let mut tried = vec![];
    let result = obtain_with(
        &sample(Platform::Kuwo),
        Quality::Flac,
        Lane::Full,
        None,
        Some(&work),
        &client(),
        |_, q, r, _| {
            tried.push(r);
            assert_eq!(q, Quality::Flac);
            if r == Route::Secondary {
                return Err(Issue::Restricted);
            }
            Ok(ResolvedAudio {
                url: format!("{url}/test.wav"),
                format: "flac".into(),
                via: "fixture".into(),
                downloadable: true,
            })
        },
    );
    assert!(result.is_err());
    assert_eq!(tried, [Route::Primary, Route::Secondary]);
    job.join().unwrap();
}

#[test]
#[ignore = "contacts public search and resolver APIs for diagnostic metadata only"]
fn live_five_signal_metadata() {
    // Ask for a calibration signal, never request the resulting media, never
    // persist or log a URL, a provider ID, an account or a token.
    let mut songs = crate::search::search_all("1000Hz", crate::model::SearchFilter::All, 20);
    songs.extend(crate::search::search_all(
        "白噪音",
        crate::model::SearchFilter::All,
        15,
    ));
    let mut paused = false;
    for p in [
        Platform::Netease,
        Platform::Kuwo,
        Platform::QQ,
        Platform::Kugou,
        Platform::Migu,
    ] {
        let Some(s) = songs.iter().find(|s| {
            s.platform == p
                && s.catalog_id().is_some()
                && (s.title.contains("白噪音")
                    || s.title
                        .to_ascii_lowercase()
                        .replace(' ', "")
                        .contains("1000hz"))
        }) else {
            eprintln!("{p:?}: no matching calibration signal");
            continue;
        };
        if p != Platform::Netease && paused {
            eprintln!("{p:?}: shared gateway paused");
            continue;
        }
        let now = Instant::now();
        let mut pass = super::super::GatewayPass::new(&|| true);
        let r = resolve(&API, s, Quality::Q128k, Route::Primary, &mut pass);
        if p != Platform::Netease
            && matches!(r, Err(Issue::Restricted | Issue::Http(429 | 401 | 403)))
        {
            paused = true;
        }
        let result = match r {
            Err(e) => format!("failed: {e:?}"),
            Ok(_) => String::from("metadata returned a candidate URL (not fetched)"),
        };
        eprintln!(
            "{p:?}: {result} after {} ms, attempted={} noise={}",
            now.elapsed().as_millis(),
            pass.attempted(),
            s.title.contains("白噪音")
        );
    }
    eprintln!("{}", sources::diagnostics(false));
}

#[test]
#[ignore = "QQ calibration signal, metadata only"]
fn live_qq_signal() {
    for q in ["1000Hz", "纯雨声"] {
        let songs = crate::search::search_qq(q, 15);
        eprintln!(
            "S2 metadata {} rows, {} valid ids",
            songs.len(),
            songs.iter().filter(|s| s.catalog_id().is_some()).count()
        );
        let Some(song) = songs.iter().find(|s| {
            s.catalog_id().is_some() && s.title.replace([' ', '.'], "").eq_ignore_ascii_case(q)
        }) else {
            continue;
        };
        let mut pass = super::super::GatewayPass::new(&|| true);
        let now = Instant::now();
        let r = resolve(&API, song, Quality::Q128k, Route::Primary, &mut pass);
        eprintln!(
            "S2: {:?} after {} ms, attempted={}",
            r.map(|_| "candidate (not fetched)"),
            now.elapsed().as_millis(),
            pass.attempted()
        );
        eprintln!("{}", sources::diagnostics(false));
        return;
    }
    panic!("No matching signal in S2 metadata");
}

#[test]
fn three_catalogues_can_use_a_separate_backend_for_the_same_recording() {
    for platform in [Platform::QQ, Platform::Kugou, Platform::Migu] {
        for download in [false, true] {
            let mut s = sample(platform);
            s.title = format!("同一录音－Ａ{platform:?}{download}");
            let mut backup = sample(if download {
                Platform::Kuwo
            } else {
                Platform::Netease
            });
            backup.title = s.title.replace("－Ａ", "-A");
            let mut wrong = backup.clone();
            wrong.title.push_str(" (Live)");
            assert!(!valid_choice(&s, &wrong));
            assert!(valid_choice(&s, &backup));
            let v = Verified {
                source: backup.clone(),
                route: if download {
                    Route::Secondary
                } else {
                    Route::Primary
                },
                quality: Quality::Q128k,
                downloadable: download,
                ext: "wav".into(),
                digest: vec![],
            };
            let (base, job) = fixture(vec![(200, tests::wav(6))]);
            let w = download.then(sources::Work::download);
            let result = obtain_with(
                &s,
                Quality::Q128k,
                Lane::for_source(&s, sources::CROSS),
                Some(&v),
                w.as_ref(),
                &client(),
                |song, _, r, _| {
                    assert_eq!(song, &backup);
                    assert_eq!(r, v.route);
                    assert!(!Lane::for_source(&s, 0).permits(song.platform, r, download));
                    Ok(ResolvedAudio {
                        url: format!("{base}/test.wav"),
                        format: "wav".into(),
                        via: "test".into(),
                        downloadable: download,
                    })
                },
            )
            .map_err(|e| e.1)
            .unwrap();
            assert_eq!(result.0, tests::wav(6));
            assert_eq!(job.join().unwrap().len(), 1);
        }
    }
    for lane in [Lane::Full, Lane::Independent, Lane::Aggregate] {
        assert!(!lane.permits(Platform::Netease, Route::Primary, true));
    }
}
#[test]
#[ignore = "live search metadata only, no audio or resolver requests"]
fn live_cross_metadata() {
    for q in ["茉莉花", "晴天 周杰伦", "钢琴"] {
        let rows = crate::search::search_all(q, crate::model::SearchFilter::All, 15);
        let mut summary = Vec::new();
        for p in [Platform::QQ, Platform::Kugou, Platform::Migu] {
            let mut count = 0;
            let mut any = 0;
            let mut first = false;
            for s in rows.iter().filter(|s| s.platform == p) {
                let matched = rows.iter().any(|b| {
                    matches!(b.platform, Platform::Kuwo | Platform::Netease) && valid_choice(s, b)
                });
                if count == 0 {
                    first = matched;
                }
                count += 1;
                any += usize::from(matched);
            }
            summary.push((p, count, any, first));
        }
        println!("match-only {q} {summary:?}");
        assert!(!rows.is_empty());
    }
}

#[test]
fn shared_gateway_failure_automatically_selects_an_independent_download() {
    for (p, issue) in [
        (Platform::QQ, Issue::Http(429)),
        (Platform::Kugou, Issue::Http(502)),
        (Platform::Migu, Issue::ConnectTimeout),
    ] {
        let s = sample(p);
        let backup = Verified {
            source: sample(Platform::Kuwo),
            route: Route::Secondary,
            quality: Quality::Q128k,
            downloadable: true,
            ext: "wav".into(),
            digest: vec![],
        };
        let (base, job) = fixture(vec![(200, tests::wav(6))]);
        let c = client();
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = calls.clone();
        let result = sources::download(
            &[0, sources::CROSS],
            false,
            false,
            |_| {},
            move |id, w| {
                obtain_with(
                    &s,
                    Quality::Q128k,
                    Lane::for_source(&s, id),
                    Some(&backup),
                    Some(w),
                    &c,
                    |song, _, r, _| {
                        record.lock().unwrap().push((song.platform, r));
                        if id == 0 {
                            return Err(issue);
                        }
                        Ok(ResolvedAudio {
                            url: format!("{base}/test.wav"),
                            format: "wav".into(),
                            via: "test".into(),
                            downloadable: true,
                        })
                    },
                )
                .map(|v| v.0)
            },
        )
        .unwrap();
        assert_eq!(
            *calls.lock().unwrap(),
            [(p, Route::Primary), (Platform::Kuwo, Route::Secondary)]
        );
        assert_eq!(result, tests::wav(6));
        assert_eq!(job.join().unwrap().len(), 1);
    }
}

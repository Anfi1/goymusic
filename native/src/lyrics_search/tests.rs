use super::*;
use serde_json::json;
use std::io::Write;
use std::net::TcpListener;

fn lookup_fixture(title: &str, track: Option<&str>) -> Arc<Lookup> {
    Arc::new(Lookup {
        track: track.map(str::to_owned),
        query: Query::new(title, "Example", Some(115)),
    })
}

#[test]
fn lookup_does_not_cross_provider_ids() {
    for (track, video, yandex) in [
        ("testTrack01", Some("testTrack01"), None),
        ("yandex:123", None, Some("123")),
        ("sc:999", None, None),
    ] {
        let data = lookup_fixture("One", Some(track));
        assert_eq!(data.youtube_id(), video);
        assert_eq!(data.yandex_id(), yandex);
    }
}

#[test]
fn duration_aliases_and_ties_follow_the_old_search() {
    let q = Query::new("One (Official Video)", "Example - Topic", Some(115));
    let payload = json!([
        {"trackName":"One","artistName":"Example","duration":119,"syncedLyrics":"[00:00.20]Example 0"},
        {"trackName":"one","artistName":"example","duration":"118","plainLyrics":"Example 1"},
        {"trackName":"one","artistName":"Example","duration":115,"plainLyrics":"Example 2"}
    ]);
    let result =
        parse_response(Provider::Search, &serde_json::to_vec(&payload).unwrap(), &q).unwrap();
    assert_eq!(result.lines[0].text, "Example 1");
    assert!(!result.synced);
    let unrelated =
        br#"[{"trackName":"ZXQ","artistName":"Example","duration":115,"plainLyrics":"Ignore"}]"#;
    assert!(parse_response(Provider::Search, unrelated, &q).is_none());
    assert!(
        parse_response(Provider::Exact, br#"{"instrumental":true}"#, &q)
            .unwrap()
            .instrumental
    );
    assert!(parse_response(
        Provider::Search,
        br#"[{"trackName":"One","instrumental":true}]"#,
        &q
    )
    .is_none());
    assert!(parse_response(Provider::Exact, b"not JSON", &q).is_none());
    assert!(parse_response(Provider::Ovh, br#"{"lyrics":"  "}"#, &q).is_none());
    let plain = parse_response(Provider::Ovh, br#"{"lyrics":" abc  "}"#, &q).unwrap();
    assert_eq!(plain.lines[0].text, "abc");
}

#[test]
fn repeated_timestamp_tags_cannot_amplify_a_single_line_without_limit() {
    let expanding = format!("{}{}", "[00:00.00]".repeat(512), "x".repeat(8192));
    assert!(super::super::parse_lrc_lines(&expanding).is_empty());
}

fn mock_server(status: u16, body: Vec<u8>) -> (Url, std::thread::JoinHandle<()>) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/api/get", server.local_addr().unwrap())).unwrap();
    (
        url,
        std::thread::spawn(move || {
            let (mut client, _) = server.accept().unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = [0; 1024];
            let n = client.read(&mut request).unwrap();
            assert!(request[..n].starts_with(b"GET /api/get"));
            let _ = write!(
                client,
                "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = client.write_all(&body);
        }),
    )
}

#[test]
fn local_http_handles_sync_404_rate_limit_and_size_limit() {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into();
    let payload = br#"{"syncedLyrics":"[00:01.050]Test a\n[00:02.30]Test b"}"#;
    for status in [200, 404, 429] {
        let (url, thread) = mock_server(status, payload.to_vec());
        let bytes = read_response(&agent, url, Duration::from_secs(3), &CatalogCall::new());
        thread.join().unwrap();
        if status != 200 {
            assert_eq!(
                bytes.unwrap_err(),
                if status == 404 { MISS } else { UNAVAILABLE }
            );
            continue;
        }
        let query = Query::new("Example", "Test", None);
        let result = parse_response(Provider::Exact, &bytes.unwrap(), &query).unwrap();
        assert!(result.synced);
        assert_eq!(result.lines[0].time_ms, Some(1050));
        assert_eq!(result.lines[1].time_ms, Some(2300));
    }
    let (url, thread) = mock_server(200, vec![0; 2 * 1024 * 1024 + 1]);
    assert!(read_response(&agent, url, Duration::from_secs(3), &CatalogCall::new()).is_err());
    thread.join().unwrap();
}

#[test]
fn slot_wait_is_cancellable_and_recovers_after_previous_read() {
    let slots = tokio::sync::Semaphore::new(0);
    let call = CatalogCall::new();
    let deadline = Instant::now() + Duration::from_secs(1);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(25));
            slots.add_permits(1);
        });
        let _slot = wait_slot(&slots, deadline, &call).unwrap();
        call.cancel();
        assert_eq!(
            wait_slot(&slots, deadline, &call).unwrap_err(),
            super::super::CANCELLED
        );
        assert!(wait_slot(&slots, Instant::now(), &CatalogCall::new()).is_err());
    });
}

fn fake_sources(lookup: &Lookup, provider: Provider, _: Duration, call: &CatalogCall) -> Outcome {
    let plain = |source: &str| {
        Ok(LyricsData::from_text(
            Some(source.into()),
            false,
            None,
            Some("Sample a"),
        ))
    };
    let timed = |source: &str| {
        Ok(LyricsData::from_text(
            Some(source.into()),
            false,
            Some("[00:01.00]Sample b"),
            None,
        ))
    };
    match (lookup.query.title.as_str(), provider) {
        ("Sync", Provider::Exact) => timed("lrclib"),
        ("No sync" | "With sync", Provider::Genius | Provider::Ovh) => timed("unexpected"),
        ("Supplement", Provider::Genius) => plain("genius"),
        ("No sync" | "With sync", Provider::Search) => plain("lrclib"),
        ("With sync", Provider::Netease) => timed("ytmusic"),
        ("No sync", Provider::Netease) => Err(MISS.into()),
        ("Fallback" | "Instrumental", Provider::Exact) => Ok(LyricsData::from_text(
            Some("lrclib".into()),
            true,
            None,
            None,
        )),
        ("Fallback", Provider::Ovh) => plain("lyrics.ovh"),
        ("Delayed", Provider::Search) => {
            std::thread::sleep(Duration::from_millis(45));
            timed("lrclib")
        }
        ("Delayed", Provider::Genius) => plain("genius"),
        ("Error", Provider::Netease) => Err("offline".into()),
        ("Slow", _) => {
            for _ in 0..100 {
                check_call(call)?;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(MISS.into())
        }
        _ => Err(MISS.into()),
    }
}

#[test]
fn providers_preserve_timing_and_instrumental_priority() {
    let run = |title: &str| {
        race(
            lookup_fixture(title, None),
            &CatalogCall::new(),
            fake_sources,
            RESERVE_DELAY,
            Instant::now() + TIMEOUT,
        )
    };
    assert_eq!(run("Supplement").unwrap().source.as_deref(), Some("genius"));
    assert_eq!(run("Sync").unwrap().source.as_deref(), Some("lrclib"));
    assert_eq!(run("No sync").unwrap().source.as_deref(), Some("lrclib"));
    assert_eq!(run("With sync").unwrap().source.as_deref(), Some("ytmusic"));
    assert_eq!(
        run("Fallback").unwrap().source.as_deref(),
        Some("lyrics.ovh")
    );
    assert!(run("Instrumental").unwrap().instrumental);
    assert_eq!(run("Missing").unwrap_err(), MISS);
    assert_eq!(run("Error").unwrap_err(), UNAVAILABLE);
    let delayed = race(
        lookup_fixture("Delayed", None),
        &CatalogCall::new(),
        fake_sources,
        Duration::ZERO,
        Instant::now() + TIMEOUT,
    )
    .unwrap();
    assert!(delayed.synced);
}

#[test]
fn cancelled_parent_wakes_workers_before_timeout() {
    let parent = CatalogCall::new();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(40));
            parent.cancel();
        });
        let result = race(
            lookup_fixture("Slow", None),
            &parent,
            fake_sources,
            Duration::ZERO,
            Instant::now() + TIMEOUT,
        );
        assert_eq!(result.unwrap_err(), super::super::CANCELLED);
    });
}

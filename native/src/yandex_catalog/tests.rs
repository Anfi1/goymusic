use std::cell::RefCell;
use std::collections::VecDeque;

use super::*;

#[derive(Debug, PartialEq)]
enum Body {
    Get,
    Form(Vec<(String, String)>),
    Json(Value),
}

#[derive(Debug, PartialEq)]
struct Call {
    path: String,
    query: Vec<(String, String)>,
    body: Body,
}

struct FakeApi {
    responses: RefCell<VecDeque<Data>>,
    calls: RefCell<Vec<Call>>,
}

impl FakeApi {
    fn new(responses: impl IntoIterator<Item = Data>) -> Self {
        Self {
            responses: RefCell::new(responses.into_iter().collect()),
            calls: RefCell::new(Vec::new()),
        }
    }

    fn calls(&self) -> std::cell::Ref<'_, Vec<Call>> {
        self.calls.borrow()
    }
}

impl Api for FakeApi {
    fn request(&self, path: &str, query: &[(&str, &str)], payload: Payload<'_>) -> Data {
        let body = match payload {
            Payload::Get | Payload::PlainDownload | Payload::DownloadMetadata => Body::Get,
            Payload::Form(pairs) => Body::Form(
                pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
            ),
            Payload::Json(v) => Body::Json(v.clone()),
        };
        self.calls.borrow_mut().push(Call {
            path: path.to_owned(),
            query: query
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            body,
        });
        self.responses
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(|| Err("unexpected request".into()))
    }
}

fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn raw_track(tid: &str) -> Value {
    json!({
        "id": tid,
        "title": format!("Track {tid}"),
        "available": true,
        "durationMs": 180000,
        "coverUri": "avatars.yandex.net/get-music-content/1/2/%%",
        "artists": [{"id": 1, "name": "Artist"}],
        "albums": [{"id": 10, "title": "Album", "coverUri": "avatars.yandex.net/get-music-content/1/2/%%"}]
    })
}

fn wave_page(batch_id: &str, ids: &[&str]) -> Value {
    json!({
        "batchId": batch_id,
        "sequence": ids.iter().map(|tid| json!({
            "type": "track",
            "track": raw_track(tid),
            "liked": false
        })).collect::<Vec<_>>()
    })
}

fn track_ids(val: &Value) -> Vec<String> {
    val["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| id(&t["yandexId"]).unwrap())
        .collect()
}

#[test]
fn likes_ordering_omitted_ids_and_duplicates() {
    let api = FakeApi::new([
        Ok(json!({
            "library": {
                "uid": "42",
                "tracks": [
                    {"id": "30", "timestamp": "t1"},
                    {"id": "10", "timestamp": "t2"},
                    {"id": "99", "timestamp": "t3"},
                    {"id": "30", "timestamp": "t4"},
                    {"id": "20", "timestamp": "t5"}
                ]
            }
        })),
        Ok(json!([raw_track("20"), raw_track("30"), raw_track("10")])),
    ]);

    let out = likes(&api, "42").unwrap();
    assert_eq!(out.account_id.as_deref(), Some("42"));
    assert!(!out.complete);
    assert_eq!(
        out.tracks
            .iter()
            .map(|t| t.track.id.as_str())
            .collect::<Vec<_>>(),
        ["yandex:30", "yandex:10", "yandex:30", "yandex:20"]
    );

    let calls = api.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].path, "/users/42/likes/tracks");
    assert_eq!(
        calls[0].query,
        pairs(&[("if-modified-since-revision", "0")])
    );
    assert_eq!(calls[0].body, Body::Get);
    assert_eq!(calls[1].path, "/tracks");
    assert_eq!(
        calls[1].body,
        Body::Form(pairs(&[
            ("with-positions", "True"),
            ("track-ids", "30"),
            ("track-ids", "10"),
            ("track-ids", "99"),
            ("track-ids", "30"),
            ("track-ids", "20"),
        ]))
    );
}

#[test]
fn likes_501_rows_two_batches() {
    let shorts: Vec<Value> = (1..=501)
        .map(|i| json!({"id": i.to_string(), "timestamp": format!("t-{i}")}))
        .collect();
    let batch1: Vec<Value> = (1..=500).rev().map(|i| raw_track(&i.to_string())).collect();
    let api = FakeApi::new([
        Ok(json!({"library": {"uid": "42", "tracks": shorts}})),
        Ok(Value::Array(batch1)),
        Ok(json!([raw_track("501")])),
    ]);

    let out = likes(&api, "42").unwrap();
    assert!(out.complete);
    let rows = out.tracks;
    assert_eq!(rows.len(), 501);
    for (i, t) in rows.iter().enumerate() {
        assert_eq!(t.track.id, format!("yandex:{}", i + 1));
    }

    let calls = api.calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[1].path, "/tracks");
    match &calls[1].body {
        Body::Form(fields) => {
            assert_eq!(fields.len(), 501);
            assert_eq!(fields[0], ("with-positions".into(), "True".into()));
            assert_eq!(fields[1], ("track-ids".into(), "1".into()));
            assert_eq!(fields[500], ("track-ids".into(), "500".into()));
        }
        other => panic!("expected form body, got {other:?}"),
    }
    assert_eq!(calls[2].path, "/tracks");
    assert_eq!(
        calls[2].body,
        Body::Form(pairs(&[("with-positions", "True"), ("track-ids", "501")]))
    );
}

#[test]
fn likes_rejects_stale_account() {
    let api = FakeApi::new([Ok(json!({
        "library": {
            "uid": "99",
            "tracks": [{"id": "10", "timestamp": "t1"}]
        }
    }))]);

    let err = likes(&api, "42").unwrap_err();
    assert_eq!(err, "Yandex account changed");
    assert_eq!(api.calls().len(), 1);
}

#[test]
fn wave_queue_cursor_after_duplicates() {
    let p1 = wave_page("b1", &["101", "102"]);
    let p2 = wave_page("b2", &["103", "101"]);
    let p3 = wave_page("b3", &["101", "102"]);
    let api = FakeApi::new([Ok(p1), Ok(p2), Ok(p3)]);
    let op = Query::WaveTracks {
        station: String::new(),
        queue: None,
        batches: 4,
    };

    let out = execute(&op, &api, "42").unwrap();
    assert_eq!(out["batchId"], "b1");
    assert_eq!(track_ids(&out), vec!["101", "102", "103"]);

    let calls = api.calls();
    assert_eq!(calls.len(), 3);
    for call in calls.iter() {
        assert_eq!(call.path, "/rotor/station/user:onyourwave/tracks");
        assert_eq!(call.body, Body::Get);
    }
    assert_eq!(calls[0].query, pairs(&[("settings2", "True")]));
    assert_eq!(calls[1].query, pairs(&[("queue", "102")]));
    assert_eq!(calls[2].query, pairs(&[("queue", "101")]));
}

#[test]
fn recommendations_empty_fallback() {
    let api = FakeApi::new([
        Ok(json!({"similarTracks": []})),
        Ok(wave_page("rec-b1", &["555", "556", "557"])),
    ]);
    let op = Query::Recommendations { yandex_id: "555" };

    let out = execute(&op, &api, "42").unwrap();
    assert_eq!(out["batchId"], "rec-b1");
    assert_eq!(track_ids(&out), vec!["556", "557"]);

    let calls = api.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].path, "/tracks/555/similar");
    assert!(calls[0].query.is_empty());
    assert_eq!(calls[1].path, "/rotor/station/track:555/tracks");
    assert_eq!(calls[1].query, pairs(&[("settings2", "True")]));
}

#[test]
fn rating_ack_missing_revision() {
    let api = FakeApi::new([
        Ok(json!({})),
        Ok(json!({"revision": null})),
        Ok(json!({"revision": 7})),
    ]);

    let err_missing = execute(
        &Query::SetLiked {
            yandex_id: "777".into(),
            liked: true,
        },
        &api,
        "42",
    )
    .unwrap_err();
    assert_eq!(err_missing, "Yandex Music rejected rating");

    let err_null = execute(
        &Query::SetLiked {
            yandex_id: "777".into(),
            liked: false,
        },
        &api,
        "42",
    )
    .unwrap_err();
    assert_eq!(err_null, "Yandex Music rejected rating");

    let ok = execute(
        &Query::SetLiked {
            yandex_id: "777".into(),
            liked: true,
        },
        &api,
        "42",
    )
    .unwrap();
    assert_eq!(ok, json!({"status": "ok", "liked": true}));

    let calls = api.calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].path, "/users/42/likes/tracks/add-multiple");
    assert_eq!(calls[0].body, Body::Form(pairs(&[("track-ids", "777")])));
    assert_eq!(calls[1].path, "/users/42/likes/tracks/remove");
    assert_eq!(calls[1].body, Body::Form(pairs(&[("track-ids", "777")])));
    assert_eq!(calls[2].path, "/users/42/likes/tracks/add-multiple");
}

#[test]
fn feedback_body_and_batch_query() {
    let api = FakeApi::new([Ok(json!({})), Ok(json!({}))]);

    let full = Query::RotorFeedback {
        station: "user:onyourwave".into(),
        feedback: super::super::YandexFeedback {
            event: super::super::YandexFeedbackKind::TrackFinished,
            yandex_id: Some("321".into()),
            played: Some(12),
            batch_id: Some("b-9".into()),
        },
    };
    let out = execute(&full, &api, "42").unwrap();
    assert_eq!(out, json!({"status": "ok", "ok": true}));

    let minimal = Query::RotorFeedback {
        station: "track:321".into(),
        feedback: super::super::YandexFeedback {
            event: super::super::YandexFeedbackKind::RadioStarted,
            yandex_id: None,
            played: None,
            batch_id: Some(String::new()),
        },
    };
    execute(&minimal, &api, "42").unwrap();

    let calls = api.calls();
    assert_eq!(calls.len(), 2);

    assert_eq!(calls[0].path, "/rotor/station/user:onyourwave/feedback");
    assert_eq!(calls[0].query, pairs(&[("batch-id", "b-9")]));
    match &calls[0].body {
        Body::Json(body) => {
            assert_eq!(body["type"], "trackFinished");
            assert_eq!(body["from"], "desktop_win");
            assert_eq!(body["trackId"], "321");
            assert_eq!(body["totalPlayedSeconds"], json!(12));
            assert!(body["timestamp"].as_f64().is_some_and(|t| t > 0.0));
        }
        other => panic!("expected json body, got {other:?}"),
    }

    assert_eq!(calls[1].path, "/rotor/station/track:321/feedback");
    assert!(calls[1].query.is_empty());
    match &calls[1].body {
        Body::Json(body) => {
            assert_eq!(body["type"], "radioStarted");
            assert_eq!(body["from"], "desktop_win");
            assert!(body.get("trackId").is_none());
            assert!(body.get("totalPlayedSeconds").is_none());
            assert!(body["timestamp"].as_f64().is_some_and(|t| t > 0.0));
        }
        other => panic!("expected json body, got {other:?}"),
    }
}

#[test]
fn large_mixed_batch_and_partial_chunk_failure() {
    let mut mixed = vec![json!({}); 500];
    mixed.extend([
        json!({"id": "20"}),
        json!({}),
        json!({"id": "99"}),
        json!({"id": "10"}),
        json!({"id": "20"}),
    ]);

    let api = FakeApi::new([
        Ok(json!({"library": {"uid": "42", "tracks": mixed}})),
        Ok(json!([raw_track("10"), raw_track("20")])),
    ]);

    let out = likes(&api, "42").unwrap();
    assert!(!out.complete);
    assert_eq!(
        out.tracks
            .iter()
            .map(|t| t.track.id.as_str())
            .collect::<Vec<_>>(),
        ["yandex:20", "yandex:10", "yandex:20"]
    );
    let calls = api.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].path, "/tracks");
    assert_eq!(
        calls[1].body,
        Body::Form(pairs(&[
            ("with-positions", "True"),
            ("track-ids", "20"),
            ("track-ids", "99"),
            ("track-ids", "10"),
            ("track-ids", "20"),
        ]))
    );

    let fail_shorts: Vec<Value> = (1..=501).map(|i| json!({"id": i.to_string()})).collect();
    let fail_api = FakeApi::new([Ok(json!([raw_track("1")])), Err("chunk 2 failed".into())]);
    assert_eq!(
        tracks(&fail_api, &fail_shorts).err().as_deref(),
        Some("chunk 2 failed")
    );
    assert_eq!(
        fail_api
            .calls()
            .iter()
            .map(|c| c.path.as_str())
            .collect::<Vec<_>>(),
        ["/tracks", "/tracks"]
    );
}

#[test]
fn empty_duplicate_keeps_valid_metadata_and_playlist_order() {
    let ids = [json!({"id": "1"}), json!({"id": "1"})];
    let api = FakeApi::new([Ok(json!([raw_track("1"), {"id": "1", "title": " "}]))]);
    let rows = tracks(&api, &ids).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row.track.title == "Track 1"));
}

#[test]
fn direct_library_rows_match_catalog_rows() {
    for mut item in [
        raw_track("17"),
        json!({"id":3,"title":"Test"}),
        json!({"id":"bad"}),
        json!({"id":5,"title":" "}),
    ] {
        for artists in [
            json!([]),
            json!([{"id":"7","name":"First"},{"id":8,"name":"Other"}]),
            json!([{},{"name":"Guest"}]),
        ] {
            item["artists"] = artists;
            for duration in [json!(123456), json!(86400000), Value::Null] {
                item["durationMs"] = duration;
                let direct = model::entity(&item);
                let catalog = track(&item).and_then(super::super::yandex_row);
                assert_eq!(direct.as_deref(), catalog.as_deref());
            }
        }
    }
}

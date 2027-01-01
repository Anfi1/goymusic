use super::super::CommentRow;
use super::{id, transport::page_url, Read, Reply, RpcResult};
use url::Url;

const INVALID: &str = "Invalid SoundCloud comments";

fn page(raw: &str) -> Result<Url, String> {
    let url = page_url(raw)?;
    let number = url
        .path()
        .strip_prefix("/tracks/")
        .and_then(|s| s.strip_suffix("/comments"))
        .ok_or(INVALID)?;
    if !number.bytes().all(|b| b.is_ascii_digit()) || !number.parse::<u64>().is_ok_and(|n| n > 0) {
        return Err(INVALID.into());
    }
    Ok(url)
}

pub(super) fn fetch(api: &dyn Read, url: &str, continuation: Option<&str>) -> RpcResult {
    let current = continuation.map(page).transpose()?;
    let (description, path, data) = if let Some(next) = current.as_ref() {
        (None, next.path().to_owned(), api.next(next.as_str())?)
    } else {
        let track = if let Some(numeric) = url.strip_prefix("soundcloud:tracks:") {
            if numeric.is_empty() || !numeric.bytes().all(|b| b.is_ascii_digit()) {
                return Err("Track not found".into());
            }
            api.get(&format!("/tracks/{numeric}"), &[])?
        } else {
            api.get("/resolve", &[("url", url.into())])?
        };
        let number = id(&track["id"])
            .filter(|_| track["kind"].as_str().is_none_or(|k| k == "track"))
            .ok_or("Track not found")?;
        let path = format!("/tracks/{number}/comments");
        let data = api.get(&path, &[("threaded", "0".into()), ("limit", "50".into())])?;
        (track["description"].as_str().map(str::to_owned), path, data)
    };
    let entries = data["collection"].as_array().ok_or(INVALID)?;
    let comments = entries
        .iter()
        .map(|row| CommentRow {
            author: row["user"]["username"].as_str().map(str::to_owned),
            text: row["body"].as_str().map(str::to_owned),
            likes: None,
            time: row["created_at"]
                .as_str()
                .map(|s| s.chars().take(10).collect()),
            timestamp: row["timestamp"].as_f64().map(|ms| ms / 1000.0),
        })
        .collect();
    let continuation = data["next_href"]
        .as_str()
        .and_then(|raw| page(raw).ok())
        .filter(|next| next.path() == path && Some(next) != current.as_ref())
        .map(Into::into);
    Ok(Reply {
        status: Some("ok".into()),
        description,
        comments: Some(comments),
        continuation,
        ..Reply::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    const URL: &str = "https://soundcloud.com/artist/track";
    struct Fake(&'static str);
    impl Read for Fake {
        fn authorized(&self) -> bool {
            false
        }
        fn get(&self, path: &str, params: &[(&str, String)]) -> Result<Value, String> {
            match path {
                "/resolve" => {
                    assert_eq!(params, &[("url", URL.to_owned())]);
                    Ok(json!({"id":123,"kind":"track","description":"Intro"}))
                }
                "/tracks/123/comments" => {
                    assert_eq!(
                        params,
                        &[
                            ("threaded", String::from("0")),
                            ("limit", String::from("50"))
                        ]
                    );
                    Ok(
                        json!({"collection":[{"body":"Hello","timestamp":29001,"created_at":"2026-03-04T00:00:00Z","user":{"username":"Alice"}},
                        {"body":"Start","timestamp":0},{"body":"No position"},{"body":"  "}],"next_href":self.0}),
                    )
                }
                _ => panic!(),
            }
        }
        fn next(&self, url: &str) -> Result<Value, String> {
            assert_eq!(
                url,
                "https://api-v2.soundcloud.com/tracks/123/comments?cursor=abc"
            );
            Ok(json!({"collection":[],"next_href":self.0}))
        }
    }
    #[test]
    fn resolves_only_once_and_preserves_exact_position() {
        let api = Fake("/tracks/123/comments?cursor=abc&client_id=unused");
        let first = fetch(&api, URL, None).unwrap().into_comments_page();
        assert_eq!(first.description.as_deref(), Some("Intro"));
        assert_eq!(first.comments.len(), 3);
        assert_eq!(first.comments[0].author, "Alice");
        assert_eq!(first.comments[0].timestamp_ms, Some(29001));
        assert_eq!(first.comments[0].time.as_deref(), Some("2026-03-04"));
        assert_eq!(first.comments[1].timestamp_ms, Some(0));
        assert_eq!(first.comments[2].timestamp_ms, None);
        assert_eq!(
            first.continuation.as_deref(),
            Some("https://api-v2.soundcloud.com/tracks/123/comments?cursor=abc")
        );
        let last = fetch(&api, URL, first.continuation.as_deref())
            .unwrap()
            .into_comments_page();
        assert!(last.description.is_none() && last.continuation.is_none());
    }
    #[test]
    fn untrusted_pages_do_not_drop_accepted_rows_or_trigger_requests() {
        for raw in [
            "https://example.org/tracks/123/comments?cursor=a",
            "/me?cursor=a",
            "/tracks/abc/comments?cursor=a",
            "/tracks/123/comments?access_token=test",
            "/tracks/0/comments?cursor=a",
        ] {
            assert!(fetch(&Fake(raw), URL, Some(raw)).is_err());
            let got = fetch(&Fake(raw), URL, None).unwrap().into_comments_page();
            assert!(got.continuation.is_none());
            assert_eq!(got.comments.len(), 3);
        }
        assert!(fetch(&Fake("/tracks/124/comments?cursor=a"), URL, None)
            .unwrap()
            .continuation
            .is_none());
    }
}

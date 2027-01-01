use serde_json::{Map, Value};

use super::Failure;

const ERR: &str = "Invalid YouTube Music playlist shelf";
pub(super) const SEARCH_REQUEST: &str = "CONTINUATION_REQUEST_TYPE_SEARCH";
pub(super) const BROWSE_REQUEST: &str = "CONTINUATION_REQUEST_TYPE_BROWSE";
const MAX_CURSOR_BYTES: usize = 16_384;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Shelf<'a> {
    pub items: &'a [Value],
    pub count: usize,
    pub cursor: Option<&'a str>,
}

fn err() -> String {
    ERR.to_owned()
}

pub(in crate::catalog) fn valid_cursor(token: &str) -> bool {
    token.len() <= MAX_CURSOR_BYTES
        && !token.trim().is_empty()
        && !token.chars().any(char::is_control)
}

fn validate_token(val: &Value) -> Result<&str, String> {
    val.as_str()
        .filter(|token| valid_cursor(token))
        .ok_or_else(err)
}

pub(super) fn parse_inline_cursor(cont: &Map<String, Value>) -> Result<&str, String> {
    cursor_for(cont, BROWSE_REQUEST)
}

fn cursor_for<'a>(cont: &'a Map<String, Value>, request: &str) -> Result<&'a str, String> {
    let endpoint = cont
        .get("continuationEndpoint")
        .and_then(Value::as_object)
        .ok_or_else(err)?;
    match (
        endpoint.get("continuationCommand"),
        endpoint.get("commandExecutorCommand"),
    ) {
        (Some(cmd_val), None) => {
            let cmd = cmd_val.as_object().ok_or_else(err)?;
            if let Some(req) = cmd.get("request") {
                if req.as_str() != Some(request) {
                    return Err(err());
                }
            }
            validate_token(cmd.get("token").ok_or_else(err)?)
        }
        (None, Some(exec_val)) => {
            let commands = exec_val
                .as_object()
                .and_then(|e| e.get("commands"))
                .and_then(Value::as_array)
                .ok_or_else(err)?;
            let mut found = None;
            for cmd in commands {
                let cmd_obj = cmd.as_object().ok_or_else(err)?;
                if let Some(cc_val) = cmd_obj.get("continuationCommand") {
                    let cc = cc_val.as_object().ok_or_else(err)?;
                    let req = cc.get("request").and_then(Value::as_str).ok_or_else(err)?;
                    if req == request {
                        if found.is_some() {
                            return Err(err());
                        }
                        found = Some(validate_token(cc.get("token").ok_or_else(err)?)?);
                    }
                }
            }
            found.ok_or_else(err)
        }
        _ => Err(err()),
    }
}

// В выдаче и на главной один и тот же курсор бывает и в списке, и в его последней строке.
pub(super) fn page_rows<'a>(
    list: &'a Value,
    key: &str,
    request: &str,
) -> Result<(&'a [Value], Option<&'a str>), Failure> {
    let rows = list[key].as_array().ok_or(Failure::Format)?.as_slice();
    let cursor = super::home::first_cursor(&list["continuations"])?;
    let Some(index) = rows
        .iter()
        .position(|row| row.get("continuationItemRenderer").is_some())
    else {
        return Ok((rows, cursor));
    };
    let row = &rows[index];
    if index + 1 != rows.len() || !row.as_object().is_some_and(|map| map.len() == 1) {
        return Err(Failure::Format);
    }
    let marker = row["continuationItemRenderer"]
        .as_object()
        .ok_or(Failure::Format)?;
    let inline = cursor_for(marker, request).map_err(|_| Failure::Format)?;
    if inline.len() > 8192 || cursor.is_some_and(|value| value != inline) {
        return Err(Failure::Format);
    }
    Ok((&rows[..index], Some(inline)))
}

fn parse_rows(rows: &[Value]) -> Result<Shelf<'_>, String> {
    let mut count = 0usize;
    let mut cursor = None;
    for row in rows {
        let map = row.as_object().ok_or_else(err)?;
        if let Some(item) = map.get("musicResponsiveListItemRenderer") {
            if map.contains_key("continuationItemRenderer") {
                return Err(err());
            }
            if !item.is_object() {
                return Err(err());
            }
            count += 1;
        } else if let Some(cont) = map.get("continuationItemRenderer") {
            if cursor.is_some() {
                return Err(err());
            }
            let cont_obj = cont.as_object().ok_or_else(err)?;
            cursor = Some(parse_inline_cursor(cont_obj)?);
        } else {
            return Err(err());
        }
    }
    Ok(Shelf {
        items: rows,
        count,
        cursor,
    })
}

pub(super) fn parse_legacy_cursor(obj: &Map<String, Value>) -> Result<Option<&str>, String> {
    let val = match obj.get("continuations") {
        Some(v) => v,
        None => return Ok(None),
    };
    let arr = val.as_array().ok_or_else(err)?;
    match arr.as_slice() {
        [] => Ok(None),
        [entry] => {
            let map = entry.as_object().ok_or_else(err)?;
            if map.len() != 1 {
                return Err(err());
            }
            let next = map
                .get("nextContinuationData")
                .and_then(Value::as_object)
                .ok_or_else(err)?;
            let tok = next.get("continuation").ok_or_else(err)?;
            Ok(Some(validate_token(tok)?))
        }
        _ => Err(err()),
    }
}

pub(super) fn is_empty_terminal_continuation(value: &Value, key: &str) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    !map.contains_key(key)
        && !map.contains_key("items")
        && !map.contains_key("contents")
        && !map.contains_key("continuationItems")
        && !map.contains_key("continuations")
}

pub(super) fn initial(shelf: &Value) -> Result<Shelf<'_>, String> {
    if is_empty_terminal_continuation(shelf, "contents") {
        return Ok(Shelf {
            items: &[],
            count: 0,
            cursor: None,
        });
    }
    rows_with_cursor(shelf, "contents")
}

fn rows_with_cursor<'a>(shelf: &'a Value, key: &str) -> Result<Shelf<'a>, String> {
    let obj = shelf.as_object().ok_or_else(err)?;
    let contents = obj.get(key).and_then(Value::as_array).ok_or_else(err)?;
    let mut parsed = parse_rows(contents)?;
    let legacy = parse_legacy_cursor(obj)?;
    parsed.cursor = match (parsed.cursor, legacy) {
        (Some(a), Some(b)) if a == b => Some(a),
        (Some(_), Some(_)) => return Err(err()),
        (Some(a), None) | (None, Some(a)) => Some(a),
        (None, None) => None,
    };
    Ok(parsed)
}

pub(super) fn appended(doc: &Value) -> Result<Option<&Value>, String> {
    let obj = doc.as_object().ok_or_else(err)?;
    let mut found = None;
    for key in ["onResponseReceivedActions", "onResponseReceivedEndpoints"] {
        let Some(actions) = obj.get(key) else {
            continue;
        };
        for action in actions.as_array().ok_or_else(err)? {
            let map = action.as_object().ok_or_else(err)?;
            if let Some(append) = map.get("appendContinuationItemsAction") {
                if found.is_some()
                    || obj.contains_key("continuationContents")
                    || append.get("items").is_some()
                    || append.get("contents").is_some()
                    || !append["continuationItems"].is_array()
                {
                    return Err(err());
                }
                found = Some(append);
            }
        }
    }
    Ok(found)
}

pub(super) fn continuation(doc: &Value) -> Result<Shelf<'_>, String> {
    track_continuation(doc, false)
}

pub(super) fn track_continuation(doc: &Value, songs_only: bool) -> Result<Shelf<'_>, String> {
    if let Some(page) = appended(doc)? {
        return rows_with_cursor(page, "continuationItems");
    }
    let map = doc["continuationContents"].as_object().ok_or_else(err)?;
    if map.len() != 1 {
        return Err(err());
    }
    let shelf = map
        .get("musicPlaylistShelfContinuation")
        .or_else(|| {
            if songs_only {
                map.get("musicShelfContinuation")
            } else {
                None
            }
        })
        .ok_or_else(err)?;
    if is_empty_terminal_continuation(shelf, "contents") {
        return Ok(Shelf {
            items: &[],
            count: 0,
            cursor: None,
        });
    }
    initial(shelf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn track(id: &str) -> Value {
        json!({ "musicResponsiveListItemRenderer": { "id": id } })
    }

    fn direct_cont(token: &str) -> Value {
        json!({
            "continuationItemRenderer": {
                "continuationEndpoint": {
                    "continuationCommand": {
                        "token": token
                    }
                }
            }
        })
    }

    fn exec_cont(token: &str) -> Value {
        json!({
            "continuationItemRenderer": {
                "continuationEndpoint": {
                    "commandExecutorCommand": {
                        "commands": [
                            { "loggingCommand": {} },
                            {
                                "continuationCommand": {
                                    "request": "CONTINUATION_REQUEST_TYPE_WATCH_NEXT",
                                    "token": "ignored"
                                }
                            },
                            {
                                "continuationCommand": {
                                    "request": BROWSE_REQUEST,
                                    "token": token
                                }
                            }
                        ]
                    }
                }
            }
        })
    }

    #[test]
    fn initial_empty_contents() {
        let doc = json!({ "contents": [], "continuations": [] });
        let shelf = initial(&doc).unwrap();
        assert!(shelf.items.is_empty());
        assert_eq!(shelf.count, 0);
        assert_eq!(shelf.cursor, None);
    }

    #[test]
    fn initial_direct_and_unfiltered_items() {
        let doc = json!({
            "contents": [track("1"), track("2"), direct_cont("tok_1")]
        });
        let shelf = initial(&doc).unwrap();
        assert_eq!(shelf.items.len(), 3);
        assert_eq!(shelf.items, doc["contents"].as_array().unwrap().as_slice());
        assert_eq!(shelf.count, 2);
        assert_eq!(shelf.cursor, Some("tok_1"));
    }

    #[test]
    fn initial_command_executor_cursor() {
        let doc = json!({
            "contents": [track("1"), exec_cont("  tok_exec_π  ")]
        });
        let shelf = initial(&doc).unwrap();
        assert_eq!(shelf.items.len(), 2);
        assert_eq!(shelf.count, 1);
        assert_eq!(shelf.cursor, Some("  tok_exec_π  "));
    }

    #[test]
    fn initial_legacy_and_agreement() {
        let legacy_only = json!({
            "contents": [track("1")],
            "continuations": [{ "nextContinuationData": { "continuation": "tok_leg" } }]
        });
        let s1 = initial(&legacy_only).unwrap();
        assert_eq!(s1.count, 1);
        assert_eq!(s1.cursor, Some("tok_leg"));

        let both_agree = json!({
            "contents": [track("1"), direct_cont("tok_same")],
            "continuations": [{ "nextContinuationData": { "continuation": "tok_same" } }]
        });
        let s2 = initial(&both_agree).unwrap();
        assert_eq!(s2.items.len(), 2);
        assert_eq!(s2.count, 1);
        assert_eq!(s2.cursor, Some("tok_same"));
    }

    #[test]
    fn initial_rejects_conflicts_and_malformed() {
        let empty_obj = json!({});
        let empty = initial(&empty_obj).unwrap();
        assert!(empty.items.is_empty());
        assert_eq!(empty.count, 0);
        assert_eq!(empty.cursor, None);
        let cases = [
            json!(null),
            json!({ "contents": null }),
            json!({ "contents": [123] }),
            json!({ "contents": [{}] }),
            json!({ "contents": [{ "unknownRenderer": {} }] }),
            json!({ "contents": [{ "musicResponsiveListItemRenderer": null }] }),
            json!({
                "contents": [{
                    "musicResponsiveListItemRenderer": {},
                    "continuationItemRenderer": {
                        "continuationEndpoint": { "continuationCommand": { "token": "a" } }
                    }
                }]
            }),
            json!({ "contents": [direct_cont("a"), direct_cont("a")] }),
            json!({
                "contents": [{
                    "continuationItemRenderer": {
                        "continuationEndpoint": {
                            "continuationCommand": { "token": "a" },
                            "commandExecutorCommand": {
                                "commands": [{
                                    "continuationCommand": { "request": BROWSE_REQUEST, "token": "a" }
                                }]
                            }
                        }
                    }
                }]
            }),
            json!({
                "contents": [{
                    "continuationItemRenderer": {
                        "continuationEndpoint": {
                            "continuationCommand": {
                                "request": "CONTINUATION_REQUEST_TYPE_SEARCH",
                                "token": "a"
                            }
                        }
                    }
                }]
            }),
            json!({
                "contents": [{
                    "continuationItemRenderer": {
                        "continuationEndpoint": {
                            "commandExecutorCommand": { "commands": [] }
                        }
                    }
                }]
            }),
            json!({
                "contents": [{
                    "continuationItemRenderer": {
                        "continuationEndpoint": {
                            "commandExecutorCommand": {
                                "commands": [
                                    { "continuationCommand": { "request": BROWSE_REQUEST, "token": "a" } },
                                    { "continuationCommand": { "request": BROWSE_REQUEST, "token": "a" } }
                                ]
                            }
                        }
                    }
                }]
            }),
            json!({
                "contents": [{
                    "continuationItemRenderer": {
                        "continuationEndpoint": {
                            "commandExecutorCommand": {
                                "commands": [123]
                            }
                        }
                    }
                }]
            }),
            json!({
                "contents": [direct_cont("tok_a")],
                "continuations": [{ "nextContinuationData": { "continuation": "tok_b" } }]
            }),
            json!({
                "contents": [],
                "continuations": [
                    { "nextContinuationData": { "continuation": "a" } },
                    { "nextContinuationData": { "continuation": "b" } }
                ]
            }),
            json!({ "contents": [], "continuations": null }),
            json!({
                "contents": [],
                "continuations": [{ "nextContinuationData": { "continuation": "a" }, "x": 1 }]
            }),
        ];
        for case in &cases {
            assert_eq!(initial(case), Err(ERR.to_owned()));
        }
    }

    #[test]
    fn token_validation_and_static_errors() {
        let max_ok = "x".repeat(MAX_CURSOR_BYTES);
        let ok_doc = json!({ "contents": [direct_cont(&max_ok)] });
        assert_eq!(initial(&ok_doc).unwrap().cursor, Some(max_ok.as_str()));

        let too_long = "x".repeat(MAX_CURSOR_BYTES + 1);
        for bad in [
            "",
            "   ",
            "\u{00a0}",
            "a\nb",
            "a\rb",
            "a\tb",
            "a\0b",
            "a\x7fb",
            "a\u{0085}b",
            too_long.as_str(),
        ] {
            let doc = json!({ "contents": [direct_cont(bad)] });
            let e = initial(&doc).unwrap_err();
            assert_eq!(e, ERR);
        }

        let secret = json!({ "contents": [direct_cont("bad\nSECRET_VALUE")] });
        let e = initial(&secret).unwrap_err();
        assert_eq!(e, ERR);
        assert!(!e.contains("SECRET_VALUE"));
    }

    #[test]
    fn continuation_actions_path() {
        let doc = json!({
            "onResponseReceivedActions": [
                { "showToastAction": {} },
                {
                    "clickTrackingParams": "abc",
                    "appendContinuationItemsAction": {
                        "continuationItems": [track("3"), exec_cont("tok_next")]
                    }
                }
            ]
        });
        let shelf = continuation(&doc).unwrap();
        assert_eq!(shelf.items.len(), 2);
        assert_eq!(shelf.count, 1);
        assert_eq!(shelf.cursor, Some("tok_next"));

        let empty = json!({
            "onResponseReceivedActions": [
                { "appendContinuationItemsAction": { "continuationItems": [] } }
            ]
        });
        let s = continuation(&empty).unwrap();
        assert!(s.items.is_empty());
        assert_eq!(s.count, 0);
        assert_eq!(s.cursor, None);
    }

    #[test]
    fn endpoint_page_preserves_the_next_cursor_and_rejects_ambiguous_results() {
        let mut doc = json!({
            "onResponseReceivedActions":[{"showToastAction":{}}],
            "onResponseReceivedEndpoints":[{"appendContinuationItemsAction":{
                "continuationItems":[track("1")],
                "continuations":[{"nextContinuationData":{"continuation":"page3+%&"}}]
            }}]
        });
        let result = continuation(&doc).unwrap();
        assert_eq!((result.count, result.cursor), (1, Some("page3+%&")));
        doc["onResponseReceivedEndpoints"][0]["appendContinuationItemsAction"]
            ["continuationItems"] = json!([track("1"), direct_cont("page3+%&")]);
        assert_eq!(continuation(&doc).unwrap().cursor, Some("page3+%&"));
        doc["onResponseReceivedActions"] = doc["onResponseReceivedEndpoints"].clone();
        assert!(continuation(&doc).is_err());
        doc["onResponseReceivedActions"] = json!([]);
        doc["onResponseReceivedEndpoints"][0]["appendContinuationItemsAction"]
            ["continuationItems"] = json!([direct_cont("conflict")]);
        assert!(continuation(&doc).is_err());
    }

    #[test]
    fn artist_and_playlist_pages_cannot_hide_a_second_result() {
        let mut doc = json!({"continuationContents":{"musicShelfContinuation":{"contents":[]}}});
        assert!(track_continuation(&doc, true).is_ok());
        assert!(continuation(&doc).is_err());
        doc["onResponseReceivedEndpoints"] =
            json!([{"appendContinuationItemsAction":{"continuationItems":[]}}]);
        assert!(track_continuation(&doc, true).is_err());
        assert!(continuation(
            &json!({"onResponseReceivedEndpoints":[{"appendContinuationItemsAction":{}}]})
        )
        .is_err());
    }

    #[test]
    fn continuation_contents_path() {
        let doc = json!({
            "onResponseReceivedActions": [{ "unrelatedAction": {} }],
            "continuationContents": {
                "musicPlaylistShelfContinuation": {
                    "contents": [track("4"), direct_cont("tok_4")],
                    "continuations": [{ "nextContinuationData": { "continuation": "tok_4" } }]
                }
            }
        });
        let shelf = continuation(&doc).unwrap();
        assert_eq!(shelf.items.len(), 2);
        assert_eq!(shelf.count, 1);
        assert_eq!(shelf.cursor, Some("tok_4"));
    }

    #[test]
    fn continuation_rejects_both_missing_and_malformed() {
        let cases = [
            json!(null),
            json!({}),
            json!({ "onResponseReceivedActions": [] }),
            json!({ "onResponseReceivedActions": [{ "unrelated": {} }] }),
            json!({ "onResponseReceivedActions": [123] }),
            json!({
                "onResponseReceivedActions": [
                    { "appendContinuationItemsAction": { "continuationItems": [] } },
                    { "appendContinuationItemsAction": { "continuationItems": [] } }
                ]
            }),
            json!({
                "onResponseReceivedActions": [
                    { "appendContinuationItemsAction": { "continuationItems": [] } },
                    "not_an_object"
                ]
            }),
            json!({
                "onResponseReceivedActions": [
                    { "appendContinuationItemsAction": { "continuationItems": [] } }
                ],
                "continuationContents": {
                    "musicPlaylistShelfContinuation": { "contents": [] }
                }
            }),
            json!({ "continuationContents": {} }),
            json!({ "continuationContents": { "otherContinuation": { "contents": [] } } }),
            json!({
                "continuationContents": {
                    "musicPlaylistShelfContinuation": { "contents": [] },
                    "extra": {}
                }
            }),
        ];
        for case in &cases {
            assert_eq!(continuation(case), Err(ERR.to_owned()));
        }
    }
}

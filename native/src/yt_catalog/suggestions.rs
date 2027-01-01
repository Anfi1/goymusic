use super::{super::Reply, Failure};
use serde_json::{json, Value};

pub(super) fn fetch(
    query: &str,
    send: impl FnOnce(Value) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    let raw = send(json!({ "input": query }))?;
    let suggestions = parse(&raw)?;
    Ok(Reply {
        status: Some("ok".into()),
        suggestions: Some(suggestions),
        ..Reply::default()
    })
}

fn parse(raw: &Value) -> Result<Vec<String>, Failure> {
    let root = raw.as_object().ok_or(Failure::Format)?;
    let Some(contents) = root.get("contents") else {
        return Ok(Vec::new());
    };
    let sections = contents.as_array().ok_or(Failure::Format)?;

    let Some(first) = sections.first() else {
        return Ok(Vec::new());
    };

    let Some(section) = first
        .get("searchSuggestionsSectionRenderer")
        .and_then(Value::as_object)
    else {
        return Err(Failure::Format);
    };
    let Some(rows_val) = section.get("contents") else {
        return Ok(Vec::new());
    };
    let rows = rows_val.as_array().ok_or(Failure::Format)?;

    rows.iter().map(parse_row).collect()
}

fn parse_row(row: &Value) -> Result<String, Failure> {
    let content = row
        .get("historySuggestionRenderer")
        .or_else(|| row.get("searchSuggestionRenderer"))
        .ok_or(Failure::Format)?;

    content
        .get("navigationEndpoint")
        .and_then(|endpoint| endpoint.get("searchEndpoint"))
        .and_then(|search| search.get("query"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or(Failure::Format)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expect_ok(res: Result<Reply, Failure>) -> Reply {
        match res {
            Ok(reply) => reply,
            Err(err) => panic!("ожидался Ok, получена ошибка: {err:?}"),
        }
    }

    fn expect_err(res: Result<Reply, Failure>) -> Failure {
        match res {
            Ok(_) => panic!("ожидалась ошибка, получен Ok"),
            Err(err) => err,
        }
    }

    fn suggestion_row(kind: &str, query: &str) -> Value {
        json!({
            kind: {
                "navigationEndpoint": {
                    "searchEndpoint": {
                        "query": query
                    }
                }
            }
        })
    }

    #[test]
    fn sends_unicode_payload_and_preserves_unicode_result() {
        let query = "Город медный 🎸 東京";
        let mut sent = None;

        let reply = expect_ok(fetch(query, |body| {
            sent = Some(body);
            Ok(json!({
                "contents": [{
                    "searchSuggestionsSectionRenderer": {
                        "contents": [
                            suggestion_row("searchSuggestionRenderer", "Кино группа крови 🎸"),
                            suggestion_row("historySuggestionRenderer", "東京事変")
                        ]
                    }
                }]
            }))
        }));

        assert_eq!(sent, Some(json!({ "input": query })));
        assert_eq!(reply.status.as_deref(), Some("ok"));
        assert_eq!(
            reply.suggestions,
            Some(vec!["Кино группа крови 🎸".into(), "東京事変".into()])
        );
    }

    #[test]
    fn preserves_order_duplicates_both_forms_and_ignores_extra_sections() {
        let history_with_feedback = json!({
            "historySuggestionRenderer": {
                "navigationEndpoint": {
                    "searchEndpoint": { "query": "daft punk" }
                },
                "serviceEndpoint": {
                    "feedbackEndpoint": { "feedbackToken": "tok-123" }
                }
            }
        });

        let reply = expect_ok(fetch("daft", |_| {
            Ok(json!({
                "contents": [
                    {
                        "searchSuggestionsSectionRenderer": {
                            "contents": [
                                history_with_feedback,
                                suggestion_row("searchSuggestionRenderer", "daft punk"),
                                suggestion_row("searchSuggestionRenderer", "daft punk alive"),
                                suggestion_row("historySuggestionRenderer", "daft punk homework")
                            ]
                        }
                    },
                    {
                        "searchSuggestionsSectionRenderer": {
                            "contents": [
                                { "musicResponsiveListItemRenderer": {} }
                            ]
                        }
                    }
                ]
            }))
        }));

        assert_eq!(reply.status.as_deref(), Some("ok"));
        assert_eq!(
            reply.suggestions,
            Some(vec![
                "daft punk".into(),
                "daft punk".into(),
                "daft punk alive".into(),
                "daft punk homework".into(),
            ])
        );
    }

    #[test]
    fn empty_arrays_return_empty_suggestions() {
        for payload in [
            json!({}),
            json!({ "contents": [] }),
            json!({ "contents": [{ "searchSuggestionsSectionRenderer": {} }] }),
            json!({ "contents": [{ "searchSuggestionsSectionRenderer": { "contents": [] } }] }),
        ] {
            let reply = expect_ok(fetch("q", |_| Ok(payload)));
            assert_eq!(reply.status.as_deref(), Some("ok"));
            assert_eq!(reply.suggestions, Some(Vec::new()));
        }
    }

    #[test]
    fn unknown_shape_or_malformed_row_returns_format_without_partial_output() {
        let invalid_payloads = [
            json!([]),
            json!({ "contents": "not-an-array" }),
            json!({ "contents": [{ "otherSectionRenderer": { "contents": [] } }] }),
            json!({ "contents": [{ "searchSuggestionsSectionRenderer": { "contents": "bad" } }] }),
            json!({
                "contents": [{
                    "searchSuggestionsSectionRenderer": {
                        "contents": [
                            suggestion_row("searchSuggestionRenderer", "valid"),
                            { "musicResponsiveListItemRenderer": {} }
                        ]
                    }
                }]
            }),
            json!({
                "contents": [{
                    "searchSuggestionsSectionRenderer": {
                        "contents": [
                            suggestion_row("searchSuggestionRenderer", "valid"),
                            {
                                "searchSuggestionRenderer": {
                                    "navigationEndpoint": {
                                        "searchEndpoint": { "query": 42 }
                                    }
                                }
                            }
                        ]
                    }
                }]
            }),
            json!({
                "contents": [{
                    "searchSuggestionsSectionRenderer": {
                        "contents": [
                            { "historySuggestionRenderer": { "navigationEndpoint": {} } }
                        ]
                    }
                }]
            }),
        ];

        for payload in invalid_payloads {
            let err = expect_err(fetch("q", |_| Ok(payload)));
            assert!(
                matches!(err, Failure::Format),
                "ожидался Failure::Format, получено: {err:?}"
            );
        }
    }

    #[test]
    fn propagates_network_failure_intact() {
        let err = expect_err(fetch("q", |_| Err(Failure::Stop("network down".into()))));
        match err {
            Failure::Stop(msg) => assert_eq!(msg, "network down"),
            other => panic!("ожидался Failure::Stop, получено: {other:?}"),
        }
    }
}

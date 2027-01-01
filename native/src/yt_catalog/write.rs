use super::super::{
    check_call, renamable_playlist_id, youtube_channel_id, youtube_resource_id, youtube_video_id,
    CatalogCall, LikeStatus, YtOp, Reply, RpcResult, CANCELLED,
};
use super::{session, transport, Failure};
use crate::stream_disk::Account;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const EDIT: &str = "browse/edit_playlist";
const FAILURE: &str = "YouTube Music did not confirm the change";
const INVALID: &str = "Invalid YouTube Music action";

fn bad_input() -> Failure {
    Failure::Stop(INVALID.into())
}
fn rejected() -> Failure {
    Failure::Stop(FAILURE.into())
}

pub(in crate::catalog) fn dispatch(
    op: &YtOp,
    timeout: Duration,
    call: &CatalogCall,
) -> Option<RpcResult> {
    use YtOp::*;
    if !matches!(
        op,
        AddHistoryItem { .. }
            | CreatePlaylist { .. }
            | EditPlaylist { .. }
            | DeletePlaylist { .. }
            | AddPlaylistItems { .. }
            | RateSong { .. }
            | RatePlaylist { .. }
            | SubscribeArtist { .. }
            | UnsubscribeArtist { .. }
            | SendHomeFeedback { .. }
    ) {
        return None;
    }
    if super::super::youtube_signed_out() {
        return Some(Err(super::super::YOUTUBE_SESSION_EXPIRED.into()));
    }
    let account = Account::current()?;
    let deadline = Instant::now() + timeout;
    let mut dispatched = false;
    let result = if let AddHistoryItem { video_id } = op {
        super::history::record(&account, video_id, call, deadline, &mut dispatched)
    } else {
        execute(op, |path, body| {
            session::request(&account, call, |headers| {
                dispatched = true;
                transport::catalog(
                    transport::Endpoint::Write(path),
                    body,
                    Some(headers),
                    call,
                    deadline,
                )
            })
        })
    };
    if let Err(e) = check_call(call) {
        return Some(Err(e));
    }
    if account.profile().is_none() {
        return Some(Err(CANCELLED.into()));
    }
    finish(result, dispatched)
}

// Резервный обработчик может принять неподдерживаемый профиль только до первой отправки.
// Даже при нечитаемом ответе сервер уже мог создать плейлист или добавить песню.
fn finish(result: Result<Reply, Failure>, dispatched: bool) -> Option<RpcResult> {
    match result {
        Err(Failure::Format) if !dispatched => None,
        Err(Failure::Stop(message)) => Some(Err(message)),
        Err(_) => Some(Err(FAILURE.to_owned())),
        Ok(reply) => Some(Ok(reply)),
    }
}

fn playlist_id(raw: &str) -> Result<&str, Failure> {
    let id = raw.strip_prefix("VL").unwrap_or(raw);
    renamable_playlist_id(id)
        .then_some(id)
        .ok_or_else(bad_input)
}

fn like_endpoint(status: LikeStatus) -> &'static str {
    match status {
        LikeStatus::Like => "like/like",
        LikeStatus::Dislike => "like/dislike",
        LikeStatus::Indifferent => "like/removelike",
    }
}

fn accepted(doc: &Value) -> Result<(), Failure> {
    if !doc.is_object()
        || doc.get("error").is_some()
        || doc.get("status").is_some_and(|s| s != "STATUS_SUCCEEDED")
        || doc["actions"].as_array().into_iter().flatten().any(|a| {
            a.get("showEngagementPanelEndpoint").is_some()
                || a.get("openPopupAction")
                    .is_some_and(|p| p["popupType"] == "DIALOG")
        })
        || doc["alerts"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|a| a["alertRenderer"]["type"] == "ERROR")
    {
        return Err(rejected());
    }
    Ok(())
}

fn confirmation(doc: Value) -> Result<(), Failure> {
    accepted(&doc)?;
    if doc["responseContext"].is_object()
        || doc["status"] == "STATUS_SUCCEEDED"
        || doc["actions"].as_array().is_some_and(|a| !a.is_empty())
    {
        Ok(())
    } else {
        Err(rejected())
    }
}

fn edit_result(doc: Value) -> Result<(), Failure> {
    accepted(&doc)?;
    if doc["status"] == "STATUS_SUCCEEDED" {
        Ok(())
    } else {
        Err(rejected())
    }
}

fn add_to_top(id: &str) -> Value {
    json!({"playlistId":id,"actions":[{"action":"ACTION_SET_ADD_TO_TOP","addToTop":"true"}]})
}

fn execute(
    op: &YtOp,
    mut send: impl FnMut(&'static str, Value) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    use YtOp::*;
    let mut reply = Reply {
        status: Some("ok".into()),
        ..Reply::default()
    };
    match op {
        CreatePlaylist { title } => {
            if title.trim().is_empty() || title.contains(['<', '>']) {
                return Err(bad_input());
            }
            let doc = send(
                "playlist/create",
                json!({"title":title,"description":"","privacyStatus":"PRIVATE"}),
            )?;
            accepted(&doc)?;
            let id = doc["playlistId"].as_str().ok_or_else(rejected)?;
            let id = playlist_id(id).map_err(|_| rejected())?;
            reply.playlist_id = Some(id.to_owned());
            // Создание подтверждено. Ошибка изменения порядка не должна предлагать второе создание.
            reply.success = Some(send(EDIT, add_to_top(id)).and_then(edit_result).is_ok());
        }
        EditPlaylist {
            playlist_id: raw,
            title,
        } => {
            let id = playlist_id(raw)?;
            if title.trim().is_empty() {
                return Err(bad_input());
            }
            edit_result(send(
                EDIT,
                json!({"playlistId":id,"actions":[{"action":"ACTION_SET_PLAYLIST_NAME","playlistName":title}]}),
            )?)?;
        }
        DeletePlaylist { playlist_id: raw } => {
            let id = playlist_id(raw)?;
            confirmation(send("playlist/delete", json!({"playlistId":id}))?)?;
        }
        AddPlaylistItems {
            playlist_id: raw,
            video_ids,
            duplicates,
        } => {
            let id = playlist_id(raw)?;
            if video_ids.is_empty() || video_ids.iter().any(|id| !youtube_video_id(id)) {
                return Err(bad_input());
            }
            let actions = video_ids
                .iter()
                .map(|video| {
                    let mut action = json!({"action":"ACTION_ADD_VIDEO","addedVideoId":video});
                    if *duplicates {
                        action["dedupeOption"] = Value::from("DEDUPE_OPTION_SKIP")
                    }
                    action
                })
                .collect::<Vec<_>>();
            // Участник общего плейлиста может добавлять треки без права менять порядок.
            match send(EDIT, add_to_top(id)) {
                Ok(doc)
                    if doc["status"] == "STATUS_FAILED"
                        && doc.get("error").is_none()
                        && doc.get("actions").is_none()
                        && doc.get("alerts").is_none() => {}
                Ok(doc) => accepted(&doc)?,
                Err(Failure::Playlist) => {}
                Err(Failure::Stop(e)) if e == "YouTube Music: HTTP 403" => {}
                Err(e) => return Err(e),
            }
            edit_result(send(EDIT, json!({"playlistId":id,"actions":actions}))?)?;
        }
        SendHomeFeedback { token } => {
            let doc = send("feedback", json!({"feedbackTokens":[token]}))?;
            accepted(&doc)?;
            if doc["feedbackResponses"][0]["isProcessed"] != true {
                return Err(rejected());
            }
            reply.success = Some(true)
        }
        _ => {
            let (endpoint, body) = match op {
                RateSong { video_id, status } if youtube_video_id(video_id) => (
                    like_endpoint(*status),
                    json!({"target":{"videoId":video_id}}),
                ),
                RatePlaylist {
                    playlist_id,
                    status,
                } => {
                    let id = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
                    if !youtube_resource_id(id) {
                        return Err(bad_input());
                    }
                    (like_endpoint(*status), json!({"target":{"playlistId":id}}))
                }
                SubscribeArtist { channel_id } | UnsubscribeArtist { channel_id }
                    if youtube_channel_id(channel_id) =>
                {
                    let path = if matches!(op, SubscribeArtist { .. }) {
                        "subscription/subscribe"
                    } else {
                        "subscription/unsubscribe"
                    };
                    (path, json!({"channelIds":[channel_id]}))
                }
                _ => return Err(bad_input()),
            };
            let doc = send(endpoint, body)?;
            confirmation(doc)?;
        }
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::super::super::HomeFeedbackToken;
    use super::*;
    #[test]
    fn create_playlist_dispatches_and_optional_add_to_top() {
        let mut calls = Vec::new();
        let res = execute(
            &YtOp::CreatePlaylist {
                title: "Roadtrip".into(),
            },
            |ep, body| {
                calls.push((ep.to_string(), body));
                if ep == "playlist/create" {
                    Ok(json!({"playlistId": "PL123"}))
                } else {
                    Ok(json!({"status": "STATUS_SUCCEEDED"}))
                }
            },
        );
        let Ok(reply) = res else {
            panic!("expected ok")
        };
        assert_eq!(reply.playlist_id.as_deref(), Some("PL123"));
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[0],
            (
                "playlist/create".to_string(),
                json!({"title": "Roadtrip", "description": "", "privacyStatus": "PRIVATE"}),
            )
        );
        assert_eq!(reply.success, Some(true));
        {
            assert_eq!(
                calls[1],
                (
                    "browse/edit_playlist".to_string(),
                    json!({
                        "playlistId": "PL123",
                        "actions": [{"action": "ACTION_SET_ADD_TO_TOP", "addToTop": "true"}]
                    }),
                )
            );
        }
    }

    #[test]
    fn create_playlist_preserves_id_if_add_to_top_fails() {
        let mut calls = Vec::new();
        let res = execute(
            &YtOp::CreatePlaylist {
                title: "Mix".into(),
            },
            |ep, body| {
                calls.push((ep.to_string(), body));
                if ep == "playlist/create" {
                    Ok(json!({"playlistId": "PL123"}))
                } else {
                    Err(Failure::Stop("addToTop failed".into()))
                }
            },
        );
        let Ok(reply) = res else {
            panic!("expected ok")
        };
        assert_eq!(reply.playlist_id.as_deref(), Some("PL123"));
        assert_eq!(calls.len(), 2);
        assert_eq!(reply.success, Some(false));
    }

    #[test]
    fn edit_playlist_strips_vl_and_sets_name() {
        let mut calls = Vec::new();
        let res = execute(
            &YtOp::EditPlaylist {
                playlist_id: "VLPL_EDIT".into(),
                title: "Renamed".into(),
            },
            |ep, body| {
                calls.push((ep.to_string(), body));
                Ok(json!({"status": "STATUS_SUCCEEDED"}))
            },
        );
        assert!(res.is_ok());
        assert_eq!(
            calls,
            vec![(
                "browse/edit_playlist".to_string(),
                json!({
                    "playlistId": "PL_EDIT",
                    "actions": [{"action": "ACTION_SET_PLAYLIST_NAME", "playlistName": "Renamed"}]
                }),
            )]
        );
    }

    #[test]
    fn delete_playlist_strips_vl_and_sends_delete() {
        let mut calls = Vec::new();
        let res = execute(
            &YtOp::DeletePlaylist {
                playlist_id: "VLPL_DEL".into(),
            },
            |ep, body| {
                calls.push((ep.to_string(), body));
                Ok(json!({"status": "STATUS_SUCCEEDED"}))
            },
        );
        assert!(res.is_ok());
        assert_eq!(
            calls,
            vec![(
                "playlist/delete".to_string(),
                json!({"playlistId": "PL_DEL"})
            )]
        );
    }

    #[test]
    fn add_playlist_items_sets_add_to_top_and_adds_videos() {
        let mut calls = Vec::new();
        let res = execute(
            &YtOp::AddPlaylistItems {
                playlist_id: "VLPL_ADD".into(),
                video_ids: vec!["test0000001".into(), "test0000002".into()],
                duplicates: false,
            },
            |ep, body| {
                calls.push((ep.to_string(), body));
                Ok(json!({
                    "status": "STATUS_SUCCEEDED",
                    "playlistEditResults": [
                        {"playlistEditVideoAddedResultData": {"videoId": "test0000001", "setVideoId": "s1"}},
                        {"playlistEditVideoAddedResultData": {"videoId": "test0000002", "setVideoId": "s2"}}
                    ]
                }))
            },
        );
        assert!(res.is_ok());
        assert_eq!(
            calls,
            vec![
                (
                    "browse/edit_playlist".to_string(),
                    json!({
                        "playlistId": "PL_ADD",
                        "actions": [{"action": "ACTION_SET_ADD_TO_TOP", "addToTop": "true"}]
                    }),
                ),
                (
                    "browse/edit_playlist".to_string(),
                    json!({
                        "playlistId": "PL_ADD",
                        "actions": [
                            {"action": "ACTION_ADD_VIDEO", "addedVideoId": "test0000001"},
                            {"action": "ACTION_ADD_VIDEO", "addedVideoId": "test0000002"}
                        ]
                    }),
                ),
            ]
        );
    }

    #[test]
    fn add_playlist_items_duplicates_and_ignores_add_to_top_error() {
        let mut calls = Vec::new();
        let res = execute(
            &YtOp::AddPlaylistItems {
                playlist_id: "PL_ADD".into(),
                video_ids: vec!["test0000001".into()],
                duplicates: true,
            },
            |ep, body| {
                let is_top = body["actions"][0]["action"] == "ACTION_SET_ADD_TO_TOP";
                calls.push((ep.to_string(), body));
                if is_top {
                    Err(Failure::Stop("YouTube Music: HTTP 403".into()))
                } else {
                    Ok(json!({
                        "status": "STATUS_SUCCEEDED",
                        "playlistEditResults": [
                            {"playlistEditVideoAddedResultData": {"videoId": "test0000001", "setVideoId": "s1"}}
                        ]
                    }))
                }
            },
        );
        assert!(res.is_ok());
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[1],
            (
                "browse/edit_playlist".to_string(),
                json!({
                    "playlistId": "PL_ADD",
                    "actions": [{
                        "action": "ACTION_ADD_VIDEO",
                        "addedVideoId": "test0000001",
                        "dedupeOption": "DEDUPE_OPTION_SKIP"
                    }]
                }),
            )
        );
    }

    #[test]
    fn add_playlist_items_add_error_not_resent() {
        let mut calls = Vec::new();
        let res = execute(
            &YtOp::AddPlaylistItems {
                playlist_id: "PL_ADD".into(),
                video_ids: vec!["test0000001".into()],
                duplicates: false,
            },
            |ep, body| {
                let is_top = body["actions"][0]["action"] == "ACTION_SET_ADD_TO_TOP";
                calls.push((ep.to_string(), body));
                if is_top {
                    Ok(json!({"status": "STATUS_SUCCEEDED"}))
                } else {
                    Err(Failure::Stop("add failed".into()))
                }
            },
        );
        assert!(matches!(res, Err(Failure::Stop(_))));
        assert_eq!(calls.len(), 2);
    }
    #[test]
    fn no_fallback_after_dispatch_or_service_error() {
        assert!(finish(Err(Failure::Format), false).is_none());
        for failure in [
            Failure::Format,
            Failure::Playlist,
            Failure::Stop("rate_limited".into()),
            Failure::Stop("timeout".into()),
        ] {
            assert!(matches!(finish(Err(failure), true), Some(Err(_))));
        }
        for op in [
            YtOp::CreatePlaylist {
                title: "Mix".into(),
            },
            YtOp::EditPlaylist {
                playlist_id: "PLone".into(),
                title: "test".into(),
            },
            YtOp::DeletePlaylist {
                playlist_id: "PLone".into(),
            },
            YtOp::AddPlaylistItems {
                playlist_id: "PLone".into(),
                video_ids: vec!["test0000001".into()],
                duplicates: false,
            },
        ] {
            let mut calls = 0;
            let result = execute(&op, |_, _| {
                calls += 1;
                Err(Failure::Stop("rate_limited".into()))
            });
            assert!(matches!(result,Err(Failure::Stop(s)) if s=="rate_limited"));
            assert_eq!(calls, 1);
        }
    }
    #[test]
    fn invalid_target_is_rejected_before_settings_or_writes() {
        for op in [
            YtOp::CreatePlaylist {
                title: "wrong <".into(),
            },
            YtOp::DeletePlaylist {
                playlist_id: "VLLM".into(),
            },
            YtOp::AddPlaylistItems {
                playlist_id: "PL1".into(),
                video_ids: vec![],
                duplicates: false,
            },
            YtOp::AddPlaylistItems {
                playlist_id: "PL1".into(),
                video_ids: vec!["test0000001".into(), "bad".into()],
                duplicates: true,
            },
            YtOp::RateSong {
                video_id: "yandex:123".into(),
                status: LikeStatus::Like,
            },
            YtOp::SubscribeArtist {
                channel_id: "https://invalid.example".into(),
            },
        ] {
            assert!(execute(&op, |_, _| panic!()).is_err());
        }
    }

    #[test]
    fn missing_failed_or_gated_confirmation_is_not_success() {
        for doc in [
            json!({}),
            json!({"status":"STATUS_FAILED"}),
            json!({"actions":[{"showEngagementPanelEndpoint":{}}]}),
            json!({"status":"STATUS_SUCCEEDED","error":{"message":"private response"}}),
            json!({"alerts":[{"alertRenderer":{"type":"ERROR"}}],"status":"STATUS_SUCCEEDED"}),
        ] {
            let result = execute(
                &YtOp::DeletePlaylist {
                    playlist_id: "PLone".into(),
                },
                |_, _| Ok(doc.clone()),
            );
            assert!(matches!(result,Err(Failure::Stop(error)) if error==FAILURE));
        }
    }
    #[test]
    fn ratings_and_subscriptions_use_separate_targets() {
        for (status, path) in [
            (LikeStatus::Like, "like/like"),
            (LikeStatus::Dislike, "like/dislike"),
            (LikeStatus::Indifferent, "like/removelike"),
        ] {
            for (op, key, id) in [
                (
                    YtOp::RateSong {
                        video_id: "test0000001".into(),
                        status,
                    },
                    "videoId",
                    "test0000001",
                ),
                (
                    YtOp::RatePlaylist {
                        playlist_id: "VLPLone".into(),
                        status,
                    },
                    "playlistId",
                    "PLone",
                ),
            ] {
                execute(&op, |p, b| {
                    assert_eq!(p, path);
                    assert_eq!(b, json!({"target":{(key):id}}));
                    Ok(json!({"responseContext":{}}))
                })
                .unwrap();
            }
        }
        let id = "UC1111111111111111111111";
        for (op, path) in [
            (
                YtOp::SubscribeArtist {
                    channel_id: id.into(),
                },
                "subscription/subscribe",
            ),
            (
                YtOp::UnsubscribeArtist {
                    channel_id: id.into(),
                },
                "subscription/unsubscribe",
            ),
        ] {
            execute(&op, |p, b| {
                assert_eq!(p, path);
                assert_eq!(b, json!({"channelIds":[id]}));
                Ok(json!({"actions":[{}]}))
            })
            .unwrap();
        }
    }

    #[test]
    fn delete_accepts_context_but_edit_requires_status() {
        let doc = json!({"responseContext":{}});
        confirmation(doc.clone()).unwrap();
        assert!(edit_result(doc).is_err());
    }

    #[test]
    fn shared_playlist_optional_order_failure_does_not_repeat_add() {
        let op = YtOp::AddPlaylistItems {
            playlist_id: "PLshared".into(),
            video_ids: vec!["test0000001".into()],
            duplicates: false,
        };
        let mut count = 0;
        execute(&op, |_, body| {
            count += 1;
            if count == 1 {
                assert_eq!(body["actions"][0]["action"], "ACTION_SET_ADD_TO_TOP");
                Ok(json!({"status":"STATUS_FAILED"}))
            } else {
                assert_eq!(body["actions"][0]["action"], "ACTION_ADD_VIDEO");
                Ok(json!({"status":"STATUS_SUCCEEDED"}))
            }
        })
        .unwrap();
        assert_eq!(count, 2);
        for error in ["rate_limited", CANCELLED, "YouTube Music unavailable"] {
            let mut attempts = 0;
            assert!(execute(&op, |_, _| {
                attempts += 1;
                Err(Failure::Stop(error.into()))
            })
            .is_err());
            assert_eq!(attempts, 1);
        }
    }

    #[test]
    fn feedback_requires_first_confirmation() {
        let op = YtOp::SendHomeFeedback {
            token: HomeFeedbackToken("fixture".to_owned()),
        };
        for ok in [false, true] {
            let result = execute(&op, |p, b| {
                assert_eq!(p, "feedback");
                assert_eq!(b, json!({"feedbackTokens":["fixture"]}));
                Ok(json!({"feedbackResponses":[{"isProcessed":ok},{"isProcessed":true}]}))
            });
            assert_eq!(result.is_ok_and(Reply::home_feedback_confirmed), ok);
        }
    }
}

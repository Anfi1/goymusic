use super::{no_session, resolve_user_data_dir, CatalogCall, EntityTrack, Row, CANCELLED};
use serde_json::Value;
use std::time::{Duration, Instant};

mod account;
mod album;
mod artist;
mod channel;
mod comments;
pub(super) use comments::read as comments;
mod confirmed;
mod discography;
pub(super) mod discovery;
mod history;
mod home;
mod library;
pub(crate) use library::{Batch as LibraryBatch, Feed as LibraryFeed, List as LibraryList};
pub(super) mod lyrics;
mod playlist;
mod playlists;
mod public;
mod search;
mod track_info;
pub(crate) use search::Pages as SearchPages;
mod startup;
mod suggestions;
pub(super) use session::{browser_scope, parse_profile_bytes};
pub(super) use startup::startup_read;
pub(crate) use startup::AccountMenu;

mod liked;
mod liked_item;
mod session;
mod shelf;
pub(super) use liked::{read as liked_page, LikedRoute};
pub(super) use shelf::valid_cursor as valid_playlist_cursor;

mod panel;
mod plan;
pub(super) mod playback;
mod transport;
mod write;
pub(super) use write::dispatch as write;

#[derive(Clone, Debug)]
enum Failure {
    Stop(String),
    Playlist,
    Format,
}

pub(super) fn guest_allowed(
    call: &CatalogCall,
    generation: u64,
    data: &std::path::Path,
) -> Result<bool, String> {
    let no_worker = no_session(call)?;
    let no_usable_profile = crate::offline_start::can_skip_load_auth(data)
        || super::youtube_signed_out()
        || browser_scope(data).is_none();
    Ok(no_usable_profile && crate::stream_disk::guest_available(generation, data, no_worker))
}

fn resolve_recommendation_plan(
    video: Option<&str>,
    context: Option<&str>,
    signed_in: bool,
) -> Result<plan::Plan, String> {
    let mut plan =
        plan::plan(video, context).ok_or("Invalid YouTube Music recommendation target")?;
    if plan.primary == "MLCT" && !signed_in {
        plan = plan::plan(video, None).ok_or(super::YOUTUBE_SESSION_EXPIRED)?;
    }
    Ok(plan)
}

fn finish_recommendations(
    result: Result<Vec<Row>, Failure>,
    sent: bool,
) -> Result<Option<Vec<EntityTrack>>, String> {
    let mut tracks = match result {
        Ok(rows) => rows,
        // Резерв оставляем только для старого профиля до отправки первого запроса.
        Err(Failure::Format) if !sent => return Ok(None),
        Err(Failure::Format) => return Err(panel::INVALID_PANEL.into()),
        Err(Failure::Playlist) => return Err("YouTube Music playlist unavailable".into()),
        Err(Failure::Stop(message)) => return Err(message),
    };
    let mut choose = crate::shuffle_index();
    for end in (1..tracks.len()).rev() {
        tracks.swap(end, choose(end));
    }
    Ok(Some(
        tracks.into_iter().filter_map(Row::entity_track).collect(),
    ))
}

pub(super) fn recommendations(
    video: Option<&str>,
    context: Option<&str>,
    generation: u64,
    call: &CatalogCall,
) -> Result<Option<Vec<EntityTrack>>, String> {
    let account = crate::stream_disk::Account::current();
    let data = account.is_none().then(resolve_user_data_dir).transpose()?;
    let current = || -> Result<bool, String> {
        super::check_call(call)?;
        if generation != crate::stream_disk::session_generation() {
            return Err(CANCELLED.into());
        }
        if let Some(account) = &account {
            return account
                .profile()
                .map(|_| true)
                .ok_or_else(|| CANCELLED.into());
        }
        guest_allowed(call, generation, data.as_deref().ok_or(CANCELLED)?)
    };
    if !current()? {
        return Ok(None);
    }
    let plan = resolve_recommendation_plan(video, context, account.is_some())?;
    let deadline = Instant::now() + Duration::from_secs(35);
    let mut sent = false;
    let result = collect(&plan, video, |body, cursor| {
        if let Some(account) = &account {
            return session::request(account, call, |headers| {
                sent = true;
                transport::next(body, cursor, call, deadline, Some(headers))
            });
        }
        if !current().map_err(Failure::Stop)? {
            return Err(Failure::Stop(CANCELLED.into()));
        }
        sent = true;
        let reply = transport::next(body, cursor, call, deadline, None);
        if !current().map_err(Failure::Stop)? {
            return Err(Failure::Stop(CANCELLED.into()));
        }
        reply
    });
    if !current()? {
        return Err(CANCELLED.into());
    }
    let tracks = finish_recommendations(result, sent)?;
    if !current()? {
        return Err(CANCELLED.into());
    }
    Ok(tracks)
}

fn collect(
    plan: &plan::Plan,
    video: Option<&str>,
    fetch: impl FnMut(&Value, Option<&str>) -> Result<Value, Failure>,
) -> Result<Vec<Row>, Failure> {
    collect_panels(plan, video, false, fetch)
}

const RESPONSE_LISTS: [&str; 3] = [
    "onResponseReceivedActions",
    "onResponseReceivedCommands",
    "onResponseReceivedEndpoints",
];

// У одной страницы могут быть команды разных панелей. Разбираем только контейнеры команд.
fn continuation_commands(doc: &Value) -> Result<Vec<&Value>, Failure> {
    fn visit<'a>(
        list: &'a Value,
        depth: u8,
        budget: &mut usize,
        out: &mut Vec<&'a Value>,
    ) -> Result<(), Failure> {
        if list.is_null() {
            return Ok(());
        }
        if depth > 8 {
            return Err(Failure::Format);
        }
        let entries = list.as_array().ok_or(Failure::Format)?;
        *budget = budget.checked_sub(entries.len()).ok_or(Failure::Format)?;
        for row in entries {
            if row.is_null() {
                continue;
            }
            if !row.is_object() {
                return Err(Failure::Format);
            }
            if let Some(command) = row
                .get("appendContinuationItemsAction")
                .or_else(|| row.get("reloadContinuationItemsCommand"))
            {
                if !command.is_object()
                    || (!command["targetId"].is_null() && !command["targetId"].is_string())
                {
                    return Err(Failure::Format);
                }
                if !command["slot"]
                    .as_str()
                    .is_some_and(|s| s.ends_with("_HEADER"))
                {
                    out.push(command);
                }
            }
            if let Some(children) = row["commandExecutorCommand"].get("commands") {
                visit(children, depth + 1, budget, out)?;
            }
        }
        Ok(())
    }
    let mut budget = 512;
    let mut out = Vec::new();
    // Сравниваем только целые списки из разных полей ответа. Внутри очереди повторы допустимы.
    let mut groups: Vec<std::ops::Range<usize>> = Vec::new();
    for key in RESPONSE_LISTS {
        if let Some(list) = doc.get(key) {
            let start = out.len();
            visit(list, 0, &mut budget, &mut out)?;
            if groups.iter().any(|g| out[g.clone()] == out[start..]) {
                out.truncate(start);
            } else {
                groups.push(start..out.len());
            }
        }
    }
    Ok(out)
}

fn collect_panels(
    plan: &plan::Plan,
    video: Option<&str>,
    playlist: bool,
    mut fetch: impl FnMut(&Value, Option<&str>) -> Result<Value, Failure>,
) -> Result<Vec<Row>, Failure> {
    let mut rows = Vec::new();
    let mut cursor_history: Vec<String> = Vec::new();
    let mut fallback = plan.fallback.as_deref();
    let mut body = transport::radio_body(video, &plan.primary);
    let mut limit = plan.limit;
    let pages = if playlist { 256 } else { 8 };
    for page_index in 0..pages {
        let cursor = cursor_history.last().map(String::as_str);
        let page = fetch(&body, cursor).and_then(|doc| {
            panel::parse(&doc, cursor.is_some()).map_err(|_| {
                // Успешный ответ без очереди для альбома. Пробуем радио этого трека.
                if !playlist
                    && cursor.is_none()
                    && fallback.is_some()
                    && doc["contents"].is_object()
                    && doc.get("error").is_none()
                {
                    Failure::Playlist
                } else {
                    Failure::Format
                }
            })
        });
        let next = match page {
            Ok(page) => {
                rows.extend(page.tracks);
                page.cursor
            }
            Err(e) if playlist => return Err(e),
            Err(e @ Failure::Stop(_)) => return Err(e),
            Err(_) if !rows.is_empty() => break,
            Err(Failure::Playlist) if fallback.is_some() => None,
            Err(e) => return Err(e),
        };
        // Как в get_watch_playlist, последнюю страницу отдаем целиком.
        if rows.len() >= limit {
            break;
        }
        if let Some(token) = next.filter(|token| !cursor_history.contains(token)) {
            if playlist && (cursor_history.len() + 1 >= pages || rows.len() >= 50_000) {
                return Err(Failure::Stop("Playlist limit reached".into()));
            }
            // При пустой выдаче оставляем один запрос для радио по треку.
            if page_index + 2 < pages || !rows.is_empty() || fallback.is_none() {
                cursor_history.push(token);
                continue;
            }
        }
        if let Some(default) = fallback.take().filter(|_| rows.is_empty()) {
            body = transport::radio_body(video, default);
            cursor_history.clear();
            limit = 50;
        } else {
            break;
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SEED: &str = "testSong123";

    #[test]
    fn cancelled_guest_request_cannot_trigger_a_fallback() {
        let call = CatalogCall::new();
        call.cancel();
        let data = tempfile::tempdir().unwrap();
        assert_eq!(guest_allowed(&call, 0, data.path()), Err(CANCELLED.into()));
    }

    fn first(count: usize, token: &str) -> Value {
        let item =
            json!({"playlistPanelVideoRenderer":{"videoId":SEED,"title":{"simpleText":"one"}}});
        let rows = vec![item; count];
        json!({"contents":{"singleColumnMusicWatchNextResultsRenderer":{
            "tabbedRenderer":{"watchNextTabbedResultsRenderer":{"tabs":[
                {"tabRenderer":{"content":{"musicQueueRenderer":{"content":{
                    "playlistPanelRenderer":{"contents": rows,"continuations":[{"nextRadioContinuationData":{"continuation":token}}]}
                }}}}}
            ]}}
        }}})
    }

    #[test]
    fn fallback_panel_uses_the_same_list_and_never_retries_account_errors() {
        let response = playlist::read("VLOLAK5demo", Some(1), None, |endpoint, body| {
            if matches!(endpoint, transport::Endpoint::Browse(None)) {
                return Err(Failure::Playlist);
            }
            assert!(matches!(endpoint, transport::Endpoint::Radio(None)));
            assert_eq!(body["playlistId"], "OLAK5demo");
            let mut doc = first(2, "unused");
            let panel = &mut doc["contents"]["singleColumnMusicWatchNextResultsRenderer"]
                ["tabbedRenderer"]["watchNextTabbedResultsRenderer"]["tabs"][0]["tabRenderer"]
                ["content"]["musicQueueRenderer"]["content"]["playlistPanelRenderer"];
            panel["title"] = json!("Fixture album");
            Ok(doc)
        })
        .unwrap();
        assert_eq!(response.title.as_deref(), Some("Fixture album"));
        assert_eq!(response.track_count, Some(2));

        for id in ["VLPLdemo", "OLAK5demo", "SE"] {
            for reason in ["rate_limited", super::super::YOUTUBE_SESSION_EXPIRED] {
                let err = playlist::read(id, None, None, |target, _| {
                    assert!(matches!(target, transport::Endpoint::Browse(None)));
                    Err(Failure::Stop(reason.into()))
                });
                assert!(matches!(err,Err(Failure::Stop(msg)) if msg==reason));
            }
        }
        for (id, cursor) in [
            ("MPLAUCtest", None),
            ("VLLRYRfixture", None),
            ("PLdemo", Some("next")),
        ] {
            let result = playlist::read(id, None, cursor, |target, _| {
                assert!(matches!(target, transport::Endpoint::Browse(_)));
                Err(Failure::Playlist)
            });
            assert!(matches!(result, Err(Failure::Playlist)));
        }
    }

    #[test]
    fn radio_playlist_keeps_order_and_duplicates_without_seed_or_shuffle() {
        for (limit, expected) in [(None, 3), (Some(0), 3), (Some(1), 1)] {
            let mut calls = 0;
            let response = playlist::read("VLRDCLAKdemo",limit,None,|target,body|{
                calls+=1;
                assert_eq!(body["playlistId"],"RDCLAKdemo");
                assert!(body.get("videoId").is_none());
                if calls==1 {
                    assert!(matches!(target,transport::Endpoint::Radio(None)));
                    return Ok(first(1,"a"));
                }
                assert!(matches!(target,transport::Endpoint::Radio(Some("a"))));
                Ok(json!({"continuationContents":{"playlistPanelContinuation":{"contents":[
                    {"playlistPanelVideoRenderer":{"videoId":"testSong124","title":{"simpleText":"two"}}},
                    {"playlistPanelVideoRenderer":{"videoId":SEED,"title":{"simpleText":"one"}}}
                ]}}}))
            }).unwrap();
            assert_eq!(response.track_count, Some(expected));
            let tracks = response.tracks.unwrap();
            assert_eq!(tracks[0].id.as_deref(), Some(SEED));
            if expected == 3 {
                assert_eq!(tracks[1].id.as_deref(), Some("testSong124"));
                assert_eq!(tracks[2].id.as_deref(), Some(SEED));
            }
        }
        for code in ["rate_limited", super::super::YOUTUBE_SESSION_EXPIRED] {
            let result = playlist::read("RDfixture", None, None, |target, _| {
                if matches!(target, transport::Endpoint::Radio(None)) {
                    return Ok(first(1, "a"));
                }
                Err(Failure::Stop(code.into()))
            });
            assert!(matches!(result,Err(Failure::Stop(reason)) if reason==code));
        }
    }

    #[test]
    fn cursor_cycle_stops_and_keeps_both_pages() {
        let plan = plan::plan(Some(SEED), None).unwrap();
        let mut calls = 0;
        let rows = collect(&plan, Some(SEED), |_,cursor|{
            calls += 1;
            if calls == 1 {return Ok(first(1,"a"))}
            assert_eq!(cursor,Some("a"));
            Ok(json!({"continuationContents":{"playlistPanelContinuation":{
                "contents":[{"playlistPanelVideoRenderer":{"videoId":"testSong124","title":{"simpleText":"two"}}}],
                "continuations":[{"nextContinuationData":{"continuation":"a"}}]
            }}}))
        }).unwrap();
        assert_eq!(calls, 2);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].title.as_deref(), Some("two"));
    }

    #[test]
    fn unavailable_custom_playlist_uses_single_seed_fallback() {
        let plan = plan::plan(Some(SEED), Some("PLabc")).unwrap();
        for empty in [true, false] {
            let mut calls = 0;
            let rows = collect(&plan, Some(SEED), |body, cursor| {
                calls += 1;
                assert_eq!(cursor, None);
                if calls == 1 {
                    assert_eq!(body["playlistId"], "RDAMPLPLabc");
                    if empty {
                        return Ok(first(0, ""));
                    }
                    return Err(Failure::Playlist);
                }
                assert_eq!(body["playlistId"], "RDAMVMtestSong123");
                Ok(first(51, "ignored"))
            })
            .unwrap();
            assert_eq!(rows.len(), 51);
            assert_eq!(calls, 2);
        }
    }

    #[test]
    fn missing_album_panel_or_exhausted_empty_pages_use_seed_once() {
        let plan = plan::plan(Some(SEED), Some("PLabc")).unwrap();
        for empty_pages in [0, 7] {
            let mut primary = 0;
            let mut singles = 0;
            let rows = collect(&plan, Some(SEED), |body, cursor| {
                if body["playlistId"] == "RDAMPLPLabc" {
                    primary += 1;
                    assert!(primary <= 8);
                    return match (empty_pages, cursor) {
                        (0, _) => Ok(json!({"contents":{}})),
                        (_, None) => Ok(first(0, "1")),
                        _ => Ok(json!({"continuationContents":{"playlistPanelContinuation":{
                            "contents":[], "continuations":[{"nextRadioContinuationData":{
                                "continuation":primary.to_string()
                            }}]
                        }}})),
                    };
                }
                singles += 1;
                assert_eq!(body["playlistId"], "RDAMVMtestSong123");
                assert_eq!(cursor, None);
                Ok(first(51, "ignored"))
            })
            .unwrap();
            assert_eq!(primary, empty_pages.max(1));
            assert_eq!(singles, 1);
            assert_eq!(rows.len(), 51);
        }
        for doc in [json!({"contents":{},"error":{"code":429}}), json!({})] {
            let mut calls = 0;
            let response = collect(&plan, Some(SEED), |_, _| {
                calls += 1;
                Ok(doc.clone())
            });
            assert!(matches!(response, Err(Failure::Format)));
            assert_eq!(calls, 1);
        }
        for err in [
            Failure::Format,
            Failure::Stop(super::super::YOUTUBE_SESSION_EXPIRED.into()),
        ] {
            let mut calls = 0;
            let result = collect(&plan, Some(SEED), |_, _| {
                calls += 1;
                Err(err.clone())
            });
            assert!(result.is_err());
            assert_eq!(calls, 1);
        }
    }

    #[test]
    fn stop_does_not_retry_and_cancellation_drops_partial_results() {
        let plan = plan::plan(Some(SEED), Some("PLabc")).unwrap();
        for (error, partial) in [
            ("rate_limited", false),
            (CANCELLED, true),
            ("rate_limited", true),
            (super::super::CLOSED, true),
        ] {
            let mut calls = 0;
            let result = collect(&plan, Some(SEED), |_, _| {
                calls += 1;
                if partial && calls == 1 {
                    return Ok(first(1, "abc"));
                }
                Err(Failure::Stop(error.into()))
            });
            assert_eq!(calls, 1 + usize::from(partial));
            assert!(matches!(result,Err(Failure::Stop(e)) if e == error));
        }
    }

    #[test]
    fn guest_mlct_falls_back_to_video_radio_or_requires_session() {
        let with_video = resolve_recommendation_plan(Some(SEED), Some("MLCT"), false).unwrap();
        assert_eq!(with_video.primary, format!("RDAMVM{SEED}"));
        assert!(with_video.fallback.is_none());

        let signed_in = resolve_recommendation_plan(Some(SEED), Some("MLCT"), true).unwrap();
        assert_eq!(signed_in.primary, "MLCT");

        assert_eq!(
            resolve_recommendation_plan(None, Some("MLCT"), false),
            Err(super::super::YOUTUBE_SESSION_EXPIRED.into())
        );
        assert_eq!(
            resolve_recommendation_plan(Some("bad!"), None, false),
            Err("Invalid YouTube Music recommendation target".into())
        );
    }

    #[test]
    fn format_error_only_allows_fallback_before_first_request() {
        assert!(matches!(
            finish_recommendations(Err(Failure::Format), false),
            Ok(None)
        ));
        assert_eq!(
            finish_recommendations(Err(Failure::Format), true).unwrap_err(),
            panel::INVALID_PANEL
        );
    }

    #[test]
    fn recommendations_cancel_on_stale_session_generation() {
        let current = crate::stream_disk::session_generation();
        let stale = current.wrapping_add(1);
        let result = recommendations(Some(SEED), None, stale, &CatalogCall::new());
        assert_eq!(result.unwrap_err(), CANCELLED);
    }
}

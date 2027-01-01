use super::super::{check_call, CatalogCall, LyricLine, LyricsData, CANCELLED};
use super::transport::Endpoint;
use super::{resolve_user_data_dir, session, track_info, transport, Failure};
use crate::stream_disk::Account;
use serde_json::{json, Value};
use std::time::Instant;

fn browse_id(doc: &Value) -> Option<&str> {
    let tabs = doc.pointer("/contents/singleColumnMusicWatchNextResultsRenderer/tabbedRenderer/watchNextTabbedResultsRenderer/tabs")?;
    tabs.as_array()?.iter().find_map(|tab| {
        let tab = &tab["tabRenderer"];
        if tab.get("unselectable").is_some() {
            return None;
        }
        let endpoint = tab
            .get("endpoint")
            .filter(|e| e.get("browseEndpoint").is_some())
            .or_else(|| tab.get("navigationEndpoint"))?;
        let browse = &endpoint["browseEndpoint"];
        let page = &browse["browseEndpointContextSupportedConfigs"]
            ["browseEndpointContextMusicConfig"]["pageType"];
        if page != "MUSIC_PAGE_TYPE_TRACK_LYRICS" {
            return None;
        }
        browse["browseId"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control))
    })
}

fn parse(doc: &Value) -> Option<LyricsData> {
    let source = Some("ytmusic".to_owned());
    let timed=doc.pointer("/contents/elementRenderer/newElement/type/componentType/model/timedLyricsModel/lyricsData/timedLyricsData");
    if let Some(rows) = timed.and_then(Value::as_array) {
        if rows.len() > 16384 {
            return None;
        }
        let mut lines = Vec::with_capacity(rows.len());
        let mut size = 0;
        let mut vocal = false;
        let mut synced = true;
        for row in rows {
            let text = row["lyricLine"].as_str()?.trim();
            size += text.len();
            if size > 1024 * 1024 {
                return None;
            }
            let start = &row["cueRange"]["startTimeMilliseconds"];
            let time_ms = start
                .as_u64()
                .or_else(|| start.as_str()?.parse::<u64>().ok());
            synced &= time_ms.is_some();
            vocal |= !text.is_empty() && text != "♪";
            lines.push(LyricLine {
                time_ms,
                text: text.to_owned(),
            });
        }
        if !vocal {
            return Some(LyricsData {
                instrumental: true,
                source,
                ..LyricsData::default()
            });
        }
        if synced {
            lines.sort_by_key(|l| l.time_ms);
        } else {
            for line in &mut lines {
                line.time_ms = None;
            }
        }
        return Some(LyricsData {
            source,
            lines,
            synced,
            instrumental: false,
        });
    }
    let sections = doc
        .pointer("/contents/sectionListRenderer/contents")?
        .as_array()?;
    let runs = sections.iter().find_map(|v| {
        v.pointer("/musicDescriptionShelfRenderer/description/runs")?
            .as_array()
    })?;
    let text: String = runs.iter().filter_map(|v| v["text"].as_str()).collect();
    let data = LyricsData::from_text(source, false, None, Some(text.trim()));
    (!data.lines.is_empty()).then_some(data)
}

fn fetch(
    video: &str,
    mut load: impl FnMut(Endpoint<'_>, Value) -> Result<Value, Failure>,
) -> Result<Option<LyricsData>, Failure> {
    let panel = load(Endpoint::TrackPanel, track_info::panel_body(video))?;
    let Some(id) = browse_id(&panel) else {
        return Ok(None);
    };
    let body = json!({"browseId":id});
    drop(panel);
    Ok(parse(&load(Endpoint::Lyrics, body)?))
}

pub(in super::super) fn read(
    video: &str,
    call: &CatalogCall,
    deadline: Instant,
) -> Result<Option<LyricsData>, String> {
    let generation = crate::stream_disk::session_generation();
    let account = Account::current();
    let result = fetch(video, |endpoint, body| {
        let send = |headers: Option<&ureq::http::HeaderMap>| {
            transport::catalog(endpoint, body, headers, call, deadline)
        };
        if let Some(account) = &account {
            return session::request(account, call, |headers| send(Some(headers)));
        }
        let current = || {
            check_call(call).map_err(Failure::Stop)?;
            let data = resolve_user_data_dir().map_err(Failure::Stop)?;
            if !super::guest_allowed(call, generation, &data).map_err(Failure::Stop)? {
                return Err(Failure::Stop(CANCELLED.into()));
            }
            Ok(())
        };
        current()?;
        let r = send(None);
        current()?;
        r
    });
    result.map_err(|e| match e {
        Failure::Stop(msg) => msg,
        _ => "YouTube Music lyrics unavailable".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn timed(rows: Value) -> Value {
        json!({"contents":{"elementRenderer":{"newElement":{"type":{"componentType":{"model":{
            "timedLyricsModel":{"lyricsData":{"timedLyricsData":rows}}
        }}}}}}})
    }
    #[test]
    fn exact_timestamps_mixed_and_instrumental() {
        let mut rows = json!([
            {"lyricLine":"Sample B","cueRange":{"startTimeMilliseconds":"949"}},
            {"lyricLine":"Sample A","cueRange":{"startTimeMilliseconds":20}}]);
        let result = parse(&timed(rows.clone())).unwrap();
        assert!(result.synced && result.lines[1].time_ms == Some(949));
        rows[1]["cueRange"] = Value::Null;
        let plain = parse(&timed(rows)).unwrap();
        assert!(!plain.synced && plain.lines.iter().all(|l| l.time_ms.is_none()));
        assert!(
            parse(&timed(
                json!([{"lyricLine":"♪","cueRange":{"startTimeMilliseconds":1}}])
            ))
            .unwrap()
            .instrumental
        );
    }

    #[test]
    fn looks_up_lyrics_tab_by_type_and_reads_description_runs() {
        let tab = |kind: &str| {
            json!({"tabRenderer":{"navigationEndpoint":{"browseEndpoint":{
            "browseId":"MPLYdemo","browseEndpointContextSupportedConfigs":{"browseEndpointContextMusicConfig":{"pageType":kind}}}}}})
        };
        let mut disabled = tab("MUSIC_PAGE_TYPE_TRACK_LYRICS");
        disabled["tabRenderer"]["unselectable"] = json!(true);
        disabled["tabRenderer"]["navigationEndpoint"]["browseEndpoint"]["browseId"] =
            json!("disabled");
        let doc = json!({"contents":{"singleColumnMusicWatchNextResultsRenderer":{"tabbedRenderer":{
            "watchNextTabbedResultsRenderer":{"tabs":[tab("MUSIC_PAGE_TYPE_TRACK_RELATED"),disabled,tab("MUSIC_PAGE_TYPE_TRACK_LYRICS")]}}}}});
        let data=fetch("tracktest01",|ep,body| match ep {
            Endpoint::TrackPanel=>{assert_eq!(body["videoId"],"tracktest01"); Ok(doc.clone())},
            Endpoint::Lyrics=>{assert_eq!(body["browseId"],"MPLYdemo");
              Ok(json!({"contents":{"sectionListRenderer":{"contents":[{"musicDescriptionShelfRenderer":{"description":{"runs":[{"text":"Sample "},{"text":"data"}]}}}]}}}))},
            _=>unreachable!()
        }).unwrap().unwrap();
        assert_eq!(data.lines[0].text, "Sample data");
        assert!(!data.synced);
        assert!(fetch("tracktest01", |ep, _| {
            assert!(matches!(ep, Endpoint::TrackPanel));
            Ok(json!({}))
        })
        .unwrap()
        .is_none());
    }
}

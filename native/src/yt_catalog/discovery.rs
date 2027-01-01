use super::super::{HomeItemRow, MixRow, Reply, SectionRow};
use super::home::{browse_id, play_endpoint, runs, text, thumbnail};
use super::Failure;
use serde_json::{json, Value};

use super::shelf::{appended, page_rows, BROWSE_REQUEST};

use super::super::{CatalogCall, HomePage, HomeSection, YtOp, WaveStation, CANCELLED};
use std::collections::{HashSet, VecDeque};
use std::time::{Duration, Instant};

const MAX_CONTINUATIONS: usize = 8;

#[derive(Clone)]
pub(crate) struct Feed {
    pub mixed: bool,
    pub generation: u64,
    deadline: Instant,
    pending: VecDeque<Cursor>,
    seen: HashSet<String>,
}

impl std::fmt::Debug for Feed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Feed")
            .field("mixed", &self.mixed)
            .field("pending", &self.pending.len())
            .finish()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Batch {
    pub stations: Vec<WaveStation>,
    pub releases: HomePage,
    pub more: Option<Box<Feed>>,
    owner: Option<Owner>,
}

impl Feed {
    pub fn new(mixed: bool) -> Self {
        Self {
            mixed,
            generation: crate::stream_disk::session_generation(),
            deadline: Instant::now() + Duration::from_secs(if mixed { 30 } else { 45 }),
            pending: VecDeque::new(),
            seen: HashSet::new(),
        }
    }

    pub fn first(&self) -> bool {
        self.seen.is_empty()
    }

    fn extend(&mut self, next: Box<[Cursor]>) {
        for cursor in next.into_vec() {
            if self.seen.len() >= MAX_CONTINUATIONS {
                break;
            }
            if self.seen.insert(cursor.token.clone()) {
                self.pending.push_back(cursor);
            }
        }
    }

    pub fn read(mut self) -> Result<Batch, String> {
        let page = self.pending.pop_front();
        let initial = page.is_none();
        let owner = page.as_ref().and_then(|p| p.owner.clone());
        let op = if self.mixed {
            YtOp::GetMixedForYou { page }
        } else {
            YtOp::GetExploreReleases { page }
        };
        let call = CatalogCall::new();
        let remaining = self
            .deadline
            .checked_duration_since(Instant::now())
            .ok_or(CANCELLED)?;
        if self.generation != crate::stream_disk::session_generation() {
            return Err(CANCELLED.into());
        }
        // Старый API возвращает только первую страницу. Повторять ее вместо продолжения нельзя.
        let mut reply = if initial {
            super::startup_read(&op, remaining, &call)
                .transpose()?
                .ok_or("YouTube Music discovery unavailable")?
        } else {
            // Неизвестный формат одной полки не отменяет независимые продолжения.
            super::startup_read(&op, remaining, &call)
                .transpose()?
                .unwrap_or_default()
        };
        if !initial && self.generation != crate::stream_disk::session_generation() {
            return Err(CANCELLED.into());
        }
        self.extend(std::mem::take(&mut reply.native_discovery));
        let stations = if self.mixed {
            super::super::mix_stations(&mut reply)
        } else {
            Vec::new()
        };
        let releases = if self.mixed {
            HomePage::default()
        } else {
            super::super::release_page(reply)
        };
        let more = (!self.pending.is_empty()
            && self.generation == crate::stream_disk::session_generation())
        .then(|| Box::new(self));
        Ok(Batch {
            stations,
            releases,
            owner,
            more,
        })
    }
}

impl Batch {
    pub fn append_stations(&mut self, stations: &mut Vec<WaveStation>) -> bool {
        let seen: HashSet<_> = stations
            .iter()
            .filter(|s| s.source == "youtube")
            .map(|s| s.id.as_str())
            .collect();
        let mut extra = std::mem::take(&mut self.stations);
        let mut added = HashSet::new();
        extra.retain(|row| !seen.contains(row.id.as_str()) && added.insert(row.id.clone()));
        if extra.is_empty() {
            return false;
        }
        let at = stations
            .iter()
            .rposition(|r| r.source == "youtube")
            .map_or(0, |p| p + 1);
        stations.splice(at..at, extra);
        true
    }

    pub fn append_releases(&mut self, sections: &mut Vec<HomeSection>) -> bool {
        let mut changed = false;
        let mut seen: HashSet<_> = sections
            .iter()
            .flat_map(|s| s.items.iter().map(|r| r.id.clone()))
            .collect();
        for mut section in self.releases.sections.drain(..) {
            let original = section.items.first().map(|r| r.id.clone());
            section.items.retain(|row| seen.insert(row.id.clone()));
            let Some(first) = section.items.first() else {
                continue;
            };
            if let Some(Owner::Release(title, id)) = &self.owner {
                // На экране порядок секций отличается от порядка в ответе.
                if let Some(prior) = sections.iter_mut().find(|row| {
                    row.title == *title && row.items.first().is_some_and(|item| item.id == *id)
                }) {
                    prior.items.extend(section.items);
                    changed = true;
                    continue;
                }
            }
            // Первая порция могла целиком состоять из повторов. Создаем полку при первом новом альбоме.
            let anchor = match &self.owner {
                Some(Owner::Release(_, id)) => Some(id),
                _ => original.as_ref(),
            };
            if let Some(more) = &mut self.more {
                for cursor in &mut more.pending {
                    if let Some(Owner::Release(title, id)) = &mut cursor.owner {
                        if *title == section.title && Some(&*id) == anchor {
                            id.clone_from(&first.id);
                        }
                    }
                }
            }
            // Как и при первой загрузке, исходная первая полка остается последней.
            sections.insert(sections.len().saturating_sub(1), section);
            changed = true;
        }
        changed
    }
}

#[derive(Clone, Debug)]
enum Owner {
    Mixes,
    Release(String, String),
}

#[derive(Clone)]
pub(crate) struct Cursor {
    token: String,
    owner: Option<Owner>,
    generation: u64,
}

impl Cursor {
    fn new(token: &str, owner: Option<Owner>) -> Self {
        Self {
            token: token.to_owned(),
            owner,
            generation: crate::stream_disk::session_generation(),
        }
    }
}

pub(super) fn fetch(
    mixed: bool,
    page: Option<&Cursor>,
    browse: impl FnOnce(Value, Option<&str>) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    let id = if mixed {
        "FEmusic_mixed_for_you"
    } else {
        "FEmusic_new_releases"
    };
    if page.is_some_and(|p| p.generation != crate::stream_disk::session_generation()) {
        return Err(Failure::Stop(CANCELLED.into()));
    }
    let doc = browse(json!({"browseId":id}), page.map(|p| p.token.as_str()))?;
    let owner = page.and_then(|p| p.owner.as_ref());
    let (list, key) = if page.is_none() {
        (
            &doc["contents"]["singleColumnBrowseResultsRenderer"]["tabs"][0]["tabRenderer"]
                ["content"]["sectionListRenderer"],
            "contents",
        )
    } else if let Some(action) = appended(&doc).map_err(|_| Failure::Format)? {
        (action, "continuationItems")
    } else {
        let body = &doc["continuationContents"];
        let (list, key) = match (
            body.get("sectionListContinuation"),
            body.get("gridContinuation"),
            body.get("musicShelfContinuation"),
        ) {
            (Some(list), None, None) if owner.is_none() => (list, "contents"),
            (None, Some(list), None) if owner.is_some() => (list, "items"),
            (None, None, Some(list)) if owner.is_some() => (list, "contents"),
            _ => return Err(Failure::Format),
        };
        if super::shelf::is_empty_terminal_continuation(list, key) {
            return Ok(Reply::default());
        }
        (list, key)
    };
    let (rows, token) = page_rows(list, key, BROWSE_REQUEST)?;
    let mut reply = Reply::default();
    let mut next = Vec::new();
    if let Some(token) = token {
        next.push(Cursor::new(token, owner.cloned()));
    }
    if mixed {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut recognized = rows.is_empty();
        if owner.is_some() {
            recognized |= append_mixes(rows, &mut out, &mut seen);
        } else {
            for (grid, items) in shelves(rows) {
                recognized |= append_mixes(items, &mut out, &mut seen);
                if let Some(token) = grid_cursor(grid).filter(|_| next.len() < MAX_CONTINUATIONS) {
                    next.push(Cursor::new(token, Some(Owner::Mixes)));
                }
            }
        }
        if !recognized {
            return Err(Failure::Format);
        }
        reply.mixes = Some(out)
    } else if let Some(Owner::Release(title, _)) = owner {
        let cards = release_items(rows);
        if cards.is_empty() && !rows.is_empty() {
            return Err(Failure::Format);
        }
        reply.sections = Some(vec![SectionRow {
            title: Some(title.clone()),
            items: cards,
            category: None,
            home_role: None,
        }]);
    } else {
        reply.sections = Some(release_sections(rows, &mut next)?);
    }
    reply.native_discovery = next.into_boxed_slice();
    Ok(reply)
}

fn grid_cursor(grid: &Value) -> Option<&str> {
    let key = if grid["items"]
        .as_array()
        .is_some_and(|items| !items.is_empty())
    {
        "items"
    } else {
        "contents"
    };
    // Поврежденный указатель продолжения не должен скрывать уже полученные карточки.
    page_rows(grid, key, BROWSE_REQUEST).ok()?.1
}

pub(super) fn artwork(data: &Value) -> String {
    for flat in [false, true] {
        let url = thumbnail(data, flat);
        if !url.is_empty() {
            return url.into();
        }
    }
    data["thumbnail"]["thumbnails"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find_map(|t| text(&t["url"]))
        .unwrap_or_default()
        .into()
}

pub(super) fn is_artist_id(id: &str) -> bool {
    id.starts_with("UC") || id.starts_with("Fv")
}

struct Card<'a> {
    data: &'a Value,
    title: &'a str,
    subtitle: &'a [Value],
    browse: Option<&'a str>,
    video: Option<&'a str>,
    playlist: Option<&'a str>,
}

pub(super) fn card_data(item: &Value) -> Option<&Value> {
    [
        "musicTwoRowItemRenderer",
        "musicResponsiveListItemRenderer",
        "musicMultiRowListItemRenderer",
    ]
    .into_iter()
    .find_map(|key| item.get(key).filter(|data| data.is_object()))
}

pub(super) fn card_field<'a>(data: &'a Value, key: &str, index: usize) -> &'a Value {
    let field = &data[key];
    if !runs(field).is_empty() || !field["simpleText"].is_null() {
        return field;
    }
    let column = &data["flexColumns"][index];
    let row = column
        .get("musicResponsiveListItemFlexColumnRenderer")
        .unwrap_or(&column["musicResponsiveListItemRendererFlexColumnRenderer"]);
    &row["text"]
}

pub(super) fn browse_targets(data: &Value) -> impl Iterator<Item = &str> {
    let run = &card_field(data, "title", 0)["runs"][0];
    [
        &data["navigationEndpoint"],
        &run["navigationEndpoint"],
        &data["onTap"],
    ]
    .into_iter()
    .filter_map(browse_id)
}

fn card(item: &Value) -> Option<Card<'_>> {
    let data = card_data(item)?;
    let heading = card_field(data, "title", 0);
    let run = &heading["runs"][0];
    let title = text(&run["text"]).or_else(|| text(&heading["simpleText"]))?;
    let nav = [&data["navigationEndpoint"], &run["navigationEndpoint"]];
    let browse = nav.into_iter().find_map(browse_id);
    let video = nav
        .into_iter()
        .find_map(|e| text(&e["watchEndpoint"]["videoId"]))
        .or_else(|| text(&data["playlistItemData"]["videoId"]));
    let playlist = nav
        .into_iter()
        .find_map(|e| text(&e["watchEndpoint"]["playlistId"]))
        .or_else(|| {
            nav.into_iter()
                .find_map(|e| text(&e["watchPlaylistEndpoint"]["playlistId"]))
        });
    let (video, playlist) = if browse.is_none() && video.is_none() && playlist.is_none() {
        let tap = &data["onTap"];
        let play =
            if tap.get("watchEndpoint").is_some() || tap.get("watchPlaylistEndpoint").is_some() {
                tap
            } else {
                play_endpoint(data)
            };
        (
            text(&play["watchEndpoint"]["videoId"]),
            text(&play["watchPlaylistEndpoint"]["playlistId"])
                .or_else(|| text(&play["watchEndpoint"]["playlistId"])),
        )
    } else {
        (video, playlist)
    };
    Some(Card {
        data,
        title,
        subtitle: runs(card_field(data, "subtitle", 1)),
        browse,
        video,
        playlist,
    })
}

fn format_explore_release(item: Card<'_>) -> Option<HomeItemRow> {
    let Card {
        data,
        title,
        subtitle: subtitle_runs,
        browse: browse_id,
        video: video_id,
        playlist: playlist_id,
    } = item;
    let title = title.to_owned();

    let (kind, identifier) = if let Some(vid) = video_id {
        ("song", vid)
    } else if let Some(bid) = browse_id.filter(|id| id.starts_with("MPRE")) {
        ("album", bid)
    } else if let Some(bid) = browse_id.filter(|id| is_artist_id(id)) {
        ("artist", bid)
    } else if let Some(id) = playlist_id.or(browse_id) {
        ("playlist", id)
    } else {
        return None;
    };

    let mut artist_names = Vec::new();
    let mut artist_ids = Vec::new();
    for run in subtitle_runs {
        if let Some(aid) = text(&run["navigationEndpoint"]["browseEndpoint"]["browseId"])
            .filter(|id| is_artist_id(id))
        {
            artist_names.push(Some(
                run.get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            ));
            artist_ids.push(Some(aid.to_string()));
        }
    }

    let default_type = match kind {
        "song" => "Song",
        "album" => "Album",
        "artist" => "Artist",
        _ => "Playlist",
    };
    let display_type = subtitle_runs
        .first()
        .filter(|r| !r["navigationEndpoint"].is_object())
        .and_then(|r| text(&r["text"]))
        .unwrap_or(default_type);

    let thumb_url = artwork(data);
    let resolved_playlist_id = playlist_id.or(match kind {
        "album" | "playlist" => browse_id,
        _ => None,
    });
    let album_id = browse_id.filter(|id| id.starts_with("MPRE"));
    let description = if artist_names.is_empty() {
        Some(
            subtitle_runs
                .iter()
                .filter_map(|r| r.get("text").and_then(Value::as_str))
                .collect::<String>(),
        )
    } else {
        None
    };

    Some(HomeItemRow {
        id: Some(identifier.to_string()),
        item_type: Some(kind.to_string()),
        display_type: Some(display_type.to_string()),
        title: Some(title),
        artists: artist_names,
        artist_ids,
        thumb_url: Some(thumb_url),
        video_id: video_id.map(str::to_string),
        playlist_id: resolved_playlist_id.map(str::to_string),
        browse_id: browse_id.map(str::to_string),
        album_id: album_id.map(str::to_string),
        description,
        ..HomeItemRow::default()
    })
}

fn shelves(sections: &[Value]) -> impl Iterator<Item = (&Value, &[Value])> {
    sections
        .iter()
        .flat_map(|section| {
            section["itemSectionRenderer"]["contents"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_else(|| std::slice::from_ref(section))
        })
        .filter_map(|s| {
            let grid = [
                "gridRenderer",
                "musicCarouselShelfRenderer",
                "musicShelfRenderer",
            ]
            .into_iter()
            .find_map(|key| s.get(key).filter(|v| v.is_object()))?;
            let items = grid["items"].as_array();
            let rows = items
                .filter(|a| !a.is_empty())
                .or_else(|| grid["contents"].as_array())
                .or(items)?;
            Some((grid, rows.as_slice()))
        })
}

fn release_items(items: &[Value]) -> Vec<HomeItemRow> {
    items
        .iter()
        .filter_map(card)
        .filter_map(format_explore_release)
        .collect()
}

#[cfg(test)]
fn releases(sections: &[Value]) -> Result<Vec<SectionRow>, Failure> {
    release_sections(sections, &mut Vec::new())
}

fn release_sections(
    sections: &[Value],
    next: &mut Vec<Cursor>,
) -> Result<Vec<SectionRow>, Failure> {
    let mut out = Vec::new();
    let mut recognized = sections.is_empty();
    for (grid, items) in shelves(sections) {
        let title = text(&grid["header"]["gridHeaderRenderer"]["title"]["runs"][0]["text"])
            .or_else(|| {
                text(
                    &grid["header"]["musicCarouselShelfBasicHeaderRenderer"]["title"]["runs"][0]
                        ["text"],
                )
            })
            .or_else(|| text(&grid["title"]["runs"][0]["text"]))
            .unwrap_or("New Releases");
        let cards = release_items(items);
        recognized |= items.is_empty() || !cards.is_empty();
        if !cards.is_empty() {
            if let (Some(key), Some(id)) = (
                grid_cursor(grid).filter(|_| next.len() < MAX_CONTINUATIONS),
                cards[0].id.as_ref(),
            ) {
                next.push(Cursor::new(
                    key,
                    Some(Owner::Release(title.to_owned(), id.clone())),
                ));
            }
            out.push(SectionRow {
                title: Some(title.into()),
                items: cards,
                category: None,
                home_role: None,
            });
        }
    }
    recognized.then_some(out).ok_or(Failure::Format)
}

#[cfg(test)]
fn mixes(sections: &[Value]) -> Result<Vec<MixRow>, Failure> {
    let mut out = Vec::new();
    let mut recognized = sections.is_empty();
    let mut seen = std::collections::HashSet::new();
    for (_, items) in shelves(sections) {
        recognized |= append_mixes(items, &mut out, &mut seen);
    }
    recognized.then_some(out).ok_or(Failure::Format)
}

fn append_mixes<'a>(
    items: &'a [Value],
    out: &mut Vec<MixRow>,
    seen: &mut std::collections::HashSet<&'a str>,
) -> bool {
    let mut recognized = items.is_empty();
    for row in items {
        let Some(item) = card(row) else { continue };
        let id = if let Some(browse) = item.browse {
            recognized = true;
            if let Some(id) = browse.strip_prefix("VL") {
                id
            } else if let Some(id) = super::playlist::public_id(browse) {
                id
            } else {
                continue;
            }
        } else if let Some(id) = item.playlist {
            recognized = true;
            // В карточке микса watchEndpoint может указывать и первую песню.
            if item.video.is_some()
                && (row.get("musicTwoRowItemRenderer").is_none()
                    || !item.data["playlistItemData"]["videoId"].is_null()
                    || !item.data["navigationEndpoint"]["watchEndpoint"]
                        ["watchEndpointMusicSupportedConfigs"]
                        .is_null())
            {
                continue;
            }
            id.strip_prefix("VL").unwrap_or(id)
        } else {
            recognized |= item.video.is_some();
            continue;
        };
        if id.len() > 256 || !super::super::youtube_resource_id(id) {
            continue;
        }
        if id == "LM" || !seen.insert(id) {
            continue;
        }
        out.push(MixRow {
            playlist_id: Some(id.into()),
            title: Some(item.title.into()),
            thumb_url: Some(artwork(item.data)),
        });
    }
    recognized
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn releases_parses_grid_and_carousel_variants() {
        let sections = vec![
            json!({
                "gridRenderer": {
                    "header": {"gridHeaderRenderer": {"title": {"runs": [{"text": "Albums"}]}}},
                    "items": [
                        {
                            "musicTwoRowItemRenderer": {
                                "title": {"runs": [{"text": "Midnight"}]},
                                "subtitle": {
                                    "runs": [
                                        {"text": "EP"},
                                        {"text": " - "},
                                        {"text": "Artist A", "navigationEndpoint": {"browseEndpoint": {"browseId": "UC111"}}},
                                        {"text": "Artist B", "navigationEndpoint": {"browseEndpoint": {"browseId": "Fv222"}}}
                                    ]
                                },
                                "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_abc"}},
                                "thumbnailRenderer": {
                                    "musicThumbnailRenderer": {
                                        "thumbnail": {
                                            "thumbnails": [
                                                {"url": "https://img/small"},
                                                {"url": "https://img/large"},
                                                {"url": ""}
                                            ]
                                        }
                                    }
                                }
                            }
                        },
                        {
                            "musicTwoRowItemRenderer": {
                                "title": {"runs": [{"text": "Broken"}]}
                            }
                        }
                    ]
                }
            }),
            json!({
                "musicCarouselShelfRenderer": {
                    "contents": [
                        {
                            "musicResponsiveListItemRenderer": {
                                "flexColumns": [
                                    {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Track 1"}]}}},
                                    {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Single"}, {"text": " 2026"}]}}}
                                ],
                                "playlistItemData": {"videoId": "vid123"},
                                "thumbnail": {"thumbnails": [{"url": "https://img/t1"}]}
                            }
                        },
                        {
                            "musicTwoRowItemRenderer": {
                                "title": {"runs": [{"text": "Some Artist"}]},
                                "navigationEndpoint": {"browseEndpoint": {"browseId": "UC999"}}
                            }
                        },
                        {
                            "musicTwoRowItemRenderer": {
                                "title": {"runs": [{"text": "Some Playlist", "navigationEndpoint": {"watchPlaylistEndpoint": {"playlistId": "PL777"}}}]},
                                "subtitle": {"runs": [{"text": "Curated", "navigationEndpoint": {"browseEndpoint": {"browseId": "VL1"}}}]}
                            }
                        }
                    ]
                }
            }),
            json!({"gridRenderer": {"items": []}}),
        ];

        let res = releases(&sections).unwrap();
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].title.as_deref(), Some("Albums"));
        assert_eq!(res[0].items.len(), 1);

        let album = &res[0].items[0];
        assert_eq!(album.id.as_deref(), Some("MPREb_abc"));
        assert_eq!(album.item_type.as_deref(), Some("album"));
        assert_eq!(album.display_type.as_deref(), Some("EP"));
        assert_eq!(album.title.as_deref(), Some("Midnight"));
        assert_eq!(
            album.artists,
            vec![Some("Artist A".into()), Some("Artist B".into())]
        );
        assert_eq!(
            album.artist_ids,
            vec![Some("UC111".into()), Some("Fv222".into())]
        );
        assert_eq!(album.thumb_url.as_deref(), Some("https://img/large"));
        assert_eq!(album.playlist_id.as_deref(), Some("MPREb_abc"));
        assert_eq!(album.album_id.as_deref(), Some("MPREb_abc"));
        assert_eq!(album.description, None);

        assert_eq!(res[1].title.as_deref(), Some("New Releases"));
        assert_eq!(res[1].items.len(), 3);

        let song = &res[1].items[0];
        assert_eq!(song.item_type.as_deref(), Some("song"));
        assert_eq!(song.video_id.as_deref(), Some("vid123"));
        assert_eq!(song.display_type.as_deref(), Some("Single"));
        assert_eq!(song.description.as_deref(), Some("Single 2026"));
        assert_eq!(song.thumb_url.as_deref(), Some("https://img/t1"));

        let artist = &res[1].items[1];
        assert_eq!(artist.item_type.as_deref(), Some("artist"));
        assert_eq!(artist.display_type.as_deref(), Some("Artist"));
        assert_eq!(artist.playlist_id, None);
        assert_eq!(artist.thumb_url.as_deref(), Some(""));

        let pl = &res[1].items[2];
        assert_eq!(pl.item_type.as_deref(), Some("playlist"));
        assert_eq!(pl.id.as_deref(), Some("PL777"));
        assert_eq!(pl.playlist_id.as_deref(), Some("PL777"));
        assert_eq!(pl.display_type.as_deref(), Some("Playlist"));
    }

    #[test]
    fn unfamiliar_items_use_fallback_and_likes_only_is_empty() {
        let broken = json!({"gridRenderer":{"items":[{"unknownRenderer":{}}]}});
        assert!(matches!(
            mixes(std::slice::from_ref(&broken)),
            Err(Failure::Format)
        ));
        assert!(matches!(releases(&[broken]), Err(Failure::Format)));
        let liked = json!({"gridRenderer":{"items":[{"musicTwoRowItemRenderer":{
            "title":{"runs":[{"text":"Likes"}]},"navigationEndpoint":{"browseEndpoint":{"browseId":"VLLM"}}
        }}]}});
        assert!(mixes(std::slice::from_ref(&liked)).unwrap().is_empty());
        let next = json!({"musicCarouselShelfRenderer":{
            "header":{"musicCarouselShelfBasicHeaderRenderer":{"title":{"runs":[{"text":"Music"}]}}},
            "contents":[{"musicTwoRowItemRenderer":{"title":{"runs":[{"text":"Garden","navigationEndpoint":{"watchEndpoint":{"playlistId":"RDA"}}}]}}}]
        }});
        let rows = mixes(&[liked, next.clone(), next.clone()]).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].playlist_id.as_deref(), Some("RDA"));
        assert_eq!(
            releases(&[next]).unwrap()[0].title.as_deref(),
            Some("Music")
        );
    }

    #[test]
    fn continuation_budget_covers_all_shelves_and_repeated_tokens() {
        let mut feed = Feed::new(false);
        feed.extend(vec![Cursor::new("one", None), Cursor::new("one", None)].into());
        assert_eq!(feed.pending.len(), 1);
        feed.pending.pop_front();
        feed.extend(
            (0..20)
                .map(|i| Cursor::new(&format!("page{i}"), None))
                .collect(),
        );
        assert_eq!(feed.pending.len(), MAX_CONTINUATIONS - 1);
        assert!(!feed.first());
        let mut old = Cursor::new("old", None);
        old.generation = u64::MAX;
        assert!(matches!(
            fetch(false, Some(&old), |_, _| panic!("stale request")),
            Err(Failure::Stop(_))
        ));
    }

    fn release_batch(title: &str, ids: &[&str]) -> Batch {
        let rows: Vec<_> = ids
            .iter()
            .map(|id| flat(id, json!({"browseEndpoint":{"browseId":id}})))
            .collect();
        let data = json!({"gridRenderer":{"title":{"runs":[{"text":title}]},"items":rows}});
        let page = crate::catalog::release_page(Reply {
            sections: Some(releases(&[data]).unwrap()),
            ..Reply::default()
        });
        Batch {
            owner: None,
            stations: Vec::new(),
            releases: page,
            more: None,
        }
    }

    #[test]
    fn extra_shelves_keep_first_shelf_last_and_use_the_correct_same_name_owner() {
        let mut sections = release_batch("New", &["MPREone"]).releases.sections;
        let mut page = release_batch("New", &["MPREone", "MPREtwo", "MPREtwo"]);
        let mut feed = Feed::new(false);
        feed.extend(
            vec![Cursor::new(
                "next",
                Some(Owner::Release("New".into(), "MPREone".into())),
            )]
            .into(),
        );
        page.more = Some(Box::new(feed));
        assert!(page.append_releases(&mut sections));
        assert_eq!(sections.len(), 2);
        let mut second = release_batch("New", &["MPREtwo", "MPREthree"]);
        second.owner = page.more.unwrap().pending.pop_front().unwrap().owner;
        assert!(second.append_releases(&mut sections));
        assert_eq!(sections[0].items.len(), 2);
        assert_eq!(sections[0].items[1].id, "MPREthree");
        assert_eq!(sections[1].items[0].id, "MPREone");
    }

    #[test]
    fn hidden_duplicate_shelf_appears_when_its_continuation_has_new_albums() {
        let mut sections = release_batch("Recent", &["MPREone"]).releases.sections;
        let mut duplicate = release_batch("Extra", &["MPREone"]);
        assert!(!duplicate.append_releases(&mut sections));
        let mut page = release_batch("Extra", &["MPREtwo"]);
        let owner = Owner::Release("Extra".into(), "MPREone".into());
        page.owner = Some(owner.clone());
        let mut more = Feed::new(false);
        more.extend(vec![Cursor::new("third", Some(owner))].into());
        page.more = Some(Box::new(more));
        assert!(page.append_releases(&mut sections));
        let mut third = release_batch("Extra", &["MPREthree"]);
        third.owner = page.more.unwrap().pending.pop_front().unwrap().owner;
        assert!(third.append_releases(&mut sections));
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].title, "Extra");
        assert_eq!(sections[0].items.len(), 2);
        assert_eq!(sections[1].title, "Recent");
    }

    #[test]
    fn subsequent_mixes_stay_with_youtube_and_do_not_displace_other_providers() {
        let station = |id: &str, source: &str| WaveStation {
            id: id.into(),
            source: source.into(),
            title: id.into(),
            thumb_url: Default::default(),
        };
        let mut current = vec![station("one", "youtube"), station("two", "soundcloud")];
        let mut batch = release_batch("New", &["MPREone"]);
        batch.stations = vec![
            station("one", "youtube"),
            station("two", "youtube"),
            station("two", "youtube"),
        ];
        assert!(batch.append_stations(&mut current));
        assert_eq!(current.len(), 3);
        assert_eq!(current[1].id, "two");
        assert_eq!(current[1].source, "youtube");
        assert_eq!(current[2].source, "soundcloud");
    }

    fn flat(title: &str, endpoint: Value) -> Value {
        json!({"musicResponsiveListItemRenderer":{
            "flexColumns":[{"musicResponsiveListItemFlexColumnRenderer":{"text":{"runs":[{"text":title,"navigationEndpoint":endpoint}]}}}]
        }})
    }

    #[test]
    fn discovery_handles_wrapped_grids_and_list_rows_without_mixing_artist_or_track_ids() {
        let local = |title: &str, id: &str| flat(title, json!({"browseEndpoint":{"browseId":id}}));
        let sections = [json!({"itemSectionRenderer":{"contents":[
            {"gridRenderer":{"items":[local("Favorites","VLLM"),local("Set","VLRDSet")]}},
            {"musicShelfRenderer":{"title":{"runs":[{"text":"More"}]},"contents":[
                local("Artist","UCabc"),local("Album","MPREab"),
                flat("Song",json!({"watchEndpoint":{"videoId":"track","playlistId":"wrong"}})),
                flat("Duplicate",json!({"watchPlaylistEndpoint":{"playlistId":"RDSet"}})),
                {"musicMultiRowListItemRenderer":{"title":{"simpleText":"Extended"},"navigationEndpoint":{"browseEndpoint":{"browseId":"VLRDextra"}}}}
            ]}}
        ]}})];
        let rows = mixes(&sections).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].playlist_id.as_deref(), Some("RDSet"));
        assert_eq!(rows[1].title.as_deref(), Some("Extended"));
        let sections = releases(&sections).unwrap();
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[1].items[1].item_type.as_deref(), Some("album"));
        assert_eq!(sections[1].items[2].id.as_deref(), Some("track"));
    }

    #[test]
    fn discovery_uses_overlay_for_missing_destination_and_keeps_album_navigation() {
        let mut mix = flat("Hidden", Value::Null);
        let overlay = json!({"musicItemThumbnailOverlayRenderer":{"content":{"musicPlayButtonRenderer":{
            "playNavigationEndpoint":{"watchPlaylistEndpoint":{"playlistId":"RDplay"}}
        }}}});
        mix["musicResponsiveListItemRenderer"]["overlay"] = overlay.clone();
        let album = json!({"musicTwoRowItemRenderer":{"title":{"runs":[{"text":"Album"}]},
            "navigationEndpoint":{"browseEndpoint":{"browseId":"MPREalbum"}},"overlay":overlay}});
        let list = [json!({"gridRenderer":{"items":[album,mix]}})];
        let rows = mixes(&list).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title.as_deref(), Some("Hidden"));
        let sections = releases(&list).unwrap();
        assert_eq!(sections[0].items[0].id.as_deref(), Some("MPREalbum"));
        assert_eq!(sections[0].items[1].playlist_id.as_deref(), Some("RDplay"));
    }

    #[test]
    fn playlist_navigation_wins_over_the_first_video_but_song_and_browse_links_are_not_mixes() {
        let start = json!({"watchEndpoint":{"videoId":"start","playlistId":"RDanother"}});
        let grid = |items: Value| json!({"gridRenderer":{"items":items}});
        let unsupported = grid(json!([
            flat(
                "Wrong",
                json!({"browseEndpoint":{"browseId":"FEmusic_home"}})
            ),
            flat("Song", start.clone()),
            flat("Album", json!({"browseEndpoint":{"browseId":"MPREone"}}))
        ]));
        assert!(mixes(&[unsupported]).unwrap().is_empty());
        let row = |nav: Value| {
            json!({"musicTwoRowItemRenderer":{
                "title":{"simpleText":"Playlist"},"navigationEndpoint":nav,"onTap":start
            }})
        };
        let rows = mixes(&[grid(json!([
            row(json!({"browseEndpoint":{"browseId":"VLRDmix"}})),
            row(start.clone())
        ]))])
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].playlist_id.as_deref(), Some("RDmix"));
        assert_eq!(rows[1].playlist_id.as_deref(), Some("RDanother"));
    }

    #[test]
    fn mixes_strips_vl_skips_lm_and_handles_empty() {
        assert!(mixes(&[]).unwrap().is_empty());

        let sections = vec![json!({
            "gridRenderer": {
                "items": [
                    {
                        "musicTwoRowItemRenderer": {
                            "title": {"runs": [{"text": "My Mix 1"}]},
                            "navigationEndpoint": {"browseEndpoint": {"browseId": "VLRDCLAK1"}},
                            "thumbnailRenderer": {
                                "musicThumbnailRenderer": {
                                    "thumbnail": {"thumbnails": [{"url": "https://a"}, {"url": "https://b"}]}
                                }
                            }
                        }
                    },
                    {
                        "musicTwoRowItemRenderer": {
                            "title": {"runs": [{"text": "Liked"}]},
                            "navigationEndpoint": {"browseEndpoint": {"browseId": "VLLM"}}
                        }
                    },
                    {
                        "musicTwoRowItemRenderer": {
                            "title": {"runs": [{"text": "Mix 2"}]},
                            "navigationEndpoint": {"watchPlaylistEndpoint": {"playlistId": "RDAMPL2"}}
                        }
                    },
                    {"otherRenderer": {}}
                ]
            }
        })];

        let res = mixes(&sections).unwrap();
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].playlist_id.as_deref(), Some("RDCLAK1"));
        assert_eq!(res[0].title.as_deref(), Some("My Mix 1"));
        assert_eq!(res[0].thumb_url.as_deref(), Some("https://b"));

        assert_eq!(res[1].playlist_id.as_deref(), Some("RDAMPL2"));
        assert_eq!(res[1].title.as_deref(), Some("Mix 2"));
        assert_eq!(res[1].thumb_url.as_deref(), Some(""));
    }
}

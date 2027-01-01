use super::super::{
    check_call, parse_library_item, CatalogCall, EntityTrack, HomeItem, LibraryTab, YtOp,
    Reply, Row, CANCELLED,
};
use super::discovery::{artwork, browse_targets, card_data, card_field, is_artist_id};
use super::transport::{self, Endpoint};
use super::{home, liked_item, panel, playlists, Failure};
use serde_json::Value;
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub(crate) enum List {
    Cards(LibraryTab),
    Subscriptions,
    Songs,
}

impl List {
    fn browse_id(self) -> &'static str {
        match self {
            Self::Cards(LibraryTab::Playlists) => playlists::BROWSE_ID,
            Self::Cards(LibraryTab::Albums) => "FEmusic_liked_albums",
            Self::Cards(LibraryTab::Artists) => "FEmusic_library_corpus_track_artists",
            Self::Subscriptions => "FEmusic_library_corpus_artists",
            Self::Songs => "FEmusic_liked_videos",
        }
    }

    fn extend(self, items: &[Value], rows: &mut Vec<Row>) -> Result<(), Failure> {
        if matches!(self, Self::Songs) {
            rows.extend(liked_item::saved_songs(items).map_err(|_| Failure::Format)?);
            return Ok(());
        }
        for item in items {
            if item.get("continuationItemRenderer").is_some() {
                continue;
            }
            let row = match self {
                Self::Cards(LibraryTab::Playlists) => {
                    let Some(row) = playlist(item)? else { continue };
                    row
                }
                Self::Cards(LibraryTab::Albums) => album(card_data(item).ok_or(Failure::Format)?)?,
                Self::Cards(LibraryTab::Artists) | Self::Subscriptions => artist(
                    card_data(item).ok_or(Failure::Format)?,
                    matches!(self, Self::Subscriptions),
                )?,
                Self::Songs => unreachable!(),
            };
            rows.push(row);
        }
        Ok(())
    }
}

#[cfg(test)]
fn fetch(
    op: &YtOp,
    request: impl FnMut(Endpoint<'_>, Value) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    fetch_page(op, request, None)
}

pub(super) fn fetch_page(
    op: &YtOp,
    mut request: impl FnMut(Endpoint<'_>, Value) -> Result<Value, Failure>,
    pager: Option<&mut playlists::Pager>,
) -> Result<Reply, Failure> {
    let (list, limit) = match op {
        YtOp::ShuffleLibrarySongs => {
            let mut body = transport::radio_body(None, "MLCT");
            body["params"] = Value::from("wAEB8gECKAE=");
            let doc = request(Endpoint::TrackPanel, body)?;
            let panel = panel::parse(&doc, false).map_err(|_| Failure::Format)?;
            return Ok(Reply {
                status: Some("ok".into()),
                tracks: Some(panel.tracks),
                audio_playlist_id: Some("MLCT".into()),
                ..Reply::default()
            });
        }
        YtOp::GetLibrary { tab, limit } => (List::Cards(*tab), limit),
        YtOp::GetLibraryRaw {
            tab: "subscriptions",
            limit,
        } => (List::Subscriptions, limit),
        YtOp::GetLibraryRaw {
            tab: "songs",
            limit,
        } => (List::Songs, limit),
        _ => return Err(Failure::Format),
    };
    let limit = limit.unwrap_or(25);
    let mut rows = Vec::new();
    if limit > 0 {
        let grid = matches!(
            list,
            List::Cards(LibraryTab::Albums | LibraryTab::Playlists)
        );
        if let Some(pager) = pager {
            let mut parsed = false;
            let response = pager.read(
                list.browse_id(),
                grid,
                |body, cursor| request(Endpoint::Browse(cursor), body),
                |items| {
                    list.extend(items, &mut rows)?;
                    parsed = true;
                    Ok(true)
                },
            );
            // Повтор или испорченный курсор завершает список после уже разобранных строк.
            if !parsed || !matches!(response, Err(Failure::Format)) {
                response?;
            }
        } else {
            playlists::walk(
                list.browse_id(),
                grid,
                |body, cursor| request(Endpoint::Browse(cursor), body),
                |items| {
                    list.extend(items, &mut rows)?;
                    Ok(rows.len() < limit)
                },
            )?;
            rows.truncate(limit);
        }
    }
    Ok(Reply {
        status: Some("ok".into()),
        items: Some(rows),
        ..Reply::default()
    })
}

#[derive(Clone)]
pub(crate) struct Feed {
    list: List,
    generation: u64,
    pages: usize,
    pager: playlists::Pager,
}

impl std::fmt::Debug for Feed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LibraryFeed")
            .field("list", &self.list)
            .field("pages", &self.pages)
            .finish()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Batch {
    pub items: Vec<HomeItem>,
    pub songs: Vec<EntityTrack>,
    pub next: Option<Feed>,
}

impl Feed {
    pub fn new(list: List) -> Self {
        Self {
            list,
            generation: crate::stream_disk::session_generation(),
            pages: 0,
            pager: playlists::Pager::default(),
        }
    }

    pub fn current(&self) -> bool {
        self.generation == crate::stream_disk::session_generation()
    }

    pub fn read(mut self, call: CatalogCall) -> Result<Batch, String> {
        check_call(&call)?;
        if !self.current() {
            return Err(CANCELLED.into());
        }
        // Этот лимит читает только старый обработчик первой страницы.
        let limit = Some(100);
        let operation = match self.list {
            List::Cards(tab) => YtOp::GetLibrary { tab, limit },
            List::Songs => YtOp::GetLibraryRaw {
                tab: "songs",
                limit,
            },
            List::Subscriptions => YtOp::GetLibraryRaw {
                tab: "subscriptions",
                limit,
            },
        };
        let timeout = Duration::from_secs(45);
        let response = super::startup::read(&operation, timeout, &call, Some(&mut self.pager));
        check_call(&call)?;
        if !self.current() {
            return Err(CANCELLED.into());
        }
        let reply = response.ok_or("Library page unavailable")??;
        check_call(&call)?;
        if !self.current() {
            return Err(CANCELLED.into());
        }
        self.pages += 1;
        let mut items = Vec::new();
        let mut songs = Vec::new();
        let rows = reply.items.unwrap_or_default().into_iter();
        match self.list {
            List::Songs => songs.extend(rows.filter_map(Row::entity_track)),
            _ => items.extend(rows.filter_map(parse_library_item)),
        }
        let next = (self.pager.more() && self.pages < 512).then_some(self);
        Ok(Batch { items, songs, next })
    }
}

fn playlist(item: &Value) -> Result<Option<Row>, Failure> {
    let Some(entry) = playlists::playlist(item, &Reply::default())? else {
        return Ok(None);
    };
    let desc = home::runs(card_field(
        card_data(item).ok_or(Failure::Format)?,
        "subtitle",
        1,
    ))
    .iter()
    .filter_map(|run| run["text"].as_str())
    .collect::<String>();
    Ok(Some(Row {
        item_type: Some("playlist".into()),
        id: entry.id.clone(),
        playlist_id: entry.id,
        title: entry.title,
        description: Some(desc),
        thumb_url: entry.thumb_url,
        count: entry.item_count,
        ..Row::default()
    }))
}

fn album(card: &Value) -> Result<Row, Failure> {
    let title_field = card_field(card, "title", 0);
    let run = &title_field["runs"][0];
    let id = browse_targets(card)
        .find(|id| id.starts_with("MPRE"))
        .ok_or(Failure::Format)?;
    let title = home::text(&run["text"])
        .or_else(|| home::text(&title_field["simpleText"]))
        .ok_or(Failure::Format)?;
    let subtitle = home::runs(card_field(card, "subtitle", 1));
    let runs = if subtitle.len() > 2 && subtitle[0].get("navigationEndpoint").is_none() {
        &subtitle[2..]
    } else {
        subtitle
    };
    let meta = home::song_meta(runs);
    let (artists, artist_ids) = meta
        .artists
        .into_iter()
        .map(|(name, id)| (Some(name.to_owned()), id.map(str::to_owned)))
        .unzip();
    Ok(Row {
        item_type: Some("album".into()),
        id: Some(id.to_owned()),
        title: Some(title.to_owned()),
        artists,
        artist_ids,
        thumb_url: Some(artwork(card)),
        year: meta.year.map(str::to_owned),
        ..Row::default()
    })
}

fn artist(card: &Value, subscription: bool) -> Result<Row, Failure> {
    let heading = card_field(card, "title", 0);
    let first = &heading["runs"][0];
    let browse_id = browse_targets(card)
        .find(|id| id.starts_with("MPLA") || is_artist_id(id))
        .ok_or(Failure::Format)?;
    let title = home::text(&first["text"])
        .or_else(|| home::text(&heading["simpleText"]))
        .ok_or(Failure::Format)?;
    let is_library_playlist = browse_id.starts_with("MPLA");
    let channel_id = browse_id.strip_prefix("MPLA").unwrap_or(browse_id);
    if channel_id.is_empty() {
        return Err(Failure::Format);
    }

    let secondary = card_field(card, "subtitle", 1);
    let label = home::runs(secondary)
        .iter()
        .filter_map(|run| home::text(&run["text"]))
        .find(|text| text.trim_start().starts_with(|c: char| c.is_ascii_digit()))
        .or_else(|| home::text(&secondary["simpleText"]))
        .unwrap_or_default()
        .trim();
    let mut words = label.split_whitespace();
    let mut sub_text = words.next().unwrap_or_default().to_owned();
    for group in words {
        if group.len() != 3 || !group.bytes().all(|b| b.is_ascii_digit()) {
            break;
        }
        sub_text.push_str(group);
    }
    if !subscription && !sub_text.is_empty() && sub_text.bytes().all(|b| b.is_ascii_digit()) {
        let unit = if sub_text == "1" { "track" } else { "tracks" };
        sub_text = format!("{sub_text} {unit}");
    }

    let playlist = !subscription && is_library_playlist;
    Ok(Row {
        id: Some(if subscription { channel_id } else { browse_id }.to_owned()),
        playlist_id: playlist.then(|| browse_id.to_owned()),
        item_type: Some(if playlist { "playlist" } else { "artist" }.into()),
        title: Some(title.to_owned()),
        description: Some(sub_text),
        thumb_url: Some(artwork(card)),
        ..Row::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ONE: &str = "test0000001";
    const TWO: &str = "test0000002";
    fn music(ident: &str, name: &str) -> Value {
        json!({"videoId":ident,"title":{"runs":[{"text":name}]}})
    }
    fn col(run: Value) -> Value {
        json!({"musicResponsiveListItemFlexColumnRenderer":{"text":{"runs":[run]}}})
    }
    fn song(id: &str, status: &str) -> Value {
        let title = col(json!({"text":id,"navigationEndpoint":{"watchEndpoint":{"videoId":id}}}));
        json!({"musicResponsiveListItemRenderer":{"flexColumns":[title,col(json!({"text":"Studio"}))],
            "menu":{"menuRenderer":{"topLevelButtons":[{"likeButtonRenderer":{"likeStatus":status}}]}}}})
    }
    fn initial(card: Value) -> Value {
        json!({"contents":{"singleColumnBrowseResultsRenderer":{"tabs":[{"tabRenderer":{"content":{"sectionListRenderer":{"contents":[{"itemSectionRenderer":{"contents":[card]}}]}}}}]}}})
    }
    fn album_item(title: &str) -> Value {
        json!({"musicTwoRowItemRenderer":{"title":{"runs":[{"text":title,"navigationEndpoint":{"browseEndpoint":{"browseId":"MPREabc"}}}]},
                "subtitle":{"runs":[{"text":"Album"},{"text":" "},{"text":"Studio","navigationEndpoint":{"browseEndpoint":{"browseId":"UCstudio"}}},
                {"text":" "},{"text":"2026"}]}}})
    }

    #[test]
    fn library_songs_include_unliked_and_skip_mix_without_losing_first_real_track() {
        let mix =
            json!({"musicResponsiveListItemRenderer":{"flexColumns":[col(json!({"text":"Mix"}))]}});
        let cont = json!({"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"more"}}}});
        let op = YtOp::GetLibraryRaw {
            tab: "songs",
            limit: Some(100),
        };
        let mut calls = 0;
        let got=fetch(&op,|endpoint,body|{
            assert!(matches!(endpoint,Endpoint::Browse(None)));
            calls+=1;
            if calls==1{
                assert_eq!(body["browseId"],"FEmusic_liked_videos");
                Ok(initial(json!({"musicShelfRenderer":{"contents":[mix,song(ONE,"INDIFFERENT"),cont]}})))
            }else{
                assert_eq!(body,json!({"continuation":"more"}));
                Ok(json!({"onResponseReceivedActions":[{"appendContinuationItemsAction":{"continuationItems":[song(TWO,"LIKE")]}}]}))
            }
        }).unwrap().items.unwrap();
        assert_eq!(calls, 2);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].id.as_deref(), Some(ONE));
        assert_eq!(got[0].like_status.as_deref(), Some("INDIFFERENT"));
        assert_eq!(got[1].id.as_deref(), Some(TWO));
        let tracks =
            liked_item::parse_library(&[song(ONE, "INDIFFERENT"), song(TWO, "LIKE")]).unwrap();
        assert_eq!(tracks.len(), 1);
    }
    #[test]
    fn albums_use_their_own_browse_id_and_stop_at_limit() {
        let op = YtOp::GetLibrary {
            tab: LibraryTab::Albums,
            limit: Some(2),
        };
        let mut calls = 0;
        let got=fetch(&op,|endpoint,body|{
            assert_eq!(body,json!({"browseId":"FEmusic_liked_albums"}));
            calls+=1;
            match endpoint{
                Endpoint::Browse(None)=>Ok(initial(json!({"gridRenderer":{"items":[album_item("I")],
                  "continuations":[{"nextContinuationData":{"continuation":"second"}}]}}))),
                Endpoint::Browse(Some("second"))=>Ok(json!({"continuationContents":{"gridContinuation":{"items":[album_item("II"),album_item("III")],
                  "continuations":[{"nextContinuationData":{"continuation":"unneeded"}}]}}})),
                _=>panic!()
            }
        }).unwrap().items.unwrap();
        assert_eq!(calls, 2);
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].title.as_deref(), Some("II"));
        assert_eq!(got[1].year.as_deref(), Some("2026"));
        assert_eq!(got[1].artist_ids, [Some("UCstudio".to_owned())]);
    }

    #[test]
    fn artists_and_subscriptions_have_different_navigation() {
        for sub in [true, false] {
            let op = if sub {
                YtOp::GetLibraryRaw {
                    tab: "subscriptions",
                    limit: None,
                }
            } else {
                YtOp::GetLibrary {
                    tab: LibraryTab::Artists,
                    limit: None,
                }
            };
            let got=fetch(&op,|_,body|{
                assert_eq!(body["browseId"],if sub{"FEmusic_library_corpus_artists"}else{"FEmusic_library_corpus_track_artists"});
                let card=json!({"musicResponsiveListItemRenderer":{"navigationEndpoint":{"browseEndpoint":{"browseId":"MPLAUCtest"}},
                    "flexColumns":[col(json!({"text":"Studio"})),col(json!({"text":"1 трек"}))]}});
                Ok(initial(json!({"musicShelfRenderer":{"contents":[card]}})))
            }).unwrap().items.unwrap().pop().unwrap();
            assert_eq!(got.title.as_deref(), Some("Studio"));
            if sub {
                assert_eq!(got.id.as_deref(), Some("UCtest"));
                assert!(got.playlist_id.is_none());
            } else {
                assert_eq!(got.playlist_id.as_deref(), Some("MPLAUCtest"));
                assert_eq!(got.description.as_deref(), Some("1 track"));
            }
        }
    }

    #[test]
    fn card_with_no_type_prefix_keeps_credits_and_artists_keep_grouped_counts() {
        let data = json!({"title":{"runs":[{"text":"LP","navigationEndpoint":{"browseEndpoint":{"browseId":"MPREabc"}}}]},
            "subtitle":{"runs":[{"text":"Studio","navigationEndpoint":{"browseEndpoint":{"browseId":"UCstudio"}}},
                {"text":" "},{"text":"2026"}]}});
        assert_eq!(album(&data).unwrap().artists, [Some("Studio".into())]);
        let card = json!({"navigationEndpoint":{"browseEndpoint":{"browseId":"MPLAUCtest"}},
            "flexColumns":[col(json!({"text":"Studio"})),col(json!({"text":"1 200 треков"}))]});
        assert_eq!(
            artist(&card, false).unwrap().description.as_deref(),
            Some("1200 tracks")
        );
    }

    #[test]
    fn library_artists_switch_from_grid_to_shelf_and_keep_their_navigation() {
        let grid = json!({"musicTwoRowItemRenderer":{"title":{"runs":[{"text":"Studio","navigationEndpoint":{"browseEndpoint":{"browseId":"MPLAUCtest"}}}]},
        "subtitle":{"runs":[{"text":"Artist"},{"text":" / "},{"text":"1 200 tracks"}]},"thumbnailRenderer":{"musicThumbnailRenderer":{"thumbnail":{"thumbnails":[{"url":"portrait"}]}}}}});
        let row = json!({"musicResponsiveListItemRenderer":{"flexColumns":[col(json!({"text":"Second","navigationEndpoint":{"browseEndpoint":{"browseId":"UC2"}}})),col(json!({"text":"12 tracks"}))]}});
        for tab in [
            YtOp::GetLibrary {
                tab: LibraryTab::Artists,
                limit: None,
            },
            YtOp::GetLibraryRaw {
                tab: "subscriptions",
                limit: None,
            },
        ] {
            let artist = matches!(tab, YtOp::GetLibrary { .. });
            let got=fetch(&tab,|endpoint,_|Ok(match endpoint {
                Endpoint::Browse(None)=>initial(json!({"gridRenderer":{"items":[grid],"continuations":[{"nextContinuationData":{"continuation":"page2"}}]}})),
                Endpoint::Browse(Some("page2"))=>json!({"continuationContents":{"musicShelfContinuation":{"contents":[row]}}}),
                _=>panic!()
            })).unwrap().items.unwrap();
            assert_eq!(got.len(), 2);
            assert_eq!(
                got[0].id.as_deref(),
                Some(if artist { "MPLAUCtest" } else { "UCtest" })
            );
            assert_eq!(
                got[0].playlist_id.as_deref(),
                artist.then_some("MPLAUCtest")
            );
            assert_eq!(
                got[0].description.as_deref(),
                Some(if artist { "1200 tracks" } else { "1200" })
            );
            assert_eq!(got[0].thumb_url.as_deref(), Some("portrait"));
            assert_eq!(got[1].id.as_deref(), Some("UC2"));
        }
    }

    #[test]
    fn library_flat_collections_keep_their_title_target_and_reject_a_channel_as_an_album() {
        let row = |id: &str| json!({"musicResponsiveListItemRenderer":{"flexColumns":[col(json!({"text":"One","navigationEndpoint":{"browseEndpoint":{"browseId":id}}})),col(json!({"text":"Studio","navigationEndpoint":{"browseEndpoint":{"browseId":"UCstudio"}}}))]}});
        let page = |id: &str| initial(json!({"musicShelfRenderer":{"contents":[row(id)]}}));
        let albums = YtOp::GetLibrary {
            tab: LibraryTab::Albums,
            limit: None,
        };
        let got = fetch(&albums, |_, _| Ok(page("MPREalbum")))
            .unwrap()
            .items
            .unwrap();
        assert_eq!(got[0].id.as_deref(), Some("MPREalbum"));
        assert_eq!(got[0].artists, [Some("Studio".into())]);
        assert!(matches!(
            fetch(&albums, |_, _| Ok(page("UCother"))),
            Err(Failure::Format)
        ));
        let got = fetch(
            &YtOp::GetLibrary {
                tab: LibraryTab::Playlists,
                limit: None,
            },
            |_, _| Ok(page("VLPLmix")),
        )
        .unwrap()
        .items
        .unwrap();
        assert_eq!(got[0].playlist_id.as_deref(), Some("PLmix"));
        assert_eq!(got[0].description.as_deref(), Some("Studio"));
    }

    #[test]
    fn library_playlists_keep_description_and_ignore_create_tile() {
        let item = json!({"musicTwoRowItemRenderer":{"title":{"runs":[{"text":"Mix","navigationEndpoint":{"browseEndpoint":{"browseId":"VLPLone"}}}]},
        "subtitle":{"runs":[{"text":"Studio"},{"text":" / "},{"text":"8 songs"}]}}});
        let reply = fetch(
            &YtOp::GetLibrary {
                tab: LibraryTab::Playlists,
                limit: Some(20),
            },
            |_, body| {
                assert_eq!(body["browseId"], "FEmusic_liked_playlists");
                Ok(initial(
                    json!({"gridRenderer":{"items":[{"musicTwoRowItemRenderer":{}},item]}}),
                ))
            },
        )
        .unwrap();
        let rows = reply.items.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id.as_deref(), Some("PLone"));
        assert_eq!(rows[0].description.as_deref(), Some("Studio / 8 songs"));
    }

    #[test]
    fn shuffled_library_uses_response_order_and_skips_duplicate_counterparts() {
        let got=fetch(&YtOp::ShuffleLibrarySongs,|ep,body|{
            assert!(matches!(ep,Endpoint::TrackPanel));
            assert_eq!(body["params"],"wAEB8gECKAE=");
            assert_eq!(body["playlistId"],"MLCT");
            assert!(body.get("videoId").is_none());
            let items=json!([{"playlistPanelVideoWrapperRenderer":{
                "primaryRenderer":{"playlistPanelVideoRenderer":music(TWO,"B")},
                "counterpart":[{"counterpartRenderer":{"playlistPanelVideoRenderer":music(ONE,"B")}}]}},
                {"playlistPanelVideoRenderer":music(ONE,"A")}]);
            let tab=json!({"tabRenderer":{"content":{"musicQueueRenderer":{"content":{"playlistPanelRenderer":{"contents":items}}}}}});
            Ok(json!({"contents":{"singleColumnMusicWatchNextResultsRenderer":{"tabbedRenderer":{"watchNextTabbedResultsRenderer":{"tabs":[tab]}}}}}))
        }).unwrap().tracks.unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].id.as_deref(), Some(TWO));
        assert_eq!(got[1].id.as_deref(), Some(ONE));
    }

    #[test]
    fn login_and_transport_errors_propagate_instead_of_showing_an_empty_library() {
        let result = fetch(
            &YtOp::GetLibraryRaw {
                tab: "songs",
                limit: None,
            },
            |_, _| Err(Failure::Stop("rate_limited".into())),
        );
        assert!(matches!(result,Err(Failure::Stop(s)) if s=="rate_limited"));
        let got = fetch(
            &YtOp::GetLibraryRaw {
                tab: "songs",
                limit: Some(0),
            },
            |_, _| panic!(),
        )
        .unwrap();
        assert!(got.items.unwrap().is_empty());
    }
}

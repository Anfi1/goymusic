use crate::catalog::{self, AlbumDetail, CatalogCall, HomeItem, PlaylistPage, YandexCollectionDetail};

pub(crate) enum Collection {
    Album(AlbumDetail),
    Playlist(PlaylistPage),
}

pub(crate) fn is_yandex_id(id: &str) -> bool {
    id.trim().split_once(':').is_some_and(|(source, _)|
        source.eq_ignore_ascii_case("yandex") || source.eq_ignore_ascii_case("ya"))
}

pub(crate) fn track_id(id: &str) -> Option<&str> {
    let id = id.trim();
    if !is_yandex_id(id) {
        return None;
    }
    catalog::yandex_numeric_id(id.split_once(':')?.1)
}

pub(crate) fn is_yandex_item(item: &HomeItem) -> bool {
    item.is_yandex() || is_yandex_id(&item.id)
        || item.album_id.as_deref().is_some_and(is_yandex_id)
        || item.playlist_id.as_deref().is_some_and(is_yandex_id)
}

pub(crate) fn blocks_collection_action(message: &crate::entity_view::Message) -> bool {
    use crate::entity_view::Message;
    if let Message::RateTrack { id, status } = message {
        return track_id(id).is_none() || *status == crate::LikeStatus::Dislike;
    }
    matches!(message,
        Message::ToggleLikeCollection | Message::PinCollection | Message::CopyLink
        | Message::RenamePlaylist | Message::DeletePlaylist | Message::ShuffleAll
        | Message::ContextMenuTrack { .. }
    )
}

pub(crate) fn collection_id(item: &HomeItem) -> Option<String> {
    if !item.is_yandex() { return None; }
    let id = catalog::yandex_numeric_id(&item.id)?;
    match item.item_type.as_str() {
        "album" | "single" | "ep" => Some(format!("yandex:album:{id}")),
        "playlist" => {
            let owner = catalog::yandex_numeric_id(item.playlist_id.as_deref()?)?;
            Some(format!("yandex:playlist:{owner}:{id}"))
        }
        _ => None,
    }
}

pub(crate) fn load(item: &HomeItem, call: CatalogCall) -> Result<Collection, String> {
    let id = collection_id(item).ok_or("Invalid Yandex Music collection")?;
    let detail = catalog::get_yandex_collection_detail(item, call)?;
    Ok(build_page(item, id, detail))
}

fn build_page(item: &HomeItem, id: String, detail: YandexCollectionDetail) -> Collection {
    let YandexCollectionDetail { title, album_type, artists, mut artist_ids, artwork, year, tracks } = detail;
    let track_count = tracks.len();
    let title = title.unwrap_or_else(|| item.title.clone());
    let artwork = artwork.or_else(|| item.thumb_url.clone());
    let year = year.or_else(|| item.year.clone());

    if item.item_type == "playlist" {
        let unavailable_count = tracks.iter().filter(|row| row.is_available == Some(false)).count();
        return Collection::Playlist(PlaylistPage {
            id, title, description: item.description.clone(), author: None, thumb_url: artwork,
            owned: false, is_pinned: None, feedback: Default::default(), track_count: Some(track_count), unavailable_count,
            year, duration: None, privacy: None, tracks, continuation: None,
        });
    }

    let artists = if artists.is_empty() {
        artist_ids = item.artist_ids.iter()
            .map(|id| id.as_deref().and_then(catalog::yandex_entity_id)).collect();
        item.artists.clone()
    } else {
        artists
    };
    artist_ids.resize(artists.len(), None);
    let album_type = album_type.or_else(|| Some(item.item_type.to_ascii_uppercase()));
    Collection::Album(AlbumDetail {
        id, title, album_type, artists, artist_ids, year, artwork, audio_playlist_id: None,
        like_status: None, is_pinned: None, feedback: Default::default(), owned: Some(false), tracks, continuation: None,
        track_count: Some(track_count), duration: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog::EntityTrack, entity_state::{EntityState, Request}};

    fn card(kind: &str, owner: Option<&str>) -> HomeItem {
        HomeItem {
            id: "17".into(), item_type: kind.into(), display_type: None, title: "Card title".into(),
            artists: vec![Some("Artist".into())], artist_ids: vec![Some("21".into())], thumb_url: None,
            album_id: None, playlist_id: owner.map(str::to_owned), year: Some("2025".into()),
            description: None, is_pinned: false, duration: None, views: None, source: Some("yandex".into()),
        }
    }

    fn detail() -> YandexCollectionDetail {
        YandexCollectionDetail {
            title: Some("Full title".into()), album_type: Some("EP".into()),
            artists: Vec::new(), artist_ids: Vec::new(), artwork: None, year: None,
            tracks: vec![EntityTrack::new(crate::catalog::EntityTrackData {
                track: HomeItem {
                    id: "yandex:31".into(), title: "Song".into(), ..card("song", None)
                }.to_track().unwrap(),
                artists: Vec::new(), artist_ids: Vec::new(), album: None, album_id: None,
                playlist_id: None, audio_playlist_id: None, duration: None, views: None,
                is_popular: false, like_status: None, is_available: None,
            })],
        }
    }

    #[test]
    fn yandex_namespaces_cannot_fall_through_to_youtube_routes() {
        let mut state = EntityState::default();
        for id in ["yandex:album:23", "yandex:playlist:2:17", "ya:23", " YANDEX:23 "] {
            assert!(is_yandex_id(id));
            assert!(state.open_album(id.into()).is_none());
            assert!(state.open_artist(id.into()).is_none());
            assert!(state.open_playlist(id.into(), "Fixture".into()).is_none());
        }
        assert!(!is_yandex_id("UC-test"));
        assert!(state.open_artist("UC-test".into()).is_some());
        let yandex = card("playlist", Some("42"));
        assert!(matches!(state.open_yandex_collection(yandex), Some(Request::YandexCollection { .. })));
        assert!(state.is_yandex_collection());
    }

    #[test]
    fn yandex_pages_allow_playback_and_track_likes_but_not_collection_mutations() {
        use crate::entity_view::{Message, PageAction, TrackList};
        for action in [
            Message::ToggleLikeCollection, Message::PinCollection, Message::CopyLink,
            Message::DeletePlaylist, Message::ShuffleAll,
            Message::RateTrack { id: "youtube-id".into(), status: crate::LikeStatus::Like },
            Message::RateTrack { id: "yandex:12".into(), status: crate::LikeStatus::Dislike },
        ] {
            assert!(blocks_collection_action(&action));
        }
        for action in [
            Message::Play { list: TrackList::Album, index: 0 },
            Message::Queue { list: TrackList::Playlist, index: 0 },
            Message::PlayAll(TrackList::Album),
            Message::QueueAll(TrackList::Playlist),
            Message::RateTrack { id: "yandex:12".into(), status: crate::LikeStatus::Like },
            Message::RateTrack { id: "yandex:12".into(), status: crate::LikeStatus::Indifferent },
        ] {
            assert!(!blocks_collection_action(&action));
        }
        assert!(!blocks_collection_action(&Message::Page(PageAction::Back)));
        assert!(!blocks_collection_action(&Message::OpenCoverViewer { url: None, title: "Artwork".into() }));
        assert!(!blocks_collection_action(&Message::OpenArtist { id: "UC-valid".into() }));
    }

    #[test]
    fn home_play_menu_and_artwork_share_only_playable_collection_targets() {
        use crate::home_view::{card_play_action, collection_play_target, Message};
        let mut album = card("album", None);
        album.album_id = Some("MPREb-target".into());
        assert!(card_play_action(&album).is_none());
        album.source = Some("youtube".into());
        assert_eq!(collection_play_target(&album), Some(("MPREb-target", false)));
        assert!(matches!(card_play_action(&album), Some(Message::PlayCard(_))));
        let mut list = card("playlist", None);
        list.source = Some("youtube".into());
        list.playlist_id = Some("VL-list".into());
        assert_eq!(collection_play_target(&list), Some(("VL-list", true)));
        assert!(matches!(card_play_action(&list), Some(Message::PlayCard(_))));
        list.playlist_id = Some("YA:42:17".into());
        assert!(card_play_action(&list).is_none());
        let song = HomeItem { item_type: "song".into(), ..album };
        assert!(matches!(card_play_action(&song), Some(Message::PlayItem(_))));
    }

    #[test]
    fn release_detail_preserves_playable_rows_and_metadata() {
        let item = card("album", None);
        let id = collection_id(&item).unwrap();
        let Collection::Album(album) = build_page(&item, id, detail()) else { panic!("album expected"); };
        assert_eq!(album.id, "yandex:album:17");
        assert_eq!(album.title, "Full title");
        assert_eq!(album.album_type.as_deref(), Some("EP"));
        assert_eq!(album.year.as_deref(), Some("2025"));
        assert_eq!(album.artist_ids[0].as_deref(), Some("yandex:21"));
        assert_ne!(album.tracks[0].is_available, Some(false));
        assert!(album.audio_playlist_id.is_none());
    }

    #[test]
    fn playlist_preserves_owner_in_identity_and_refresh_route() {
        let item = card("playlist", Some("42"));
        let id = collection_id(&item).unwrap();
        assert_eq!(id, "yandex:playlist:42:17");
        assert!(collection_id(&card("playlist", None)).is_none());
        let Collection::Playlist(playlist) = build_page(&item, id.clone(), detail()) else { panic!("playlist expected"); };
        assert_eq!(playlist.id, id);
        assert!(!playlist.owned);
        assert!(playlist.continuation.is_none());
        let mut state = EntityState::default();
        assert!(state.open_playlist(id, "Invalid generic route".into()).is_none());
        let first = state.open_yandex_collection(item).unwrap();
        assert!(state.is_yandex_collection());
        state.park(42);
        state.resume(42);
        assert_ne!(first.identity(), state.resume_request().unwrap().identity());
        assert!(matches!(state.refresh(), Some(Request::YandexCollection { item, .. })
            if item.playlist_id.as_deref() == Some("42")));
    }
}

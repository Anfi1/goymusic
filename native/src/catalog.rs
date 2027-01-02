use std::collections::HashMap;
use std::env;
#[cfg(test)]
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

#[path = "yt_catalog/mod.rs"]
mod yt_catalog;
pub(crate) use yt_catalog::{AccountMenu, SearchPages};
#[path = "lyrics_search/mod.rs"]
mod lyrics_search;
#[path = "sc_catalog/mod.rs"]
mod sc_catalog;
use sc_catalog::Query as ScQuery;
#[path = "yandex_catalog/mod.rs"]
mod yandex_catalog;
use yandex_catalog::Query as YandexQuery;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub artwork: Option<String>,
    pub duration: Option<String>,
    #[serde(skip)]
    pub local: Option<PathBuf>,
    #[serde(skip)]
    direct: Option<DirectAudio>,
}

#[derive(Clone, PartialEq)]
struct DirectAudio(String);

impl std::fmt::Debug for DirectAudio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DirectAudio(<private URL>)")
    }
}

impl Track {
    pub fn local_path(path: PathBuf) -> Self {
        Self {
            id: format!("local:{}", path.to_string_lossy()),
            title: path.file_stem().unwrap_or(path.as_os_str()).to_string_lossy().into_owned(),
            artist: "Local audio".into(), album: None, artwork: None, duration: None, local: Some(path), direct: None,
        }
    }

    pub fn from_https_audio(input: &str) -> Result<Self, String> {
        const INVALID: &str = "Enter an absolute HTTPS audio URL without credentials";
        let input = input.trim();
        let (scheme, rest) = input.split_once("://").ok_or(INVALID)?;
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        if !scheme.eq_ignore_ascii_case("https") || authority.is_empty() || authority.contains('@')
            || input.contains('\\') || input.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
            return Err(INVALID.into());
        }
        let mut url = url::Url::parse(input).map_err(|_| INVALID)?;
        if !url.username().is_empty() || url.password().is_some() { return Err(INVALID.into()); }
        let artist = url.host_str().ok_or(INVALID)?.to_owned();
        let leaf = url.path_segments().and_then(|mut p| p.next_back()).unwrap_or_default();
        let decoded = percent_encoding::percent_decode_str(leaf).decode_utf8_lossy();
        let mut title = String::new();
        for ch in decoded.chars().take(80) {
            if ch.is_alphanumeric() || "._-()[]".contains(ch) {
                title.push(ch);
            } else if !title.is_empty() && !title.ends_with(' ') {
                title.push(' ');
            }
        }
        if title.ends_with(' ') { title.pop(); }
        if title.is_empty() { title.push_str("Audio stream"); }
        url.set_fragment(None);
        static NEXT_DIRECT: AtomicU64 = AtomicU64::new(1);
        Ok(Self {
            id: format!("direct:{}", NEXT_DIRECT.fetch_add(1, Ordering::Relaxed)),
            title, artist, album: None, artwork: None, duration: None, local: None, direct: Some(DirectAudio(url.into())),
        })
    }

    pub fn from_saved_catalog(id: String, title: String, artist: String) -> Self {
        Self { id, title, artist, album: None, artwork: None, duration: None, local: None, direct: None }
    }

    pub fn needs_catalog(&self) -> bool {
        self.local.is_none() && self.direct.is_none()
    }
}

const MAX_ART: u64 = 4 * 1024 * 1024;
const MAX_PENDING: usize = 8;
const CATALOG_BUSY: &str = "Catalog busy; try again shortly";
const CLOSED: &str = "Catalog session closed";

/// Rating state accepted by `rate_song` and tracked by `LikedIndex`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LikeStatus {
    Like,
    Dislike,
    Indifferent,
}

impl LikeStatus {
    pub fn as_wire(self) -> &'static str {
        match self {
            Self::Like => "LIKE",
            Self::Dislike => "DISLIKE",
            Self::Indifferent => "INDIFFERENT",
        }
    }

    pub fn from_wire(value: &str) -> Option<Self> {
        match value.trim().to_ascii_uppercase().as_str() {
            "LIKE" => Some(Self::Like),
            "DISLIKE" => Some(Self::Dislike),
            "INDIFFERENT" => Some(Self::Indifferent),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UserInfo {
    pub channel_id: Option<String>,
    pub name: String,
    pub thumb_url: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AuthState {
    pub authenticated: bool,
    pub user: Option<UserInfo>,
}

#[derive(Clone, Debug)]
pub struct HomeItem {
    pub id: String,
    pub item_type: String,
    pub display_type: Option<String>,
    pub title: String,
    pub artists: Vec<Option<String>>,
    pub artist_ids: Vec<Option<String>>,
    pub thumb_url: Option<String>,
    pub album_id: Option<String>,
    pub playlist_id: Option<String>,
    pub year: Option<String>,
    pub description: Option<String>,
    pub is_pinned: bool,
    pub duration: Option<String>,
    pub views: Option<String>,
    pub source: Option<String>,
}

impl HomeItem {
    pub fn is_yandex(&self) -> bool {
        self.source.as_deref() == Some("yandex")
    }

    pub fn artist_display(&self) -> String {
        artist_names(self.artists.clone())
    }

    pub fn to_track(&self) -> Option<Track> {
        if !matches!(self.item_type.as_str(), "song" | "video") || self.id.trim().is_empty() {
            return None;
        }
        Some(Track {
            id: self.id.clone(),
            title: self.title.clone(),
            artist: self.artist_display(),
            album: None,
            artwork: self.thumb_url.clone(),
            duration: self.duration.clone(),
            local: None,
            direct: None,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HomeFeedbackAction {
    Pin,
    Unpin,
    NotInterested,
}

#[derive(Clone, Serialize)]
#[serde(transparent)]
pub struct HomeFeedbackToken(String);

impl std::fmt::Debug for HomeFeedbackToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("HomeFeedbackToken([redacted])")
    }
}

#[derive(Clone, Debug, Default)]
pub struct HomeFeedback {
    pin: Option<HomeFeedbackToken>,
    unpin: Option<HomeFeedbackToken>,
    not_interested: Option<HomeFeedbackToken>,
}

impl HomeFeedback {
    fn parse(value: Option<serde_json::Value>) -> Self {
        let Some(serde_json::Value::Object(mut object)) = value else { return Self::default() };
        let mut token = |field: &str| {
            let serde_json::Value::String(raw) = object.remove(field)? else { return None };
            (!raw.is_empty() && raw.len() <= 8192
                && raw.bytes().all(|byte| byte.is_ascii_graphic())).then_some(HomeFeedbackToken(raw))
        };
        Self { pin: token("pin"), unpin: token("unpin"), not_interested: token("notInterested") }
    }

    pub fn token(&self, action: HomeFeedbackAction, pinned: bool) -> Option<&HomeFeedbackToken> {
        match action {
            HomeFeedbackAction::Pin if !pinned => self.pin.as_ref(),
            HomeFeedbackAction::Unpin if pinned => self.unpin.as_ref(),
            HomeFeedbackAction::NotInterested => self.not_interested.as_ref(),
            _ => None,
        }
    }

    pub(crate) fn remove_action(&mut self, action: HomeFeedbackAction) {
        match action {
            HomeFeedbackAction::Pin => self.pin = None,
            HomeFeedbackAction::Unpin => self.unpin = None,
            HomeFeedbackAction::NotInterested => self.not_interested = None,
        }
    }

    fn is_empty(&self) -> bool {
        self.pin.is_none() && self.unpin.is_none() && self.not_interested.is_none()
    }
}

#[derive(Clone, Debug)]
pub struct HomeSection {
    pub title: String,
    pub category: String,
    pub home_role: Option<String>,
    pub items: Vec<HomeItem>,
    pub feedback: HashMap<usize, HomeFeedback>,
}

#[derive(Clone, Debug, Default)]
pub struct HomePage {
    pub sections: Vec<HomeSection>,
    pub continuation: Option<String>,
}

#[derive(Clone, Debug)]
pub struct WaveStation {
    pub id: String,
    pub title: String,
    pub thumb_url: Option<String>,
    pub source: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LibraryTab {
    Playlists,
    Albums,
    Artists,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LyricLine {
    pub time_ms: Option<u64>,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct LyricsData {
    pub lines: Vec<LyricLine>,
    pub synced: bool,
    pub source: Option<String>,
    pub instrumental: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CommentItem {
    pub author: String,
    pub text: String,
    pub likes: Option<String>,
    pub time: Option<String>,
    pub timestamp_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CommentsPage {
    pub description: Option<String>,
    pub comments: Vec<CommentItem>,
    pub continuation: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize)]
pub struct ElectronSyncHistoryItem {
    #[serde(flatten)]
    pub info: crate::history_store::PlayInfo,
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub artwork: Option<String>,
    #[serde(default)]
    pub duration: Option<String>,
    #[serde(default)]
    pub played_at_secs: u64,
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize)]
pub struct ElectronSyncLikedTrack {
    pub id: String,
    #[serde(default)]
    pub youtube_liked: bool,
    #[serde(default, alias = "likedAtMs")]
    pub liked_at_ms: Option<u64>,
    #[serde(default)]
    pub artists: Vec<Option<String>>,
    #[serde(default)]
    pub artist_ids: Vec<Option<String>>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub album_id: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub artwork: Option<String>,
    #[serde(default)]
    pub duration: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
}

impl ElectronSyncLikedTrack {
    pub fn into_youtube(self) -> Option<EntityTrack> {
        if !self.youtube_liked || self.id.len() != 11
            || !self.id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return None;
        }
        let mut track = Track::from_saved_catalog(self.id, self.title, self.artist);
        track.artwork = self.artwork;
        track.album = self.album.clone();
        track.duration = self.duration.clone();
        Some(EntityTrack::new(EntityTrackData {
            track,
            artists: self.artists,
            artist_ids: self.artist_ids,
            album: self.album,
            album_id: self.album_id,
            duration: self.duration,
            playlist_id: None,
            audio_playlist_id: None,
            views: None,
            is_popular: false,
            like_status: Some("LIKE".to_owned()),
            is_available: Some(true),
        }))
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize)]
pub struct ElectronSyncSoundCloudLike {
    pub source: String,
    pub urn: Option<String>,
    pub url: Option<String>,
    pub account_id: Option<String>,
    pub title: String,
    pub artist: String,
    pub artwork: Option<String>,
    pub duration: Option<String>,
    pub liked_at_ms: Option<u64>,
    pub local_only: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ElectronSyncData {
    pub history: Vec<ElectronSyncHistoryItem>,
    pub liked_ids: Vec<String>,
    pub liked_tracks: Vec<ElectronSyncLikedTrack>,
    pub soundcloud_likes: Vec<ElectronSyncSoundCloudLike>,
    pub local_overrides: Vec<ElectronSyncLocalOverride>,
    pub local_track_metadata: Vec<ElectronLocalTrackMetadata>,
    pub songs_path: Option<String>,
    pub yandex_source: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ElectronSyncLocalOverride {
    pub video_id: String,
    pub filename: String,
    pub gain_db: f64,
    pub gain_measured: Option<bool>,
    pub added_at: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct ElectronLocalTrackMetadata {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub duration: String,
    pub artwork: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ServiceAuthStatus {
    pub account_id: Option<String>,
    pub connected: bool,
    pub username: Option<String>,
    pub avatar_url: Option<String>,
}

/// Wire values accepted by the backend's `search_more` command.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchFilter {
    Songs,
    Videos,
    Artists,
    Albums,
    Playlists,
}

#[derive(Clone, Debug)]
pub struct Artist {
    pub id: String,
    pub name: String,
    pub artwork: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Album {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub year: Option<String>,
    pub artwork: Option<String>,
    pub album_type: Option<String>,
}

#[derive(Clone, Debug)]
pub struct AlbumDetail {
    pub id: String,
    pub title: String,
    pub album_type: Option<String>,
    pub artists: Vec<Option<String>>,
    pub artist_ids: Vec<Option<String>>,
    pub year: Option<String>,
    pub artwork: Option<String>,
    pub audio_playlist_id: Option<String>,
    pub like_status: Option<String>,
    pub is_pinned: Option<bool>,
    pub feedback: HomeFeedback,
    pub owned: Option<bool>,
    pub tracks: Vec<EntityTrack>,
    pub continuation: Option<String>,
    pub track_count: Option<usize>,
    pub duration: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EntityTrack(Arc<EntityTrackData>);

impl serde::Serialize for EntityTrack {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.as_ref().serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for EntityTrack {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        EntityTrackData::deserialize(deserializer).map(Self::new)
    }
}

impl EntityTrack {
    pub fn new(data: EntityTrackData) -> Self {
        Self(Arc::new(data))
    }

    pub fn into_track(self) -> Track {
        match Arc::try_unwrap(self.0) {
            Ok(data) => data.track,
            Err(shared) => shared.track.clone(),
        }
    }
}

impl std::ops::Deref for EntityTrack {
    type Target = EntityTrackData;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for EntityTrack {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // Кеш и результат слияния лайков делят строку до первого изменения метаданных.
        Arc::make_mut(&mut self.0)
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
pub struct EntityTrackData {
    pub track: Track,
    pub artists: Vec<Option<String>>,
    pub artist_ids: Vec<Option<String>>,
    pub album: Option<String>,
    pub album_id: Option<String>,
    pub playlist_id: Option<String>,
    pub audio_playlist_id: Option<String>,
    pub duration: Option<String>,
    pub views: Option<String>,
    pub is_popular: bool,
    pub like_status: Option<String>,
    pub is_available: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct EntityAlbum {
    pub album: Album,
    pub artists: Vec<Option<String>>,
    pub album_type: Option<String>,
    pub artist_ids: Vec<Option<String>>,
}

#[derive(Clone, Debug)]
pub struct Playlist {
    pub id: String,
    pub title: String,
    pub author: Option<String>,
    pub artwork: Option<String>,
    pub thumb_url: Option<String>,
    pub count: Option<String>,
    pub owned: bool,
    pub can_add: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct PlaylistPage {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub author: Option<String>,
    pub thumb_url: Option<String>,
    pub owned: bool,
    pub is_pinned: Option<bool>,
    #[serde(skip)]
    pub feedback: HomeFeedback,
    pub track_count: Option<usize>,
    pub unavailable_count: usize,
    pub year: Option<String>,
    pub duration: Option<String>,
    pub privacy: Option<String>,
    pub tracks: Vec<EntityTrack>,
    #[serde(skip)]
    pub continuation: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ArtistDetail {
    pub name: String,
    pub description: String,
    pub artwork: Option<String>,
    pub channel_id: Option<String>,
    pub subscribed: bool,
    pub subscribers: Option<String>,
    pub monthly_listeners: Option<String>,
    pub views: Option<String>,
    pub artist_pro: bool,
    pub verified: bool,
    pub top_songs: Vec<EntityTrack>,
    pub albums_preview: Vec<Album>,
    pub albums_id: Option<String>,
    pub albums_params: Option<String>,
    pub singles_preview: Vec<Album>,
    pub singles_id: Option<String>,
    pub singles_params: Option<String>,
    pub videos_preview: Vec<EntityTrack>,
    pub videos_id: Option<String>,
    pub playlists_preview: Vec<Playlist>,
    pub playlists_id: Option<String>,
    pub related: Vec<Artist>,
    pub see_all_songs_id: Option<String>,
    pub see_all_songs_params: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ChannelDetail {
    pub channel_id: String,
    pub name: String,
    pub description: String,
    pub artwork: Option<String>,
    pub subscribed: bool,
    pub subscribers: Option<String>,
    pub videos_preview: Vec<EntityTrack>,
    pub videos_id: Option<String>,
    pub(crate) video_tail: Option<Box<ArtistSongsPage>>,
}

#[derive(Clone, Debug)]
pub enum ArtistProfile {
    Artist(ArtistDetail),
    Channel(ChannelDetail),
}

#[derive(Clone, Debug)]
pub enum ArtistSongsItem {
    Track(EntityTrack),
    Album(EntityAlbum),
}

#[derive(Clone, Debug)]
pub struct ArtistSongsPage {
    pub items: Vec<ArtistSongsItem>,
    pub continuation: Option<String>,
}

#[derive(Clone, Debug)]
pub enum SearchResult {
    Song(Track),
    Video(Track),
    Artist(Artist),
    Album(Album),
    Playlist(Playlist),
}

#[derive(Clone, Debug, Default)]
pub struct SearchResults {
    pub top: Option<SearchResult>,
    pub soundcloud: Vec<SoundCloudSearchTrack>,
    pub correction: Option<String>,
    pub tracks: Vec<Track>,
    pub artists: Vec<Artist>,
    pub albums: Vec<Album>,
    pub playlists: Vec<Playlist>,
}

#[derive(Clone, Debug)]
pub struct SoundCloudSearchTrack {
    pub url: String,
    pub title: String,
    pub artist: String,
    pub duration: Option<String>,
    pub artwork: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SoundCloudEntityKind { Artist, Album, Playlist }

#[derive(Clone, Debug)]
pub struct SoundCloudSearchEntity {
    pub url: String,
    pub title: String,
    pub artist: Option<String>,
    pub artwork: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct SoundCloudSearchExtra {
    pub artists: Vec<SoundCloudSearchEntity>,
    pub albums: Vec<SoundCloudSearchEntity>,
}

pub fn soundcloud_entity_url(raw: &str, kind: SoundCloudEntityKind) -> Option<String> {
    let mut url = url::Url::parse(raw.trim()).ok()?;
    if url.scheme() != "https"
        || !matches!(url.host_str(), Some("soundcloud.com" | "www.soundcloud.com" | "m.soundcloud.com"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let slug = |value: &str| !value.is_empty() && value.bytes().all(|byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')
    });
    let valid_path = {
        let mut path = url.path().trim_end_matches('/').strip_prefix('/')?.split('/');
        let artist = path.next().filter(|value| slug(value))?;
        if matches!(artist, "discover" | "search" | "you" | "stations" | "charts" | "pages" | "terms" | "privacy") {
            return None;
        }
        match kind {
            SoundCloudEntityKind::Artist => path.next().is_none(),
            SoundCloudEntityKind::Album | SoundCloudEntityKind::Playlist => {
                path.next() == Some("sets") && path.next().is_some_and(slug) && path.next().is_none()
            }
        }
    };
    if !valid_path { return None; }
    url.set_host(Some("soundcloud.com")).ok()?;
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&path);
    url.set_fragment(None);
    url.set_query(None);
    Some(url.into())
}

pub fn soundcloud_entity_kind(url: &str) -> Option<SoundCloudEntityKind> {
    [SoundCloudEntityKind::Artist, SoundCloudEntityKind::Playlist]
        .into_iter().find(|&kind| soundcloud_entity_url(url, kind).is_some())
}

impl SoundCloudSearchTrack {
    pub fn to_track(&self) -> Track {
        let mut track = Track::from_saved_catalog(self.url.clone(), self.title.clone(), self.artist.clone());
        track.artwork = self.artwork.clone();
        track.duration = self.duration.clone();
        track
    }
}

pub fn is_soundcloud_url(raw: &str) -> bool {
    url::Url::parse(raw.trim()).ok().is_some_and(|url| {
        matches!(url.host_str(), Some("soundcloud.com" | "www.soundcloud.com" | "m.soundcloud.com" | "on.soundcloud.com" | "snd.sc"))
    })
}

pub fn soundcloud_track_url(raw: &str) -> Option<String> {
    let mut url = url::Url::parse(raw.trim()).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.host_str()?;
    let parts: Vec<_> = url.path_segments()?.filter(|part| !part.is_empty()).collect();
    let valid_path = match host {
        "soundcloud.com" | "www.soundcloud.com" | "m.soundcloud.com" => {
            parts.len() == 2
                && !matches!(parts[0], "discover" | "search" | "you" | "stations" | "charts" | "pages")
                && !matches!(parts[1], "tracks" | "albums" | "sets" | "reposts" | "likes")
        }
        "on.soundcloud.com" | "snd.sc" => parts.len() == 1,
        _ => false,
    };
    if !valid_path { return None; }
    url.set_fragment(None);
    url.set_query(None);
    Some(url.into())
}

#[derive(Clone, Debug)]
pub enum SearchPage {
    Songs(Vec<Track>),
    Videos(Vec<Track>),
    Artists(Vec<Artist>),
    Albums(Vec<Album>),
    Playlists(Vec<Playlist>),
}

impl SearchPage {
    fn empty(filter: SearchFilter) -> Self {
        match filter {
            SearchFilter::Songs => Self::Songs(Vec::new()),
            SearchFilter::Videos => Self::Videos(Vec::new()),
            SearchFilter::Artists => Self::Artists(Vec::new()),
            SearchFilter::Albums => Self::Albums(Vec::new()),
            SearchFilter::Playlists => Self::Playlists(Vec::new()),
        }
    }
}

enum YtOp {
    Search { query: String },
    Suggestions { query: String },
    SearchMore { query: String, offset: usize, filter: SearchFilter },
    Album { id: String },
    TrackInfo { id: String, compact: bool },
    Artist { id: String, portrait_only: bool },
    ArtistSongs {
        browse_id: String,
        params: Option<String>,
        continuation: Option<String>,
        all_releases: bool,
    },
    GetUserInfo,
    GetHomeSections { continuation: Option<String> },
    GetExploreReleases { page: Option<yt_catalog::discovery::Cursor> },
    SendHomeFeedback { token: HomeFeedbackToken },
    GetMixedForYou { page: Option<yt_catalog::discovery::Cursor> },
    GetPlaylists,
    GetPlaylistTracks {
        playlist_id: String,
        limit: Option<usize>,
        continuation: Option<String>,
    },
    LibraryConfirmedLikes { known_ids: Vec<String> },
    GetLibrary { tab: LibraryTab, limit: Option<usize> },
    GetLibraryRaw { tab: &'static str, limit: Option<usize> },
    ShuffleLibrarySongs,
    CreatePlaylist { title: String },
    EditPlaylist { playlist_id: String, title: String },
    DeletePlaylist { playlist_id: String },
    AddPlaylistItems {
        playlist_id: String,
        video_ids: Vec<String>,
        duplicates: bool,
    },
    RateSong { video_id: String, status: LikeStatus },
    RatePlaylist { playlist_id: String, status: LikeStatus },
    AddHistoryItem { video_id: String },
    SubscribeArtist { channel_id: String },
    UnsubscribeArtist { channel_id: String },
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Reply {
    info: Option<serde_json::Value>,
    loudness: Option<f64>,
    stream_expires: Option<u64>,
    native_media: Option<String>,
    native_cache_media: Option<String>,
    native_stream_scope: Option<String>,
    call_id: Option<u64>,
    success: Option<bool>,
    liked: Option<bool>,
    token: Option<String>,
    refresh_token: Option<String>,
    event: Option<serde::de::IgnoredAny>,
    status: Option<String>,
    code: Option<serde_json::Value>,
    message: Option<String>,
    results: Option<serde_json::Value>,
    #[serde(skip)]
    native_search: Option<Box<Results>>,
    #[serde(skip)]
    native_discovery: Box<[yt_catalog::discovery::Cursor]>,
    soundcloud_extra: Option<RawSoundCloudExtra>,
    resolved_soundcloud_kind: Option<String>,
    resolved_soundcloud_url: Option<String>,
    suggestions: Option<Vec<String>>,
    items: Option<Vec<Row>>,
    #[serde(default, deserialize_with = "reply_id")]
    id: Option<String>,
    title: Option<String>,
    artist: Option<String>,
    uploader_url: Option<String>,
    followers_count: Option<u64>,
    albums: Option<Vec<Row>>,
    #[serde(rename = "type")]
    album_type: Option<String>,
    #[serde(rename = "albumType")]
    yandex_album_type: Option<String>,
    thumb_url: Option<String>,
    #[serde(default)]
    artists: Vec<Option<String>>,
    #[serde(default)]
    artist_ids: Vec<Option<String>>,
    #[serde(default, deserialize_with = "reply_id")]
    year: Option<String>,
    #[serde(default, deserialize_with = "reply_duration")]
    duration: Option<String>,
    privacy: Option<String>,
    track_count: Option<usize>,
    audio_playlist_id: Option<String>,
    like_status: Option<String>,
    is_pinned: Option<bool>,
    #[serde(alias = "menu_tokens")]
    menu_tokens: Option<serde_json::Value>,
    owned: Option<bool>,
    tracks: Option<Vec<Row>>,
    continuation: Option<String>,
    profile_type: Option<String>,
    name: Option<String>,
    description: Option<String>,
    channel_id: Option<String>,
    subscribed: Option<bool>,
    subscribers: Option<String>,
    monthly_listeners: Option<String>,
    views: Option<String>,
    artist_pro: Option<bool>,
    verified: Option<bool>,
    top_songs: Option<Vec<Row>>,
    albums_preview: Option<Vec<Row>>,
    albums_id: Option<String>,
    albums_params: Option<String>,
    singles_preview: Option<Vec<Row>>,
    singles_id: Option<String>,
    singles_params: Option<String>,
    videos_preview: Option<Vec<Row>>,
    videos_id: Option<String>,
    playlists_preview: Option<Vec<Row>>,
    playlists_id: Option<String>,
    related: Option<Vec<Row>>,
    see_all_songs_id: Option<String>,
    see_all_songs_params: Option<String>,
    url: Option<String>,
    authenticated: Option<bool>,
    connected: Option<bool>,
    username: Option<String>,
    avatar_url: Option<String>,
    sections: Option<Vec<SectionRow>>,
    playlists: Option<Vec<PlaylistRow>>,
    playlist_id: Option<String>,
    author: Option<serde_json::Value>,
    unavailable_count: Option<usize>,
    mixes: Option<Vec<MixRow>>,
    stations: Option<Vec<StationRow>>,
    batch_id: Option<String>,
    comments: Option<Vec<CommentRow>>,
}

// В ответе /me ID числовой, у остальных команд каталога он строковый.
fn reply_id<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Id { Text(String), Number(u64) }
    Ok(Option::<Id>::deserialize(de)?.map(|value| match value {
        Id::Text(s) => s,
        Id::Number(n) => n.to_string(),
    }))
}

#[test]
fn soundcloud_me_with_numeric_id_does_not_break_the_rpc_session() {
    let reply: Reply = serde_json::from_str(r#"{"callId":2,"status":"ok","id":123,"connected":true}"#).unwrap();
    assert_eq!(reply.id.as_deref(), Some("123"));
    assert_eq!(reply.connected, Some(true));
}

fn format_sc_duration(seconds: f64) -> Option<String> {
    if !seconds.is_finite() || !(0.0..86400.0).contains(&seconds) {
        return None;
    }
    let seconds = seconds as u32;
    Some(format!("{}:{:02}", seconds / 60, seconds % 60))
}

fn reply_duration<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum DurationValue { Text(String), Seconds(f64) }
    Ok(match Option::<DurationValue>::deserialize(de)? {
        Some(DurationValue::Text(text)) => Some(text),
        Some(DurationValue::Seconds(seconds)) => format_sc_duration(seconds),
        None => None,
    })
}

impl Reply {
    fn check(self) -> Result<Self, String> {
        match self.status.as_deref() {
            Some("ok") => Ok(self),
            Some("unauthorized") => Err(crate::sc_auth::UNAUTHORIZED.into()),
            Some("error") => match self.code.as_ref().and_then(serde_json::Value::as_str) {
                Some(code @ ("cancelled" | "timeout" | "browser_unavailable" | "rate_limited")) => Err(code.to_owned()),
                _ => Err(self.message.filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Catalog request failed".into())),
            },
            _ => Err("Invalid catalog response: missing or unknown status".into()),
        }
    }

    fn into_album(self) -> Result<AlbumDetail, String> {
        let tracks = self.tracks
            .ok_or_else(|| "Invalid catalog response: missing album tracks".to_string())?;
        Ok(AlbumDetail {
            id: required(self.id)
                .ok_or_else(|| "Invalid catalog response: missing album ID".to_string())?,
            title: required(self.title)
                .ok_or_else(|| "Invalid catalog response: missing album title".to_string())?,
            album_type: self.album_type,
            artists: self.artists,
            artist_ids: self.artist_ids.into_iter().map(required).collect(),
            year: self.year,
            artwork: optional_artwork(self.thumb_url),
            audio_playlist_id: self.audio_playlist_id,
            like_status: self.like_status,
            is_pinned: self.is_pinned,
            feedback: HomeFeedback::parse(self.menu_tokens),
            owned: self.owned,
            tracks: tracks.into_iter().filter_map(Row::entity_track).collect(),
            continuation: self.continuation,
            track_count: self.track_count,
            duration: self.duration,
        })
    }

    fn into_artist(self) -> Result<ArtistProfile, String> {
        match self.profile_type.as_deref() {
            Some("channel") => Ok(ArtistProfile::Channel(ChannelDetail {
                channel_id: required(self.channel_id)
                    .ok_or_else(|| "Invalid catalog response: missing channel ID".to_string())?,
                name: required(self.name)
                    .ok_or_else(|| "Invalid catalog response: missing channel name".to_string())?,
                description: self.description.unwrap_or_default(),
                artwork: optional_artwork(self.thumb_url),
                subscribed: self.subscribed.unwrap_or_default(),
                subscribers: self.subscribers,
                videos_preview: self.videos_preview.unwrap_or_default()
                    .into_iter().filter_map(Row::entity_track).collect(),
                videos_id: self.videos_id,
                video_tail: self.tracks.map(|rows| Box::new(ArtistSongsPage {
                    items: rows.into_iter().filter_map(Row::entity_track).map(ArtistSongsItem::Track).collect(),
                    continuation: self.continuation,
                })),
            })),
            None | Some("artist") => Ok(ArtistProfile::Artist(ArtistDetail {
                name: required(self.name)
                    .ok_or_else(|| "Invalid catalog response: missing artist name".to_string())?,
                description: self.description.unwrap_or_default(),
                artwork: optional_artwork(self.thumb_url),
                channel_id: self.channel_id,
                subscribed: self.subscribed.unwrap_or_default(),
                subscribers: self.subscribers,
                monthly_listeners: self.monthly_listeners,
                views: self.views,
                artist_pro: self.artist_pro.unwrap_or_default(),
                verified: self.verified.unwrap_or_default(),
                top_songs: self.top_songs.unwrap_or_default()
                    .into_iter().filter_map(Row::entity_track).collect(),
                albums_preview: self.albums_preview.unwrap_or_default()
                    .into_iter().filter_map(Row::album).collect(),
                albums_id: self.albums_id,
                albums_params: self.albums_params,
                singles_preview: self.singles_preview.unwrap_or_default()
                    .into_iter().filter_map(Row::album).collect(),
                singles_id: self.singles_id,
                singles_params: self.singles_params,
                videos_preview: self.videos_preview.unwrap_or_default()
                    .into_iter().filter_map(Row::entity_track).collect(),
                videos_id: self.videos_id,
                playlists_preview: self.playlists_preview.unwrap_or_default()
                    .into_iter().filter_map(Row::playlist).collect(),
                playlists_id: self.playlists_id,
                related: self.related.unwrap_or_default()
                    .into_iter().filter_map(Row::artist).collect(),
                see_all_songs_id: self.see_all_songs_id,
                see_all_songs_params: self.see_all_songs_params,
            })),
            Some(_) => Err("Invalid catalog response: unknown artist profile type".into()),
        }
    }

    fn into_artist_songs(self) -> Result<ArtistSongsPage, String> {
        let rows = self.tracks
            .ok_or_else(|| "Invalid catalog response: missing artist songs".to_string())?;
        Ok(ArtistSongsPage {
            items: rows.into_iter().filter_map(Row::artist_songs_item).collect(),
            continuation: self.continuation,
        })
    }

    fn home_feedback_confirmed(self) -> bool {
        self.status.as_deref() == Some("ok") && self.success == Some(true)
    }

    fn into_home_page(self) -> HomePage {
        let sections = self.sections.unwrap_or_default()
            .into_iter()
            .filter_map(SectionRow::into_section)
            .collect();
        HomePage { sections, continuation: self.continuation }
    }

    fn into_playlist_page(self, fallback_id: String, fallback_title: &str) -> Result<PlaylistPage, String> {
        let tracks = self.tracks
            .ok_or_else(|| "Invalid catalog response: missing playlist tracks".to_string())?;
        let parsed: Vec<EntityTrack> = tracks.into_iter().filter_map(Row::entity_track).collect();
        let track_count = self.track_count.or(Some(parsed.len()));
        Ok(PlaylistPage {
            id: required(self.id).unwrap_or(fallback_id),
            title: required(self.title).unwrap_or_else(|| fallback_title.to_owned()),
            description: required(self.description),
            author: parse_flexible_author(self.author.as_ref()),
            thumb_url: optional_artwork(self.thumb_url),
            owned: self.owned.unwrap_or(false),
            is_pinned: self.is_pinned,
            feedback: HomeFeedback::parse(self.menu_tokens),
            track_count,
            unavailable_count: self.unavailable_count.unwrap_or(0),
            year: required(self.year),
            duration: required(self.duration),
            privacy: required(self.privacy),
            tracks: parsed,
            continuation: self.continuation,
        })
    }

    fn into_comments_page(self) -> CommentsPage {
        let comments = self.comments.unwrap_or_default()
            .into_iter()
            .filter_map(CommentRow::into_comment)
            .collect();
        CommentsPage {
            description: required(self.description),
            comments,
            continuation: required(self.continuation),
        }
    }
}

impl LyricsData {
    fn from_text(source: Option<String>, instrumental: bool, synced: Option<&str>, plain: Option<&str>) -> Self {
        if let Some(synced) = synced.filter(|s| !s.trim().is_empty()) {
            let lines = parse_lrc_lines(synced);
            let is_synced = lines.iter().any(|l| l.time_ms.is_some());
            if !lines.is_empty() {
                return LyricsData { lines, synced: is_synced, source, instrumental };
            }
        }
        let lines = plain
            .filter(|text| text.len() <= 1024 * 1024)
            .map(|text| {
                text.lines().take(16384)
                    .map(|line| LyricLine { time_ms: None, text: line.trim_end().to_owned() })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        LyricsData { lines, synced: false, source, instrumental }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommentRow {
    author: Option<String>,
    text: Option<String>,
    likes: Option<serde_json::Value>,
    #[serde(alias = "published")]
    time: Option<String>,
    timestamp: Option<f64>,
}

impl CommentRow {
    fn into_comment(self) -> Option<CommentItem> {
        let text = required(self.text)?;
        let author = required(self.author).unwrap_or_else(|| "User".into());
        Some(CommentItem {
            author,
            text,
            likes: value_to_string(self.likes),
            time: required(self.time),
            timestamp_ms: self.timestamp
                .filter(|s| s.is_finite() && *s >= 0.0 && *s < u64::MAX as f64 / 1000.0)
                .map(|s| (s * 1000.0).round() as u64),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SectionRow {
    title: Option<String>,
    category: Option<String>,
    home_role: Option<String>,
    #[serde(alias = "contents", default)]
    items: Vec<HomeItemRow>,
}

impl SectionRow {
    fn into_section(self) -> Option<HomeSection> {
        let mut items = Vec::new();
        let mut feedback = HashMap::new();
        for mut row in self.items {
            let actions = HomeFeedback::parse(row.menu_tokens.take());
            if let Some(item) = row.into_home_item() {
                if !actions.is_empty() {
                    feedback.insert(items.len(), actions);
                }
                items.push(item);
            }
        }
        if items.is_empty() { return None; }
        Some(HomeSection {
            title: self.title.unwrap_or_default(),
            category: self.category.unwrap_or_else(|| "mixed".into()),
            home_role: required(self.home_role),
            items,
            feedback,
        })
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HomeItemRow {
    id: Option<String>,
    #[serde(rename = "type")]
    item_type: Option<String>,
    #[serde(alias = "display_type")]
    display_type: Option<String>,
    #[serde(alias = "menu_tokens")]
    menu_tokens: Option<serde_json::Value>,
    title: Option<String>,
    name: Option<String>,
    #[serde(default)]
    artists: Vec<Option<String>>,
    #[serde(default)]
    artist_ids: Vec<Option<String>>,
    thumb_url: Option<String>,
    album_id: Option<String>,
    playlist_id: Option<String>,
    audio_playlist_id: Option<String>,
    browse_id: Option<String>,
    video_id: Option<String>,
    year: Option<serde_json::Value>,
    description: Option<String>,
    is_pinned: Option<bool>,
    duration: Option<serde_json::Value>,
    views: Option<serde_json::Value>,
    source: Option<String>,
}

fn value_to_string(value: Option<serde_json::Value>) -> Option<String> {
    match value? {
        serde_json::Value::String(s) => required(Some(s)),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

impl HomeItemRow {
    fn into_home_item(self) -> Option<HomeItem> {
        let title = required(self.title).or_else(|| required(self.name))?;
        let item_type = required(self.item_type).unwrap_or_else(|| "unknown".into()).to_ascii_lowercase();
        let video_id = required(self.video_id);
        let id = required(self.id);
        // У одной карточки могут быть разные идентификаторы витрины и самого трека.
        let id = if matches!(item_type.as_str(), "song" | "video") && !matches!(self.source.as_deref(), Some("soundcloud" | "yandex")) {
            video_id.or(id)
        } else {
            id.or(video_id)
        }.or_else(|| required(self.browse_id)).or_else(|| required(self.playlist_id.clone()))?;
        let playlist_id = required(self.playlist_id).or_else(|| required(self.audio_playlist_id));
        Some(HomeItem {
            id,
            item_type,
            display_type: required(self.display_type),
            title,
            artists: self.artists,
            artist_ids: self.artist_ids.into_iter().map(required).collect(),
            thumb_url: optional_artwork(self.thumb_url),
            album_id: required(self.album_id),
            playlist_id,
            year: value_to_string(self.year),
            description: required(self.description),
            is_pinned: self.is_pinned.unwrap_or(false),
            duration: value_to_string(self.duration),
            views: value_to_string(self.views),
            source: required(self.source),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlaylistRow {
    id: Option<String>,
    url: Option<String>,
    artist: Option<String>,
    track_count: Option<usize>,
    title: Option<String>,
    author: Option<serde_json::Value>,
    #[serde(default)]
    artists: Vec<Option<String>>,
    thumb_url: Option<String>,
    item_count: Option<serde_json::Value>,
    count: Option<serde_json::Value>,
    owned: Option<bool>,
    #[serde(alias = "can_add")]
    can_add: Option<bool>,
}

impl PlaylistRow {
    fn into_playlist(self) -> Option<Playlist> {
        let author = parse_flexible_author(self.author.as_ref())
            .or_else(|| {
                let joined = artist_names(self.artists);
                (!joined.is_empty()).then_some(joined)
            });
        let art = optional_artwork(self.thumb_url);
        let count = value_to_string(self.item_count.or(self.count));
        Some(Playlist {
            id: required(self.id)?,
            title: required(self.title)?,
            author,
            artwork: art.clone(),
            thumb_url: art,
            count,
            owned: self.owned.unwrap_or(false),
            can_add: self.can_add.unwrap_or(false),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MixRow {
    title: Option<String>,
    playlist_id: Option<String>,
    thumb_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StationRow {
    id: Option<String>,
    title: Option<String>,
    thumb_url: Option<String>,
}

fn parse_flexible_author(value: Option<&serde_json::Value>) -> Option<String> {
    let val = value?;
    match val {
        serde_json::Value::String(s) => required(Some(s.clone())),
        serde_json::Value::Object(map) => {
            map.get("name").and_then(serde_json::Value::as_str).and_then(|s| required(Some(s.to_owned())))
        }
        serde_json::Value::Array(arr) => {
            let names: Vec<Option<String>> = arr.iter().map(|el| match el {
                serde_json::Value::String(s) => Some(s.clone()),
                serde_json::Value::Object(m) => m.get("name").and_then(serde_json::Value::as_str).map(str::to_owned),
                _ => None,
            }).collect();
            let joined = artist_names(names);
            (!joined.is_empty()).then_some(joined)
        }
        _ => None,
    }
}

fn parse_lrc_timestamp(tag: &str) -> Option<u64> {
    let (mins_str, secs_str) = tag.split_once(':')?;
    let mins: u64 = mins_str.trim().parse().ok()?;
    let (whole_str, frac_str) = match secs_str.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (secs_str, None),
    };
    let secs: u64 = whole_str.trim().parse().ok()?;
    let frac_ms: u64 = match frac_str {
        None => 0,
        Some(f) => {
            let f = f.trim();
            if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) { return None; }
            match f.len() {
                1 => f.parse::<u64>().ok()? * 100,
                2 => f.parse::<u64>().ok()? * 10,
                _ => f[..3].parse::<u64>().ok()?,
            }
        }
    };
    mins.checked_mul(60)?.checked_add(secs)?.checked_mul(1000)?.checked_add(frac_ms)
}

fn parse_lrc_lines(raw: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    let mut expanded = 0usize;
    for raw_line in raw.lines() {
        let mut rest = raw_line.trim();
        let mut stamps = Vec::new();
        while let Some(after_open) = rest.strip_prefix('[') {
            let Some(close) = after_open.find(']') else { break; };
            let tag = &after_open[..close];
            if let Some(ms) = parse_lrc_timestamp(tag) {
                stamps.push(ms);
                rest = after_open[close + 1..].trim_start();
            } else {
                break;
            }
        }
        // Одна строка LRC может содержать много меток одного и того же текста.
        let copies = stamps.len().max(1);
        expanded = expanded.saturating_add(rest.len().saturating_mul(copies));
        if lines.len() + copies > 16_384 || expanded > 1024 * 1024 { return Vec::new(); }
        let text = rest.trim().to_owned();
        if stamps.is_empty() {
            if !text.is_empty() {
                lines.push(LyricLine { time_ms: None, text });
            }
        } else {
            for ms in stamps {
                lines.push(LyricLine { time_ms: Some(ms), text: text.clone() });
            }
        }
    }
    if lines.iter().any(|l| l.time_ms.is_some()) {
        lines.sort_by_key(|l| l.time_ms.unwrap_or(u64::MAX));
    }
    lines
}

#[derive(Default, Deserialize)]
struct Results {
    top: Option<Row>,
    correction: Option<String>,
    #[serde(default)]
    tracks: Vec<Row>,
    #[serde(default)]
    artists: Vec<Row>,
    #[serde(default)]
    albums: Vec<Row>,
    #[serde(default)]
    playlists: Vec<Row>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Row {
    result_type: Option<String>,
    #[serde(rename = "type")]
    item_type: Option<String>,
    category: Option<String>,
    id: Option<String>,
    url: Option<String>,
    #[serde(default, deserialize_with = "reply_id")]
    sc_id: Option<String>,
    uploader_url: Option<String>,
    title: Option<String>,
    name: Option<String>,
    #[serde(default)]
    artists: Vec<Option<String>>,
    #[serde(default)]
    artist_names: Vec<Option<String>>,
    artist: Option<String>,
    author: Option<serde_json::Value>,
    #[serde(default)]
    artist_ids: Vec<Option<String>>,
    #[serde(rename = "album")]
    album_name: Option<String>,
    album_id: Option<String>,
    playlist_id: Option<String>,
    audio_playlist_id: Option<String>,
    duration: Option<serde_json::Value>,
    views: Option<serde_json::Value>,
    #[serde(alias = "playCount")]
    play_count: Option<serde_json::Value>,
    plays: Option<serde_json::Value>,
    count: Option<serde_json::Value>,
    description: Option<String>,
    #[serde(default, deserialize_with = "reply_id")]
    subscribers: Option<String>,
    #[serde(default)]
    best: bool,
    tier: Option<String>,
    like_status: Option<String>,
    like_target_id: Option<String>,
    year: Option<String>,
    thumb_url: Option<String>,
    is_available: Option<bool>,
}

fn required(value: Option<String>) -> Option<String> {
    value.filter(|s| !s.trim().is_empty())
}

fn optional_artwork(value: Option<String>) -> Option<String> {
    value.filter(|s| !s.is_empty())
}

fn artist_names(values: Vec<Option<String>>) -> String {
    let mut artists = values.into_iter().flatten().filter(|s| !s.trim().is_empty());
    let mut result = artists.next().unwrap_or_default();
    for artist in artists { result.push_str(", "); result.push_str(&artist); }
    result
}

fn resolve_artist_string(
    artists: Vec<Option<String>>,
    artist_names_alt: Vec<Option<String>>,
    artist_single: Option<String>,
    author: Option<&serde_json::Value>,
) -> String {
    let primary = artist_names(artists);
    if !primary.is_empty() {
        return primary;
    }
    let secondary = artist_names(artist_names_alt);
    if !secondary.is_empty() {
        return secondary;
    }
    if let Some(single) = required(artist_single) {
        return single;
    }
    parse_flexible_author(author).unwrap_or_default()
}

fn format_library_description(
    count: Option<serde_json::Value>,
    description: Option<String>,
    subscribers: Option<String>,
) -> Option<String> {
    if let Some(desc) = required(description) {
        return Some(desc);
    }
    if let Some(raw_count) = value_to_string(count) {
        if let Ok(n) = raw_count.parse::<u64>() {
            return Some(if n == 1 {
                "1 track".to_owned()
            } else {
                format!("{n} tracks")
            });
        }
        return Some(raw_count);
    }
    required(subscribers)
}

impl Row {
    fn track(self) -> Option<Track> {
        if self.is_available == Some(false) { return None; }
        let duration = value_to_string(self.duration);
        let album = required(self.album_name);
        let artist = resolve_artist_string(
            self.artists,
            self.artist_names,
            self.artist,
            self.author.as_ref(),
        );
        Some(Track {
            id: required(self.id)?, title: required(self.title)?, artist,
            album, artwork: optional_artwork(self.thumb_url), duration, local: None, direct: None,
        })
    }

    fn entity_track(self) -> Option<EntityTrack> {
        let artists_for_field = self.artists.clone();
        let artist = resolve_artist_string(
            self.artists,
            self.artist_names,
            self.artist,
            self.author.as_ref(),
        );
        let duration = value_to_string(self.duration);
        let views = value_to_string(self.views)
            .or_else(|| value_to_string(self.play_count))
            .or_else(|| value_to_string(self.plays));
        let is_popular = self.best
            || self.tier.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("popular") || t.eq_ignore_ascii_case("best"));
        let track_album = required(self.album_name.clone());
        Some(EntityTrack::new(EntityTrackData {
            track: Track {
                id: required(self.id)?, title: required(self.title)?, artist,
                album: track_album, artwork: optional_artwork(self.thumb_url), duration: duration.clone(), local: None, direct: None,
            },
            artists: artists_for_field,
            artist_ids: self.artist_ids,
            album: self.album_name,
            album_id: self.album_id,
            playlist_id: self.playlist_id,
            audio_playlist_id: self.audio_playlist_id,
            duration,
            views,
            is_popular,
            like_status: self.like_status,
            is_available: self.is_available,
        }))
    }

    fn artist(self) -> Option<Artist> {
        Some(Artist {
            id: required(self.id)?, name: required(self.name.or(self.title))?,
            artwork: optional_artwork(self.thumb_url),
        })
    }

    fn album(self) -> Option<Album> {
        Some(Album {
            id: required(self.id)?, title: required(self.title.or(self.name))?,
            artist: artist_names(self.artists), year: self.year, artwork: optional_artwork(self.thumb_url),
            album_type: self.item_type.or(self.category),
        })
    }

    fn entity_album(self) -> Option<EntityAlbum> {
        let album_type = self.item_type.or(self.category);
        Some(EntityAlbum {
            artists: self.artists.clone(),
            album: Album {
                id: required(self.id)?, title: required(self.title.or(self.name))?,
                artist: artist_names(self.artists), year: self.year,
                artwork: optional_artwork(self.thumb_url), album_type: album_type.clone(),
            },
            album_type,
            artist_ids: self.artist_ids,
        })
    }

    fn playlist(self) -> Option<Playlist> {
        let author = artist_names(self.artists);
        let art = optional_artwork(self.thumb_url);
        Some(Playlist {
            id: required(self.id)?,
            title: required(self.title)?,
            author: (!author.is_empty()).then_some(author),
            artwork: art.clone(),
            thumb_url: art,
            count: None,
            owned: false,
            can_add: false,
        })
    }

    fn artist_songs_item(self) -> Option<ArtistSongsItem> {
        if self.item_type.is_some() {
            self.entity_album().map(ArtistSongsItem::Album)
        } else {
            self.entity_track().map(ArtistSongsItem::Track)
        }
    }

    fn top(self) -> Option<SearchResult> {
        if matches!(self.result_type.as_deref(), Some("song" | "video")) {
            let song = self.result_type.as_deref() == Some("song");
            let track = self.track()?;
            return Some(if song { SearchResult::Song(track) } else { SearchResult::Video(track) });
        }
        if self.result_type.as_deref() == Some("artist") { return self.artist().map(SearchResult::Artist); }
        if self.result_type.as_deref() == Some("album") { return self.album().map(SearchResult::Album); }
        if self.result_type.as_deref() == Some("playlist") { return self.playlist().map(SearchResult::Playlist); }
        None
    }
}

fn collect_tracks(rows: impl IntoIterator<Item = Row>) -> Vec<Track> {
    let mut tracks = Vec::new();
    for track in rows.into_iter().filter_map(Row::track) {
        if !tracks.iter().any(|existing: &Track| existing.id == track.id) { tracks.push(track); }
    }
    tracks
}

impl Results {
    fn parse(self) -> SearchResults {
        SearchResults {
            top: self.top.and_then(Row::top), correction: self.correction,
            soundcloud: Vec::new(),
            tracks: collect_tracks(self.tracks),
            artists: self.artists.into_iter().filter_map(Row::artist).collect(),
            albums: self.albums.into_iter().filter_map(Row::album).collect(),
            playlists: self.playlists.into_iter().filter_map(Row::playlist).collect(),
        }
    }
}

impl SearchResults {
    fn tracks(self) -> Vec<Track> {
        let top = match self.top {
            Some(SearchResult::Song(track) | SearchResult::Video(track)) => Some(track),
            _ => None,
        };
        let mut tracks = Vec::with_capacity(self.tracks.len() + usize::from(top.is_some()));
        if let Some(track) = top { tracks.push(track); }
        for track in self.tracks {
            if !tracks.iter().any(|existing| existing.id == track.id) { tracks.push(track); }
        }
        tracks
    }
}


/// A single cancellable request. Clones refer to the same cancellation flag.
#[derive(Clone, Default)]
pub struct CatalogCall {
    #[allow(dead_code)]
    home: bool,
    state: Arc<Mutex<CallState>>,
}

#[derive(Default)]
struct CallState {
    liked_route: Option<yt_catalog::LikedRoute>,
    cancelled: bool,
}

pub const CANCELLED: &str = "Catalog request cancelled";
pub(crate) const YOUTUBE_SESSION_EXPIRED: &str = "YouTube Music session expired";
pub(crate) const INVALID_LIKED_CURSOR: &str = "Invalid YouTube Music Liked Songs continuation";

impl CatalogCall {
    pub(crate) fn native_liked_cursor(&self) -> bool {
        matches!(lock(&self.state).liked_route, Some(yt_catalog::LikedRoute::Native(_)))
    }

    pub fn new() -> Self { Self::default() }

    pub(crate) fn for_home() -> Self {
        Self { home: true, ..Self::default() }
    }

    pub(crate) fn cancel_playback(&self) {
        self.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        lock(&self.state).cancelled
    }

    pub fn cancel(&self) {
        lock(&self.state).cancelled = true;
    }
}

fn validate_query(query: &str) -> Result<bool, String> {
    if query.trim().is_empty() { return Ok(false); }
    if query.len() > 4096 { return Err("Search query is too long".into()); }
    Ok(true)
}

/// Runs the backend `search` command and retains every typed result collection.
pub fn search_results(query: String, call: CatalogCall) -> Result<SearchResults, String> {
    if !validate_query(&query)? { return Ok(SearchResults::default()); }
    if let Some(link) = youtube_video_link(&query) {
        let id = link.map_err(|_| "Invalid YouTube video link")?;
        let reply = rpc(YtOp::TrackInfo { id: id.clone(), compact: true }, Duration::from_secs(20), &call)?;
        return youtube_link_results(&id, reply.info.unwrap_or_default());
    }
    let reply = rpc(YtOp::Search { query }, Duration::from_secs(45), &call)?;
    if let Some(results) = reply.native_search { return Ok(results.parse()); }
    let value = reply.results
        .ok_or_else(|| "Invalid catalog response: missing search results".to_string())?;
    serde_json::from_value::<Results>(value)
        .map(Results::parse)
        .map_err(|e| format!("Invalid catalog search results: {e}"))
}

#[derive(Deserialize)]
struct SoundCloudSearchRow {
    url: String,
    title: Option<String>,
    artist: Option<String>,
    duration: Option<f64>,
    #[serde(rename = "thumbUrl")]
    thumb_url: Option<String>,
}

fn soundcloud_search_artwork(raw: String) -> Option<String> {
    let url = url::Url::parse(&raw).ok()?;
    let host = url.host_str()?;
    (url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && (host == "sndcdn.com" || host.ends_with(".sndcdn.com")))
        .then(|| url.into())
}

#[derive(Deserialize)]
struct RawSoundCloudExtra {
    artists: Vec<RawSoundCloudEntity>,
    albums: Vec<RawSoundCloudEntity>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSoundCloudEntity {
    url: String,
    title: Option<String>,
    name: Option<String>,
    artist: Option<String>,
    thumb_url: Option<String>,
}

impl RawSoundCloudExtra {
    fn normalize(self) -> SoundCloudSearchExtra {
        let convert = |kind, rows: Vec<RawSoundCloudEntity>| {
            let mut seen = std::collections::HashSet::new();
            rows.into_iter().filter_map(|row| {
                let url = soundcloud_entity_url(&row.url, kind)?;
                let title = match kind {
                    SoundCloudEntityKind::Artist => row.name,
                    SoundCloudEntityKind::Album | SoundCloudEntityKind::Playlist => row.title,
                }.filter(|title| !title.trim().is_empty())?;
                if !seen.insert(url.clone()) { return None; }
                Some(SoundCloudSearchEntity {
                    url,
                    title,
                    artist: row.artist.filter(|artist| !artist.trim().is_empty()),
                    artwork: row.thumb_url.and_then(soundcloud_search_artwork),
                })
            }).collect()
        };
        SoundCloudSearchExtra {
            artists: convert(SoundCloudEntityKind::Artist, self.artists),
            albums: convert(SoundCloudEntityKind::Album, self.albums),
        }
    }
}

pub fn search_soundcloud_extra(query: String, call: CatalogCall) -> Result<SoundCloudSearchExtra, String> {
    if !validate_query(&query)? { return Ok(SoundCloudSearchExtra::default()); }
    let reply = ScQuery::Extra(&query).run(&call)?;
    reply.soundcloud_extra.map(RawSoundCloudExtra::normalize)
        .ok_or_else(|| "Missing SoundCloud entity search results".to_owned())
}

fn parse_soundcloud_search(value: serde_json::Value) -> Result<Vec<SoundCloudSearchTrack>, String> {
    let rows = serde_json::from_value::<Vec<serde_json::Value>>(value)
        .map_err(|_| "Invalid SoundCloud search response".to_owned())?;
    let mut tracks = Vec::new();
    for row in rows {
        let Ok(row) = serde_json::from_value::<SoundCloudSearchRow>(row) else { continue; };
        let Some(url) = soundcloud_track_url(&row.url) else { continue; };
        let Some(title) = row.title.filter(|title| !title.trim().is_empty()) else { continue; };
        if tracks.iter().any(|existing: &SoundCloudSearchTrack| existing.url == url) { continue; }
        tracks.push(SoundCloudSearchTrack {
            url,
            title,
            artist: row.artist.unwrap_or_default(),
            duration: row.duration.and_then(format_sc_duration),
            artwork: row.thumb_url.and_then(soundcloud_search_artwork),
        });
    }
    Ok(tracks)
}

pub fn search_soundcloud(query: String, call: CatalogCall) -> Result<Vec<SoundCloudSearchTrack>, String> {
    if !validate_query(&query)? { return Ok(Vec::new()); }
    let reply = ScQuery::Search(&query, 5).run(&call)?;
    parse_soundcloud_search(reply.results.ok_or_else(|| "Missing SoundCloud search results".to_owned())?)
}

#[derive(Clone, Debug)]
pub enum SoundCloudResolution {
    Tracks(Vec<SoundCloudSearchTrack>),
    Entity(String, SoundCloudEntityKind),
}

fn soundcloud_link_reply(url: String, reply: Reply) -> Result<SoundCloudResolution, String> {
    let kind = match reply.resolved_soundcloud_kind.as_deref() {
        Some("artist") => Some(SoundCloudEntityKind::Artist),
        Some("album") => Some(SoundCloudEntityKind::Album),
        Some("playlist") => Some(SoundCloudEntityKind::Playlist),
        _ => None,
    };
    if let Some(kind) = kind {
        let permalink = reply.resolved_soundcloud_url.as_deref()
            .and_then(|resolved| soundcloud_entity_url(resolved, kind))
            .ok_or("Invalid resolved SoundCloud entity URL")?;
        return Ok(SoundCloudResolution::Entity(permalink, kind));
    }
    let track = SoundCloudSearchTrack {
        title: reply.title.filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| "SoundCloud".to_owned()),
        artist: reply.artist.unwrap_or_default(),
        duration: reply.duration,
        artwork: reply.thumb_url.and_then(soundcloud_search_artwork),
        url: reply.resolved_soundcloud_url.as_deref().and_then(soundcloud_track_url).unwrap_or(url),
    };
    Ok(SoundCloudResolution::Tracks(vec![track]))
}

pub fn resolve_soundcloud_link(url: String, call: CatalogCall) -> Result<SoundCloudResolution, String> {
    let url = soundcloud_track_url(&url).ok_or("Invalid SoundCloud track URL")?;
    let reply = ScQuery::Track(&url).run(&call)?;
    soundcloud_link_reply(url, reply)
}

pub fn get_search_suggestions(query: String, call: CatalogCall) -> Result<Vec<String>, String> {
    if !validate_query(&query)? { return Ok(Vec::new()); }
    rpc(YtOp::Suggestions { query }, Duration::from_secs(30), &call)?.suggestions
        .ok_or_else(|| "Invalid catalog response: missing search suggestions".into())
}

/// Runs `search_more`; the filter determines both its wire value and page item type.
pub fn search_more(query: String, offset: usize, filter: SearchFilter, call: CatalogCall)
    -> Result<SearchPage, String> {
    if !validate_query(&query)? { return Ok(SearchPage::empty(filter)); }
    let items = rpc(YtOp::SearchMore { query, offset, filter }, Duration::from_secs(45), &call)?
        .items.ok_or_else(|| "Invalid catalog response: missing paginated results".to_string())?;
    Ok(match filter {
        SearchFilter::Songs => SearchPage::Songs(collect_tracks(items)),
        SearchFilter::Videos => SearchPage::Videos(collect_tracks(items)),
        SearchFilter::Artists => SearchPage::Artists(items.into_iter().filter_map(Row::artist).collect()),
        SearchFilter::Albums => SearchPage::Albums(items.into_iter().filter_map(Row::album).collect()),
        SearchFilter::Playlists => SearchPage::Playlists(items.into_iter().filter_map(Row::playlist).collect()),
    })
}

/// Loads an album and its playable tracks through the correlated catalog session.
pub fn get_album(album_id: String, call: CatalogCall) -> Result<AlbumDetail, String> {
    if album_id.trim().is_empty() { return Err("Missing album ID".into()); }
    rpc(YtOp::Album { id: album_id }, Duration::from_secs(45), &call)?.into_album()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TrackInfo {
    video_details: Option<TrackInfoCredits>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TrackInfoCredits {
    video_id: Option<String>,
    #[serde(default)]
    artists: Vec<Option<String>>,
    #[serde(default)]
    artist_ids: Vec<Option<String>>,
}

pub(crate) fn youtube_resource_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(crate) fn youtube_video_id(id: &str) -> bool {
    id.len() == 11 && youtube_resource_id(id)
}

pub(crate) fn youtube_video_link(query: &str) -> Option<Result<String, ()>> {
    let raw = query.trim();
    let url = url::Url::parse(raw).ok()?;
    let short = match url.host_str()? {
        "youtu.be" | "www.youtu.be" => true,
        "youtube.com" | "www.youtube.com" | "music.youtube.com" | "m.youtube.com"
        | "youtube-nocookie.com" | "www.youtube-nocookie.com" => false,
        _ => return None,
    };
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty()
        || url.password().is_some() || url.port().is_some() || raw.contains('\\')
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Some(Err(()));
    }
    let path = url.path().trim_matches('/');
    let id = if short {
        path.to_owned()
    } else if path == "watch" {
        let mut ids = url.query_pairs().filter(|(k, _)| k == "v");
        let first = ids.next().map(|(_, value)| value.into_owned()).unwrap_or_default();
        if ids.next().is_some() { return Some(Err(())); }
        first
    } else if let Some(("shorts" | "embed" | "live" | "v", id)) = path.split_once('/') {
        id.to_owned()
    } else {
        return Some(Err(()));
    };
    Some(youtube_video_id(&id).then_some(id).ok_or(()))
}

fn youtube_link_results(id: &str, info: serde_json::Value) -> Result<SearchResults, String> {
    let details = &info["videoDetails"];
    let title = details["title"].as_str().unwrap_or_default().trim();
    if details["videoId"].as_str() != Some(id) || title.is_empty() {
        return Err("YouTube video not found".into());
    }
    let names = details["artists"].as_array().into_iter().flatten()
        .filter_map(|v| v.as_str()).filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join(", ");
    let artist = if names.is_empty() {
        details["author"].as_str().unwrap_or_default().trim_end_matches(" - Topic").to_owned()
    } else { names };
    let mut track = Track::from_saved_catalog(id.to_owned(), title.to_owned(), artist);
    let duration = &details["lengthSeconds"];
    track.duration = duration.as_f64().or_else(|| duration.as_str()?.parse().ok()).and_then(format_sc_duration);
    track.artwork = details["thumbnail"]["thumbnails"].as_array().into_iter().flatten()
        .filter_map(|v| Some((v["width"].as_u64().unwrap_or_default(), v["url"].as_str()?)))
        .filter(|(_, url)| url.starts_with("https://"))
        .max_by_key(|(width, _)| *width).map(|(_, url)| url.to_owned());
    Ok(SearchResults { top: Some(SearchResult::Video(track.clone())), tracks: vec![track], ..Default::default() })
}

pub(crate) fn youtube_channel_id(id: &str) -> bool {
    id.len() == 24 && id.starts_with("UC") && youtube_resource_id(id)
}

fn track_info_credit(details: TrackInfoCredits, video_id: &str, name: &str) -> Option<String> {
    if details.video_id.as_deref() != Some(video_id) { return None; }
    let mut matching = details.artists.iter().enumerate()
        .filter(|(_, candidate)| candidate.as_deref().is_some_and(|candidate| candidate.trim() == name));
    let (index, _) = matching.next()?;
    if matching.next().is_some() { return None; }
    details.artist_ids.get(index)?.as_deref()
        .filter(|id| youtube_channel_id(id))
        .map(str::to_owned)
}

pub(crate) fn get_track_artist_credit(video_id: String, name: String, call: CatalogCall) -> Result<Option<String>, String> {
    if !youtube_video_id(&video_id) { return Ok(None); }
    let reply = rpc(YtOp::TrackInfo { id: video_id.clone(), compact: true }, Duration::from_secs(20), &call)?;
    Ok(reply.info.and_then(|info| serde_json::from_value::<TrackInfo>(info).ok())
        .and_then(|info| info.video_details)
        .and_then(|details| track_info_credit(details, &video_id, &name)))
}

/// Loads either an official artist profile or a creator channel profile.
pub fn get_artist(artist_id: String, portrait_only: bool, call: CatalogCall) -> Result<ArtistProfile, String> {
    if artist_id.trim().is_empty() { return Err("Missing artist ID".into()); }
    rpc(YtOp::Artist { id: artist_id, portrait_only }, Duration::from_secs(45), &call)?.into_artist()
}

/// Loads artist songs, videos or discography items, optionally from a continuation token.
pub fn get_artist_songs(
    browse_id: String,
    params: Option<String>,
    continuation: Option<String>,
    call: CatalogCall,
) -> Result<ArtistSongsPage, String> {
    get_artist_items(browse_id, params, continuation, false, call)
}

pub fn get_artist_releases(
    browse_id: String,
    params: Option<String>,
    continuation: Option<String>,
    call: CatalogCall,
) -> Result<ArtistSongsPage, String> {
    get_artist_items(browse_id, params, continuation, true, call)
}

fn get_artist_items(
    browse_id: String,
    params: Option<String>,
    continuation: Option<String>,
    all_releases: bool,
    call: CatalogCall,
) -> Result<ArtistSongsPage, String> {
    if browse_id.trim().is_empty() { return Err("Missing artist browse ID".into()); }
    let operation = YtOp::ArtistSongs {
        browse_id,
        params,
        continuation,
        all_releases,
    };
    let reply = rpc(operation, Duration::from_secs(45), &call)?;
    if all_releases {
        let rows = reply.tracks.ok_or("Invalid catalog response: missing artist releases")?;
        Ok(ArtistSongsPage {
            items: rows.into_iter().filter_map(Row::entity_album).map(ArtistSongsItem::Album).collect(),
            continuation: reply.continuation,
        })
    } else {
        reply.into_artist_songs()
    }
}

pub fn search(query: String) -> Result<Vec<Track>, String> {
    search_results(query, CatalogCall::new()).map(SearchResults::tracks)
}

static YOUTUBE_AUTH_CHANGE: Mutex<()> = Mutex::new(());

pub fn load_auth(call: CatalogCall) -> Result<bool, String> {
    load_google_session(call, false)
}

pub fn reconnect_youtube(call: CatalogCall) -> Result<bool, String> {
    load_google_session(call, true)
}

fn load_google_session(call: CatalogCall, reconnect: bool) -> Result<bool, String> {
    let _change = lock(&YOUTUBE_AUTH_CHANGE);
    check_call(&call)?;
    if !youtube_signed_out() { return read_google_session(call); }
    if !reconnect { return Ok(false); }
    let result = read_google_session(call);
    if matches!(result, Ok(true)) {
        lock(&CATALOG).youtube_signed_out = false;
    } else {
        clear_google_session(&CatalogCall::new());
    }
    result
}

fn read_google_session(call: CatalogCall) -> Result<bool, String> {
    let generation = crate::stream_disk::reset_session();
    let current = || {
        check_call(&call)?;
        if crate::stream_disk::session_generation() != generation { return Err(CANCELLED.to_owned()); }
        Ok(())
    };
    let data = resolve_user_data_dir()?;
    if crate::offline_start::can_skip_load_auth(&data) {
        check_call(&call)?;
        crate::stream_disk::bind_guest(generation, &data);
        current()?;
        return Ok(false);
    }
    if let Some(scope) = yt_catalog::browser_scope(&data) {
        check_call(&call)?;
        crate::stream_disk::bind(generation, &data, Some(&scope), true);
        current()?;
        if crate::stream_disk::Account::current().is_some_and(|a| a.profile().is_some()) {
            return Ok(true);
        }
    }
    crate::stream_disk::bind_guest(generation, &data);
    current()?;
    Ok(false)
}

/// Fetches the current account's display name and avatar URL.
pub fn get_user_info(call: CatalogCall) -> Result<UserInfo, String> {
    let reply = rpc(YtOp::GetUserInfo, Duration::from_secs(30), &call)?;
    Ok(UserInfo {
        channel_id: reply.channel_id.filter(|id| youtube_channel_id(id)),
        name: required(reply.name).unwrap_or_else(|| "Account".into()),
        thumb_url: optional_artwork(reply.thumb_url),
    })
}

fn youtube_signed_out() -> bool {
    lock(&CATALOG).youtube_signed_out
}

pub fn logout(call: CatalogCall) -> Result<(), String> {
    let _change = lock(&YOUTUBE_AUTH_CHANGE);
    check_call(&call)?;
    clear_google_session(&call);
    check_call(&call)
}

fn clear_google_session(_call: &CatalogCall) {
    lock(&CATALOG).youtube_signed_out = true;
    let generation = crate::stream_disk::reset_session();
    if let Ok(data) = resolve_user_data_dir() {
        crate::stream_disk::bind_guest(generation, &data);
    }
}

pub(crate) fn bind_guest_after_expiry() {
    clear_google_session(&CatalogCall::new());
}

/// Fetches paginated home feed sections.
pub fn get_home_sections(continuation: Option<String>, call: CatalogCall) -> Result<HomePage, String> {
    let reply = rpc(YtOp::GetHomeSections { continuation }, Duration::from_secs(45), &call)?;
    Ok(reply.into_home_page())
}

pub fn send_home_feedback(token: HomeFeedbackToken, call: CatalogCall) -> bool {
    rpc(YtOp::SendHomeFeedback { token }, Duration::from_secs(20), &call)
        .is_ok_and(Reply::home_feedback_confirmed)
}

pub(crate) use yt_catalog::{LibraryFeed, LibraryList, LibraryBatch};
pub(crate) use yt_catalog::discovery::{Feed as DiscoveryFeed, Batch as DiscoveryBatch};

fn mix_stations(reply: &mut Reply) -> Vec<WaveStation> {
    reply.mixes.take().unwrap_or_default().into_iter().filter_map(|m| {
        Some(WaveStation {
            id: required(m.playlist_id)?,
            title: required(m.title)?,
            thumb_url: optional_artwork(m.thumb_url),
            source: "youtube".into(),
        })
    }).collect()
}

fn release_page(mut reply: Reply) -> HomePage {
    if let Some(sections) = &mut reply.sections {
        for row in sections.iter_mut().flat_map(|section| &mut section.items) {
            match row.item_type.as_deref().map(str::to_ascii_lowercase).as_deref() {
                Some("song" | "video") => {
                    if let Some(video) = required(row.video_id.take()) {
                        row.id = Some(video);
                    } else if let Some(album) = row.browse_id.as_ref().filter(|id| id.starts_with("MPRE")) {
                        row.id = Some(album.clone());
                        row.album_id = Some(album.clone());
                        row.item_type = Some("album".into());
                    }
                }
                Some("album") => {
                    if let Some(browse) = required(row.browse_id.take()) {
                        row.id = Some(browse.clone());
                        row.album_id = Some(browse);
                    }
                }
                Some("playlist") => {
                    if let Some(playlist) = row.playlist_id.clone().and_then(|id| required(Some(id))) {
                        row.id = Some(playlist);
                    }
                }
                _ => {}
            }
        }
    }
    reply.into_home_page()
}

pub fn yandex_enabled(call: CatalogCall) -> Result<bool, String> {
    Ok(yandex_catalog::account(None, &call)?.connected)
}

/// Checks Yandex Music connection status and account login name.
pub fn yandex_auth_status(call: CatalogCall) -> Result<ServiceAuthStatus, String> {
    if no_session(&call)? && crate::offline_start::can_skip_yandex_auth_status(
        &resolve_user_data_dir()?, crate::service_token_path("yandex_token.txt").as_deref(),
    ) {
        return Ok(ServiceAuthStatus::default());
    }
    yandex_catalog::account(None, &call)
}

/// Disconnects Yandex Music in the Rust profile.
pub fn yandex_logout(call: CatalogCall) -> Result<(), String> {
    yandex_catalog::account(Some(""), &call).map(|_| ())
}

pub fn yandex_reload(token: String, call: CatalogCall) -> Result<ServiceAuthStatus, String> {
    yandex_catalog::account(Some(&token), &call)
}

pub(crate) fn yt_profile_valid(bytes: &[u8]) -> bool {
    yt_catalog::parse_profile_bytes(bytes)
}

pub fn yt_browser_login(
    browser_path: Option<PathBuf>,
    window_bounds: Option<[i32; 4]>,
    call: &CatalogCall,
) -> Result<(), String> {
    let data = resolve_user_data_dir()?;
    crate::cdp_login::youtube_login(browser_path, window_bounds, &data, call)?;
    lock(&CATALOG).youtube_signed_out = false;
    Ok(())
}

pub fn sc_browser_login(
    browser_path: Option<PathBuf>,
    window_bounds: Option<[i32; 4]>,
    call: &CatalogCall,
) -> Result<crate::sc_auth::Session, crate::sc_auth::SignInIssue> {
    crate::cdp_login::soundcloud_login(browser_path, window_bounds, call)
}

/// Validates a SoundCloud OAuth token against `/me` and returns account status.
pub fn sc_me(token: String, call: CatalogCall) -> Result<ServiceAuthStatus, String> {
    if token.trim().is_empty() {
        return Ok(ServiceAuthStatus::default());
    }
    let reply = ScQuery::Me(&token).run(&call)?;
    Ok(ServiceAuthStatus {
        account_id: required(reply.id),
        connected: reply.connected.unwrap_or(false),
        username: required(reply.username),
        avatar_url: optional_artwork(reply.avatar_url),
    })
}

#[cfg(test)]
pub(crate) fn sc_stream(token: &str, id: &str, call: &CatalogCall) -> Result<String, String> {
    sc_stream_source(token, id, call).map(|stream| stream.url)
}

fn sc_stream_source(token: &str, id: &str, call: &CatalogCall) -> Result<crate::stream_cache::ResolvedStream, String> {
    let track_id = crate::sc_likes::track_urn(id).or_else(|| crate::sc_likes::url_key(id))
        .ok_or("Invalid SoundCloud track")?;
    let reply = ScQuery::Stream(&track_id, token).run(call).map_err(|error| match error.as_str() {
        "HTTP 403" => "SoundCloud declined access. Check the connected account.".into(),
        "HTTP 429" => "SoundCloud rate limit reached. Try again later.".into(),
        _ => error,
    })?;
    let url = crate::sc_likes::checked_stream_url(reply.url.as_deref().unwrap_or_default())?;
    let mut source = crate::stream_cache::ResolvedStream::new(url, None);
    source.expires = reply.stream_expires;
    Ok(source)
}

pub fn sc_liked_tracks(token: &str, call: CatalogCall, emit: &mut dyn FnMut(serde_json::Value)) -> Result<bool, String> {
    sc_catalog::likes(token, &call, emit).map_err(|error| sc_liked_error(error).into())
}

pub fn sc_liked_meta(token: &str, call: CatalogCall) -> Result<(usize, Vec<String>), String> {
    sc_catalog::head(token, &call).map_err(|error| sc_liked_error(error).into())
}

pub(crate) fn sc_client_id() -> Result<String, String> {
    sc_catalog::client_id(&CatalogCall::new())
}

pub(crate) fn sc_refresh_client_id() -> Result<String, String> {
    sc_catalog::refresh_client_id(&CatalogCall::new())
}

pub(crate) fn sc_resolve_track_v2(token: &str, id: &str) -> Result<(String, u64, serde_json::Value), String> {
    sc_catalog::resolve_track_v2(token, id, &CatalogCall::new())
}

pub(crate) fn sc_recent_like_ids(token: &str, uid: &str) -> Result<Vec<u64>, String> {
    sc_catalog::user_recent_like_ids(token, uid, &CatalogCall::new())
}

fn sc_liked_error(error: String) -> &'static str {
    match error.as_str() {
        crate::sc_auth::UNAUTHORIZED => crate::sc_auth::UNAUTHORIZED,
        "HTTP 403" => crate::sc_likes::LEGACY_ACCESS_DENIED,
        "HTTP 429" => "HTTP 429",
        CANCELLED => CANCELLED,
        CLOSED => CLOSED,
        _ => "Could not load SoundCloud likes with the connected session",
    }
}

pub fn import_electron_data(local_track_ids: Vec<String>, call: CatalogCall) -> Result<ElectronSyncData, String> {
    crate::electron_import::read(&local_track_ids, || check_call(&call))
}

fn parse_yandex_home_items(value: Option<serde_json::Value>, item_type: &str) -> Vec<HomeItem> {
    let Some(serde_json::Value::Array(arr)) = value else { return Vec::new(); };
    arr.into_iter().filter_map(|el| {
        let obj = el.as_object()?;
        let id = obj.get("albumId").or_else(|| obj.get("id")).and_then(|v| v.as_str()).map(str::to_owned)?;
        let title = obj.get("title").and_then(|v| v.as_str()).map(str::to_owned)?;
        if id.trim().is_empty() || title.trim().is_empty() { return None; }
        let artists = obj.get("artists").and_then(|v| v.as_array())
            .map(|a| a.iter().map(|x| x.as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        let artist_ids = obj.get("artistIds").and_then(|v| v.as_array())
            .map(|a| a.iter().map(|x| x.as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        let thumb_url = obj.get("thumbUrl").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(str::to_owned);
        let year = obj.get("year").and_then(|v| value_to_string(Some(v.clone())));
        let owner_id = obj.get("ownerId").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(str::to_owned);
        Some(HomeItem {
            id,
            item_type: item_type.to_owned(),
            display_type: Some(item_type.to_owned()),
            title,
            artists,
            artist_ids,
            thumb_url,
            album_id: None,
            playlist_id: owner_id,
            year,
            description: None,
            is_pinned: false,
            duration: None,
            views: None,
            source: Some("yandex".into()),
        })
    }).collect()
}

#[derive(Debug, PartialEq, Eq)]
enum YandexCollection<'a> {
    Album(&'a str),
    Playlist { kind: &'a str, owner_id: &'a str },
}

fn yandex_collection(item: &HomeItem) -> Result<YandexCollection<'_>, String> {
    if !item.is_yandex() {
        return Err("Not a Yandex Music collection".into());
    }
    let id = yandex_numeric_id(&item.id).ok_or("Invalid Yandex Music collection ID")?;
    match item.item_type.as_str() {
        "album" | "single" | "ep" => Ok(YandexCollection::Album(id)),
        "playlist" => {
            let owner_id = item.playlist_id.as_deref().and_then(yandex_numeric_id)
                .ok_or("Missing or invalid Yandex Music playlist owner")?;
            Ok(YandexCollection::Playlist { kind: id, owner_id })
        }
        _ => Err("Unsupported Yandex Music collection type".into()),
    }
}

pub(crate) fn yandex_numeric_id(id: &str) -> Option<&str> {
    (!id.is_empty() && id.len() <= 20 && id.bytes().all(|byte| byte.is_ascii_digit())).then_some(id)
}

pub(crate) fn yandex_entity_id(id: &str) -> Option<String> {
    yandex_numeric_id(id).map(|id| format!("yandex:{id}"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct YandexCollectionTrack {
    yandex_id: String,
    title: String,
    artist: Option<String>,
    artist_id: Option<String>,
    #[serde(default)]
    artists: Vec<Option<String>>,
    #[serde(default)]
    artist_ids: Vec<Option<String>>,
    #[serde(default, deserialize_with = "reply_duration")]
    duration: Option<String>,
    thumb_url: Option<String>,
    album: Option<String>,
    album_id: Option<String>,
    is_available: Option<bool>,
}

impl YandexCollectionTrack {
    fn into_entity_track(self) -> Option<EntityTrack> {
        let id = yandex_entity_id(&self.yandex_id)?;
        let title = self.title;
        if title.trim().is_empty() { return None; }
        let artist = self.artist.filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| artist_names(self.artists.clone()));
        let artists = if self.artists.is_empty() && !artist.is_empty() {
            vec![Some(artist.clone())]
        } else {
            self.artists
        };
        let mut artist_ids: Vec<_> = self.artist_ids.into_iter()
            .map(|id| id.as_deref().and_then(yandex_entity_id)).collect();
        if artist_ids.is_empty() {
            if let Some(id) = self.artist_id.as_deref().and_then(yandex_entity_id) {
                artist_ids.push(Some(id));
            }
        }
        artist_ids.resize(artists.len(), None);
        let album = self.album.filter(|value| !value.trim().is_empty());
        Some(EntityTrack::new(EntityTrackData {
            track: Track {
                id, title, artist, album: album.clone(),
                artwork: self.thumb_url.filter(|value| !value.trim().is_empty()),
                duration: self.duration.clone(), local: None, direct: None,
            },
            artists, artist_ids, album,
            album_id: self.album_id.as_deref().and_then(yandex_entity_id),
            playlist_id: None, audio_playlist_id: None,
            duration: self.duration, views: None, is_popular: false, like_status: None,
            is_available: self.is_available,
        }))
    }
}

fn yandex_collection_tracks(results: Option<serde_json::Value>) -> Result<Vec<EntityTrack>, String> {
    let Some(serde_json::Value::Array(rows)) = results else {
        return Err("Invalid Yandex Music collection response".into());
    };
    Ok(rows.into_iter().filter_map(yandex_row).collect())
}

fn yandex_row(row: serde_json::Value) -> Option<EntityTrack> {
    serde_json::from_value::<YandexCollectionTrack>(row).ok()?.into_entity_track()
}

pub(crate) use sc_catalog::parse_iso8601_ms;

#[derive(Clone, Debug)]
pub(crate) struct YandexLikes {
    pub account_id: Option<String>,
    pub complete: bool,
    pub tracks: Vec<EntityTrack>,
    pub dates: HashMap<String, u64>,
}

pub(crate) fn yandex_liked_tracks(call: CatalogCall) -> Result<YandexLikes, String> {
    yandex_catalog::liked_tracks(&call)
}

pub(crate) fn yandex_set_liked(yandex_id: String, liked: bool, call: CatalogCall) -> Result<(), String> {
    let reply = yandex_catalog::query(YandexQuery::SetLiked { yandex_id, liked }, Duration::from_secs(15), &call)?;
    if reply.liked == Some(liked) { Ok(()) } else { Err("Invalid Yandex Music rating response".into()) }
}

#[derive(Clone, Debug)]
pub(crate) struct YandexWaveBatch {
    pub tracks: Vec<EntityTrack>,
    pub id: Option<String>,
}

pub(crate) struct YandexFeedback {
    pub event: YandexFeedbackKind,
    pub yandex_id: Option<String>,
    pub batch_id: Option<String>,
    pub played: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum YandexFeedbackKind { RadioStarted, TrackStarted, TrackFinished, Skip }

pub(crate) fn yandex_wave_tracks(station: String, queue: Option<String>, call: CatalogCall) -> Result<YandexWaveBatch, String> {
    let reply = yandex_catalog::query(YandexQuery::WaveTracks { station, batches: 1, queue }, Duration::from_secs(20), &call)?;
    Ok(YandexWaveBatch { tracks: yandex_collection_tracks(reply.results)?, id: required(reply.batch_id) })
}

pub(crate) fn yandex_rotor_feedback(station: String, feedback: YandexFeedback, call: CatalogCall) {
    let _ = yandex_catalog::query(YandexQuery::RotorFeedback { station, feedback }, Duration::from_secs(8), &call);
}

pub(crate) fn queue_yandex_recommendations(id: &str, call: CatalogCall) -> Result<Vec<EntityTrack>, String> {
    let id = yandex_numeric_id(id).ok_or("Invalid Yandex Music track ID")?;
    let reply = yandex_catalog::query(YandexQuery::Recommendations { yandex_id: id }, Duration::from_secs(20), &call)?;
    yandex_collection_tracks(reply.results)
}

pub(crate) fn queue_yandex_search(query: &str, call: CatalogCall) -> Result<Vec<EntityTrack>, String> {
    if !validate_query(query)? { return Ok(Vec::new()); }
    let reply = yandex_catalog::query(YandexQuery::Search { query }, Duration::from_secs(20), &call)?;
    yandex_collection_tracks(reply.results)
}

/// Reads collection metadata using the configured Yandex Music account.
pub fn get_yandex_collection(item: &HomeItem, call: CatalogCall) -> Result<Vec<EntityTrack>, String> {
    Ok(get_yandex_collection_detail(item, call)?.tracks)
}

pub struct YandexCollectionDetail {
    pub title: Option<String>,
    pub album_type: Option<String>,
    pub artists: Vec<Option<String>>,
    pub artist_ids: Vec<Option<String>>,
    pub artwork: Option<String>,
    pub year: Option<String>,
    pub tracks: Vec<EntityTrack>,
}

pub fn get_yandex_collection_detail(item: &HomeItem, call: CatalogCall) -> Result<YandexCollectionDetail, String> {
    let album_id = match yandex_collection(item)? {
        YandexCollection::Playlist { kind, owner_id } => return yandex_catalog::playlist_tracks(kind, owner_id, &call),
        YandexCollection::Album(id) => id,
    };
    let reply = yandex_catalog::query(YandexQuery::AlbumTracks { album_id }, Duration::from_secs(60), &call)?;
    Ok(YandexCollectionDetail {
        title: required(reply.title),
        album_type: required(reply.yandex_album_type),
        artists: reply.artists,
        artist_ids: reply.artist_ids.into_iter().map(|id| id.as_deref().and_then(yandex_entity_id)).collect(),
        artwork: optional_artwork(reply.thumb_url),
        year: required(reply.year),
        tracks: yandex_collection_tracks(reply.results)?,
    })
}

#[test]
fn yandex_collection_dispatch_keeps_kind_and_owner_separate() {
    let rows = serde_json::json!([{"id":"13","ownerId":"42","title":"Playlist"}]);
    let playlist = parse_yandex_home_items(Some(rows), "playlist").pop().unwrap();
    assert!(playlist.is_yandex());
    assert_eq!(yandex_collection(&playlist).unwrap(), YandexCollection::Playlist { kind: "13", owner_id: "42" });
    let mut missing_owner = playlist;
    missing_owner.playlist_id = None;
    assert!(yandex_collection(&missing_owner).is_err());
    let rows = serde_json::json!([{"albumId":"17","title":"Release"}]);
    let single = parse_yandex_home_items(Some(rows), "single").pop().unwrap();
    assert_eq!(yandex_collection(&single).unwrap(), YandexCollection::Album("17"));
}

#[test]
fn yandex_release_reply_keeps_numeric_year_and_release_type() {
    let reply: Reply = serde_json::from_value(serde_json::json!({
        "status": "ok", "albumType": "EP", "year": 2025, "results": []
    })).unwrap();
    assert_eq!(reply.yandex_album_type.as_deref(), Some("EP"));
    assert_eq!(reply.year.as_deref(), Some("2025"));
}

#[test]
fn yandex_collection_rows_preserve_order_and_namespace_entity_ids() {
    let results = serde_json::json!([
        {"yandexId":"84","title":"Song","artist":"A","artists":["A","B"],
         "artistIds":["12","34"],"album":"Release","albumId":"17","duration":65},
        {"yandexId":"invalid","title":"Invalid"},
        {"yandexId":"84","title":"Song","artist":"A","artistId":"12","isAvailable":false},
    ]);
    let tracks = yandex_collection_tracks(Some(results)).unwrap();
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[0].track.id, "yandex:84");
    assert_eq!(tracks[1].track.id, "yandex:84");
    assert_eq!(tracks[0].album_id.as_deref(), Some("yandex:17"));
    assert_eq!(tracks[0].duration.as_deref(), Some("1:05"));
    assert_eq!(tracks[0].track.duration.as_deref(), Some("1:05"));
    assert_eq!(tracks[1].is_available, Some(false));
    assert_eq!(tracks[0].artist_ids[1].as_deref(), Some("yandex:34"));
    assert_eq!(tracks[1].artist_ids[0].as_deref(), Some("yandex:12"));
    assert!(tracks[0].track.direct.is_none());
    assert!(yandex_collection_tracks(None).is_err());
}

/// Fetches a Yandex Music home snapshot (releases, playlists, genres). Returns `Err` if disabled/unauthenticated.
pub fn yandex_get_home(call: CatalogCall) -> Result<HomePage, String> {
    if !yandex_enabled(call.clone())? {
        return Err("Yandex Music is not connected".into());
    }
    let mut sections = Vec::new();
    if let Ok(reply) = yandex_catalog::query(YandexQuery::NewReleases, Duration::from_secs(30), &call) {
        let items = parse_yandex_home_items(reply.results, "album");
        if !items.is_empty() {
            sections.push(HomeSection {
                title: "New releases".into(),
                category: "album".into(),
                home_role: None,
                items,
                feedback: HashMap::new(),
            });
        }
    }
    if let Ok(reply) = yandex_catalog::query(YandexQuery::NewPlaylists, Duration::from_secs(30), &call) {
        let items = parse_yandex_home_items(reply.results, "playlist");
        if !items.is_empty() {
            sections.push(HomeSection {
                title: "New playlists".into(),
                category: "playlist".into(),
                home_role: None,
                items,
                feedback: HashMap::new(),
            });
        }
    }
    if let Ok(reply) = yandex_catalog::query(YandexQuery::HomeGenres, Duration::from_secs(30), &call) {
        let items = parse_yandex_home_items(reply.results, "genre");
        if !items.is_empty() {
            sections.push(HomeSection {
                title: "Genres".into(),
                category: "genre".into(),
                home_role: None,
                items,
                feedback: HashMap::new(),
            });
        }
    }
    Ok(HomePage { sections, continuation: None })
}

/// Fetches radio/wave stations for the given source (`"youtube"`, `"yandex"`, or `"soundcloud"`).
/// Note: backend station endpoints do not accept a server-side mood filter yet; `mood` is accepted for forward compatibility.
pub fn get_my_wave(source: Option<String>, _mood: Option<String>, call: CatalogCall) -> Result<Vec<WaveStation>, String> {
    let src = source.as_deref().unwrap_or("youtube").trim().to_ascii_lowercase();
    match src.as_str() {
        "yandex" => {
            let reply = yandex_catalog::query(YandexQuery::WaveStations, Duration::from_secs(30), &call)?;
            Ok(reply.stations.unwrap_or_default().into_iter().filter_map(yandex_station).collect())
        }
        "soundcloud" | "sc" => soundcloud_wave_stations(None, call),
        _ => {
            let mut reply = rpc(YtOp::GetMixedForYou { page: None }, Duration::from_secs(30), &call)?;
            Ok(mix_stations(&mut reply))
        }
    }
}

fn yandex_station(row: StationRow) -> Option<WaveStation> {
    Some(WaveStation { id: required(row.id)?, title: required(row.title)?,
        thumb_url: optional_artwork(row.thumb_url), source: "yandex".into() })
}

pub(crate) fn yandex_genre_stations(genre: String, call: CatalogCall) -> Result<Vec<WaveStation>, String> {
    let reply = yandex_catalog::query(YandexQuery::GenreStations { genre }, Duration::from_secs(30), &call)?;
    let Some(serde_json::Value::Array(rows)) = reply.results else {
        return Err("Invalid Yandex Music genre stations response".into());
    };
    Ok(rows.into_iter().filter_map(|row| yandex_station(serde_json::from_value(row).ok()?)).collect())
}

/// Fetches the user's library playlists.
pub fn get_playlists(call: CatalogCall) -> Result<Vec<Playlist>, String> {
    let reply = rpc(YtOp::GetPlaylists, Duration::from_secs(45), &call)?;
    Ok(reply.playlists.unwrap_or_default().into_iter().filter_map(PlaylistRow::into_playlist).collect())
}

/// Fetches a playlist page or continuation.
pub fn get_playlist_tracks(
    playlist_id: String,
    limit: Option<usize>,
    continuation: Option<String>,
    call: CatalogCall,
) -> Result<PlaylistPage, String> {
    if playlist_id.trim().is_empty() { return Err("Missing playlist ID".into()); }
    if matches!(playlist_id.as_str(), "LM" | "VLLM") {
        let mut page = get_liked_songs(None, continuation, call)?;
        page.id = playlist_id;
        return Ok(page);
    }
    const NATIVE_PAGE: &str = "gm:playlist:1:";
    let timeout = Duration::from_secs(60);
    let started = std::time::Instant::now();
    let marked = continuation.as_deref().and_then(|token| token.strip_prefix(NATIVE_PAGE));
    let cursor = marked.map(str::to_owned).or(continuation);
    if cursor.as_deref().is_some_and(|value| !yt_catalog::valid_playlist_cursor(value)) {
        return Err("Invalid playlist continuation".into());
    }
    let op = YtOp::GetPlaylistTracks {
        playlist_id: playlist_id.clone(), limit, continuation: cursor,
    };
    let remaining = timeout.checked_sub(started.elapsed()).filter(|t| !t.is_zero()).ok_or("YouTube Music timed out")?;
    let reply = yt_catalog::startup_read(&op, remaining, &call)
        .transpose()?
        .ok_or("YouTube Music playlist unavailable")?;
    let mut page = reply.into_playlist_page(playlist_id, "Playlist")?;
    page.continuation = page.continuation.map(|cursor| format!("{NATIVE_PAGE}{cursor}"));
    Ok(page)
}

/// Fetches Liked Music tracks or continuation page.
pub fn get_liked_songs(
    limit: Option<usize>,
    continuation: Option<String>,
    call: CatalogCall,
) -> Result<PlaylistPage, String> {
    get_liked_songs_counted(limit, continuation, call).map(|response| response.page)
}

#[derive(Clone, Debug)]
pub(crate) struct LikedPageRead {
    pub page: PlaylistPage,
    pub rpc_rows: usize,
    pub reported: Option<usize>,
    pub targets: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct ConfirmedLike {
    pub row: EntityTrack,
    pub target: Option<String>,
}

pub(crate) fn library_confirmed_likes(
    known_ids: Vec<String>, call: &CatalogCall,
) -> Result<Vec<ConfirmedLike>, String> {
    let reply = rpc(YtOp::LibraryConfirmedLikes { known_ids }, Duration::from_secs(90), call)?;
    let rows = reply.tracks.ok_or("Invalid library response")?;
    Ok(rows.into_iter().filter_map(|mut row| {
        if row.like_status.as_deref() != Some("LIKE") || row.is_available == Some(false) { return None; }
        let target = row.like_target_id.take();
        let row = row.entity_track().filter(|t| youtube_video_id(&t.track.id))?;
        let target = target.filter(|id| id != &row.track.id && youtube_video_id(id));
        Some(ConfirmedLike { row, target })
    }).collect())
}

pub(crate) fn get_liked_songs_counted(
    limit: Option<usize>,
    continuation: Option<String>,
    call: CatalogCall,
) -> Result<LikedPageRead, String> {
    let started = std::time::Instant::now();
    if continuation.as_deref().is_some_and(|value| !yt_catalog::valid_playlist_cursor(value)) {
        return Err(INVALID_LIKED_CURSOR.into());
    }
    let reply = yt_catalog::liked_page(limit, continuation.as_deref(), &call, started)?
        .ok_or(YOUTUBE_SESSION_EXPIRED)?;
    let rpc_rows = reply.tracks.as_ref().map_or(0, Vec::len);
    let reported = reply.track_count;
    let targets = reply.tracks.as_deref().into_iter().flatten().filter_map(liked_rating_target)
        .map(str::to_owned).collect();
    let page = reply.into_playlist_page("LM".into(), "Liked Music")?;
    Ok(LikedPageRead { page, rpc_rows, reported, targets })
}

fn liked_rating_target(row: &Row) -> Option<&str> {
    let id = row.id.as_deref().filter(|id| !id.trim().is_empty())?;
    Some(row.like_target_id.as_deref().filter(|target| !target.trim().is_empty()).unwrap_or(id))
}

#[test]
fn liked_wire_target_requires_a_playable_id_and_prefers_an_explicit_alias() {
    for (row, expected) in [
        (serde_json::json!({"id": "playable", "likeTargetId": "rated"}), Some("rated")),
        (serde_json::json!({"id": "playable", "likeTargetId": "   "}), Some("playable")),
        (serde_json::json!({"id": "playable"}), Some("playable")),
        (serde_json::json!({"id": " ", "likeTargetId": "rated"}), None),
        (serde_json::json!({"likeTargetId": "rated"}), None),
    ] {
        assert_eq!(liked_rating_target(&serde_json::from_value(row).unwrap()), expected);
    }
}

fn parse_library_item(r: Row) -> Option<HomeItem> {
    let id = required(r.id)?;
    let title = required(r.title).or_else(|| required(r.name))?;
    let item_type = required(r.item_type)
        .or_else(|| required(r.category))
        .unwrap_or_else(|| "unknown".into());
    let description = format_library_description(r.count, r.description, r.subscribers);
    Some(HomeItem {
        id,
        item_type,
        display_type: None,
        title,
        artists: r.artists,
        artist_ids: r.artist_ids.into_iter().map(required).collect(),
        thumb_url: optional_artwork(r.thumb_url),
        album_id: required(r.album_id),
        playlist_id: required(r.playlist_id),
        year: required(r.year),
        description,
        is_pinned: false,
        duration: value_to_string(r.duration),
        views: value_to_string(r.views),
        source: Some("youtube".into()),
    })
}

pub fn shuffle_library_songs(call: CatalogCall) -> Result<Vec<EntityTrack>, String> {
    let reply = rpc(YtOp::ShuffleLibrarySongs, Duration::from_secs(45), &call)?;
    Ok(shuffled_library_tracks(reply))
}

fn shuffled_library_tracks(reply: Reply) -> Vec<EntityTrack> {
    reply.tracks.unwrap_or_default().into_iter().filter_map(Row::entity_track).collect()
}

#[derive(Clone, Debug)]
pub struct CreatedPlaylist {
    pub id: String,
    pub add_to_top: bool,
}

pub fn create_playlist(title: String, call: CatalogCall) -> Result<CreatedPlaylist, String> {
    if title.trim().is_empty() { return Err("Playlist title is empty".into()); }
    let reply = rpc(YtOp::CreatePlaylist { title }, Duration::from_secs(30), &call)?;
    let id = required(reply.playlist_id).ok_or("Invalid catalog response: missing playlist ID")?;
    Ok(CreatedPlaylist { id, add_to_top: reply.success.unwrap_or(true) })
}

pub fn renamable_playlist_id(id: &str) -> bool {
    !id.is_empty() && !matches!(id, "LM" | "VLLM")
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub fn rename_playlist(playlist_id: String, title: String, call: CatalogCall) -> Result<(), String> {
    if !renamable_playlist_id(&playlist_id) {
        return Err("YouTube Music playlist ID required".into());
    }
    let title = title.trim().to_owned();
    if title.is_empty() {
        return Err("Playlist title is empty".into());
    }
    rpc(YtOp::EditPlaylist { playlist_id, title }, Duration::from_secs(30), &call)?;
    Ok(())
}

/// Deletes a user-owned playlist.
pub fn delete_playlist(playlist_id: String, call: CatalogCall) -> Result<(), String> {
    if playlist_id.trim().is_empty() { return Err("Missing playlist ID".into()); }
    let _ = rpc(YtOp::DeletePlaylist { playlist_id }, Duration::from_secs(30), &call)?;
    Ok(())
}

/// Adds a track video ID to a user-owned playlist.
pub fn add_playlist_items(playlist_id: String, video_id: String, call: CatalogCall) -> Result<(), String> {
    if crate::sc_likes::is_track_id(&video_id) || is_soundcloud_url(&video_id) || is_soundcloud_url(&playlist_id) {
        return Err("YouTube Music playlists require YouTube Music tracks".into());
    }
    if playlist_id.trim().is_empty() { return Err("Missing playlist ID".into()); }
    if video_id.trim().is_empty() { return Err("Missing video ID".into()); }
    let _ = rpc(
        YtOp::AddPlaylistItems {
            playlist_id,
            video_ids: vec![video_id],
            duplicates: false,
        },
        Duration::from_secs(30),
        &call,
    )?;
    Ok(())
}

/// Rates a track (`LIKE`, `DISLIKE`, or `INDIFFERENT`).
pub fn rate_song(video_id: String, status: LikeStatus, call: CatalogCall) -> Result<(), String> {
    if video_id.trim().is_empty() { return Err("Missing video ID".into()); }
    let _ = rpc(YtOp::RateSong { video_id, status }, Duration::from_secs(30), &call)?;
    Ok(())
}

/// Rates an album or playlist (`LIKE` or `INDIFFERENT`).
pub fn rate_playlist(playlist_id: String, status: LikeStatus, call: CatalogCall) -> Result<(), String> {
    if playlist_id.trim().is_empty() { return Err("Missing playlist ID".into()); }
    let _ = rpc(YtOp::RatePlaylist { playlist_id, status }, Duration::from_secs(30), &call)?;
    Ok(())
}

/// Returns local listening history.
/// The Python backend has no `get_history` RPC command (Electron keeps history in IndexedDB),
/// so this returns an empty list without issuing a failing backend call.
pub fn get_history(_call: CatalogCall) -> Result<Vec<EntityTrack>, String> {
    Ok(Vec::new())
}

/// Records a track play in YouTube Music history.
pub fn add_history_item(video_id: String, call: CatalogCall) -> Result<(), String> {
    if crate::sc_likes::is_track_id(&video_id) || is_soundcloud_url(&video_id) {
        return Ok(());
    }
    if !youtube_video_id(&video_id) { return Err("Invalid YouTube video ID".into()); }
    if youtube_signed_out() { return Err(YOUTUBE_SESSION_EXPIRED.into()); }
    let _ = rpc(YtOp::AddHistoryItem { video_id }, Duration::from_secs(30), &call)?;
    Ok(())
}

/// Подбирает рекомендации YouTube Music для текущего трека или подборки.
pub fn get_queue_recommendations(
    video_id: Option<String>,
    playlist_id: Option<String>,
    _sources: Option<Vec<String>>,
    call: CatalogCall,
) -> Result<Vec<EntityTrack>, String> {
    let video = video_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let context = playlist_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if video.is_none() && context.is_none() {
        return Ok(Vec::new());
    }
    let generation = crate::stream_disk::session_generation();
    let current = || {
        check_call(&call)?;
        if crate::stream_disk::session_generation() != generation {
            return Err(CANCELLED.to_owned());
        }
        Ok(())
    };
    current()?;
    let result = yt_catalog::recommendations(video, context, generation, &call);
    current()?;
    result?.ok_or_else(|| "YouTube Music recommendations unavailable".to_owned())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RadioSoundCloudRow {
    url: Option<String>,
    title: Option<String>,
    artist: Option<String>,
    uploader_url: Option<String>,
    plays: Option<serde_json::Value>,
    duration: Option<serde_json::Value>,
    thumb_url: Option<String>,
}

impl RadioSoundCloudRow {
    fn into_entity_track(self) -> Option<EntityTrack> {
        self.into_entity_track_with_fallback(None)
    }

    fn into_entity_track_with_fallback(self, fallback_id: Option<String>) -> Option<EntityTrack> {
        let id = self.url.as_deref().and_then(soundcloud_track_url).or(fallback_id)?;
        let title = required(self.title)?;
        let artist = self.artist.unwrap_or_default();
        let uploader = self.uploader_url.as_deref()
            .and_then(|url| soundcloud_entity_url(url, SoundCloudEntityKind::Artist));
        let duration = self.duration.and_then(|value| {
            if let Some(seconds) = value.as_f64() {
                format_sc_duration(seconds)
            } else {
                value_to_string(Some(value))
            }
        });
        Some(EntityTrack::new(EntityTrackData {
            track: Track {
                id, title, artist: artist.clone(), album: None,
                artwork: self.thumb_url.and_then(soundcloud_search_artwork),
                duration: duration.clone(), local: None, direct: None,
            },
            artists: vec![required(Some(artist))],
            artist_ids: vec![uploader], album: None, album_id: None, playlist_id: None,
            audio_playlist_id: None, duration, views: value_to_string(self.plays), is_popular: false,
            like_status: None, is_available: None,
        }))
    }
}

fn soundcloud_result_tracks(results: Option<serde_json::Value>) -> Result<Vec<EntityTrack>, String> {
    let rows = match results {
        Some(serde_json::Value::Array(rows)) => rows,
        _ => return Err("Invalid SoundCloud track results".into()),
    };
    Ok(rows.into_iter().filter_map(|row| {
        serde_json::from_value::<RadioSoundCloudRow>(row).ok()?.into_entity_track()
    }).collect())
}

fn radio_soundcloud_rows(reply: Reply) -> Result<Vec<EntityTrack>, String> {
    soundcloud_result_tracks(reply.results)
}

fn soundcloud_artist_reply(url: String, reply: Reply) -> Result<ArtistProfile, String> {
    let name = required(reply.name).ok_or("SoundCloud profile not found")?;
    let tracks = soundcloud_result_tracks(reply.results)?;
    let albums = reply.albums.unwrap_or_default().into_iter().filter_map(|row| {
        Some(Album {
            id: soundcloud_entity_url(row.url.as_deref()?, SoundCloudEntityKind::Album)?,
            title: required(row.title)?,
            artist: row.artist.unwrap_or_else(|| name.clone()),
            year: row.year,
            artwork: row.thumb_url.and_then(soundcloud_search_artwork),
            album_type: Some("Album".into()),
        })
    }).collect();
    let playlists = reply.playlists.unwrap_or_default().into_iter().filter_map(|row| {
        let artwork = row.thumb_url.and_then(soundcloud_search_artwork);
        Some(Playlist {
            id: soundcloud_entity_url(row.url.as_deref()?, SoundCloudEntityKind::Playlist)?,
            title: required(row.title)?,
            author: required(row.artist).or_else(|| Some(name.clone())),
            artwork: artwork.clone(), thumb_url: artwork,
            count: row.track_count.map(|count| count.to_string()),
            owned: false, can_add: false,
        })
    }).collect();
    let related = reply.related.unwrap_or_default().into_iter().filter_map(|row| {
        Some(Artist {
            id: soundcloud_entity_url(row.id.as_deref()?, SoundCloudEntityKind::Artist)?,
            name: required(row.name)?,
            artwork: row.thumb_url.and_then(soundcloud_search_artwork),
        })
    }).collect();
    Ok(ArtistProfile::Artist(ArtistDetail {
        name, description: reply.description.unwrap_or_default(),
        artwork: reply.thumb_url.and_then(soundcloud_search_artwork), channel_id: Some(url),
        subscribed: false, subscribers: reply.followers_count.map(|value| value.to_string()),
        monthly_listeners: None, views: None, artist_pro: reply.artist_pro.unwrap_or(false),
        verified: reply.verified.unwrap_or(false), top_songs: tracks,
        albums_preview: albums, albums_id: None, albums_params: None, singles_preview: Vec::new(),
        singles_id: None, singles_params: None, videos_preview: Vec::new(), videos_id: None,
        playlists_preview: playlists, playlists_id: None, related,
        see_all_songs_id: None, see_all_songs_params: None,
    }))
}

pub fn get_soundcloud_artist(id: String, call: CatalogCall) -> Result<ArtistProfile, String> {
    let url = soundcloud_entity_url(&id, SoundCloudEntityKind::Artist).ok_or("Invalid SoundCloud profile URL")?;
    let reply = ScQuery::Artist(&url).run(&call)?;
    soundcloud_artist_reply(url, reply)
}

fn soundcloud_album_reply(url: String, reply: Reply) -> Result<AlbumDetail, String> {
    let title = required(reply.title).ok_or("SoundCloud album not found")?;
    let Some(serde_json::Value::Array(results)) = reply.results else {
        return Err("Invalid SoundCloud track results".into());
    };
    let rows = results.into_iter().filter_map(|row| serde_json::from_value(row).ok()).collect();
    let mut tracks = soundcloud_collection_tracks(rows, None);
    for item in &mut tracks {
        item.album = Some(title.clone());
        item.track.album = Some(title.clone());
        item.album_id = Some(url.clone());
    }
    let track_count = tracks.len();
    Ok(AlbumDetail {
        id: url, title, album_type: Some("Album".into()), artists: vec![required(reply.artist)],
        artist_ids: vec![reply.uploader_url.as_deref().and_then(|id| soundcloud_entity_url(id, SoundCloudEntityKind::Artist))],
        year: reply.year, artwork: reply.thumb_url.and_then(soundcloud_search_artwork),
        audio_playlist_id: None, like_status: None, is_pinned: None, feedback: HomeFeedback::default(), owned: Some(false),
        tracks, continuation: None, track_count: Some(track_count), duration: None,
    })
}

pub fn get_soundcloud_album(id: String, call: CatalogCall) -> Result<AlbumDetail, String> {
    let url = soundcloud_entity_url(&id, SoundCloudEntityKind::Album).ok_or("Invalid SoundCloud album URL")?;
    let reply = ScQuery::Album(&url).run(&call)?;
    soundcloud_album_reply(url, reply)
}

fn soundcloud_collection_tracks(rows: Vec<Row>, playlist_id: Option<&str>) -> Vec<EntityTrack> {
    let row_count = rows.len();
    let mut tracks = Vec::with_capacity(row_count);
    for row in rows {
        let available = row.is_available != Some(false);
        let fallback_id = row.sc_id.as_deref().filter(|id| {
            !id.is_empty() && id.bytes().all(|ch| ch.is_ascii_digit())
        }).map(|id| format!("soundcloud:tracks:{id}"));
        let entry = RadioSoundCloudRow {
            url: row.url, title: row.title, artist: row.artist, duration: row.duration,
            thumb_url: row.thumb_url, uploader_url: row.uploader_url, plays: row.plays,
        };
        let fallback_title = if !available {
            required(entry.title.clone())
        } else {
            None
        };
        let track = entry.into_entity_track_with_fallback(fallback_id.clone()).or_else(|| {
            if available {
                return None;
            }
            Some(EntityTrack::new(EntityTrackData {
                track: Track::from_saved_catalog(fallback_id?, fallback_title.unwrap_or_default(), String::new()),
                artists: Vec::new(), artist_ids: Vec::new(), album: None, album_id: None,
                playlist_id: None, audio_playlist_id: None, duration: None, views: None,
                is_popular: false, like_status: None, is_available: Some(false),
            }))
        });
        if let Some(mut item) = track {
            item.playlist_id = playlist_id.map(str::to_owned);
            item.is_available = Some(available);
            tracks.push(item);
        }
    }
    tracks
}

fn soundcloud_playlist_reply(url: String, reply: Reply) -> Result<PlaylistPage, String> {
    let title = required(reply.title).ok_or("SoundCloud playlist not found")?;
    let rows = reply.tracks.unwrap_or_default();
    let row_count = rows.len();
    let tracks = soundcloud_collection_tracks(rows, Some(&url));
    let available = tracks.iter().filter(|row| row.is_available != Some(false)).count();
    let track_count = reply.track_count.unwrap_or_default().max(row_count)
        .max(available.saturating_add(reply.unavailable_count.unwrap_or_default()));
    let unavailable_count = track_count - available;
    Ok(PlaylistPage {
        id: url, title, description: required(reply.description), author: required(reply.artist),
        thumb_url: reply.thumb_url.and_then(soundcloud_search_artwork), owned: false,
        is_pinned: None, feedback: HomeFeedback::default(),
        track_count: Some(track_count), unavailable_count,
        year: None, duration: None, privacy: None, tracks, continuation: None,
    })
}

pub fn get_soundcloud_playlist(id: String, call: CatalogCall) -> Result<PlaylistPage, String> {
    let url = soundcloud_entity_url(&id, SoundCloudEntityKind::Playlist).ok_or("Invalid SoundCloud playlist URL")?;
    let reply = ScQuery::Playlist(&url).run(&call)?;
    soundcloud_playlist_reply(url, reply)
}

pub fn radio_soundcloud_search(query: String, limit: u8, call: CatalogCall) -> Result<Vec<EntityTrack>, String> {
    if !validate_query(&query)? { return Ok(Vec::new()); }
    let reply = ScQuery::Search(&query, limit).run(&call)?;
    radio_soundcloud_rows(reply)
}

fn sc_optional_request<T>(
    token: Option<String>,
    request: impl Fn(Option<&str>) -> Result<T, String>,
) -> Result<T, String> {
    let Some(token) = token else { return request(None); };
    match crate::sc_auth::with_session(&token, |token| request(Some(token))) {
        Err(error) if error == CANCELLED => Err(error),
        Err(_) => request(None),
        result => result,
    }
}

pub fn soundcloud_wave_stations(token: Option<String>, call: CatalogCall) -> Result<Vec<WaveStation>, String> {
    let reply = sc_optional_request(token, |access| ScQuery::Stations(access).run(&call))?;
    Ok(reply.stations.unwrap_or_default().into_iter().filter_map(|row| {
        Some(WaveStation {
            id: required(row.id)?,
            title: required(row.title)?,
            thumb_url: optional_artwork(row.thumb_url),
            source: "soundcloud".into(),
        })
    }).collect())
}

fn valid_soundcloud_station_id(id: &str) -> bool {
    id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric) && id.len() <= 256
        && id.bytes().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b':' | b'-' | b'_' | b'.'))
}

pub fn soundcloud_station_tracks(
    id: String,
    token: Option<String>,
    call: CatalogCall,
) -> Result<Vec<EntityTrack>, String> {
    if !valid_soundcloud_station_id(&id) { return Err("Invalid SoundCloud station ID".into()); }
    let reply = sc_optional_request(token, |access| ScQuery::Station(&id, access).run(&call))?;
    radio_soundcloud_rows(reply)
}

pub fn radio_soundcloud_related(
    url: String,
    token: Option<String>,
    call: CatalogCall,
) -> Result<Vec<EntityTrack>, String> {
    let url = soundcloud_track_url(&url)
        .or_else(|| crate::sc_likes::track_urn(&url))
        .ok_or("Invalid SoundCloud track URL")?;
    let reply = sc_optional_request(token, |access| ScQuery::Related(&url, access).run(&call))?;
    radio_soundcloud_rows(reply)
}

pub fn get_lyrics(
    track_id: Option<String>,
    title: String,
    artist: String,
    duration: Option<u32>,
    call: CatalogCall,
) -> Result<LyricsData, String> {
    lyrics_search::lookup(track_id, title, artist, duration, &call)
}

/// Subscribes or unsubscribes an artist channel by `channelId`.
pub fn subscribe_artist(
    channel_id: String,
    subscribe: bool,
    call: CatalogCall,
) -> Result<(), String> {
    if channel_id.trim().is_empty() { return Err("Missing channel ID".into()); }
    let op = if subscribe {
        YtOp::SubscribeArtist { channel_id }
    } else {
        YtOp::UnsubscribeArtist { channel_id }
    };
    let _ = rpc(op, Duration::from_secs(30), &call)?;
    Ok(())
}

pub fn get_comments(
    track_id: String,
    continuation: Option<String>,
    call: CatalogCall,
) -> Result<CommentsPage, String> {
    check_call(&call)?;
    let reply = if youtube_video_id(&track_id) {
        yt_catalog::comments(&track_id, continuation.as_deref(), Duration::from_secs(30), &call)?
    } else if let Some(url) = soundcloud_track_url(&track_id) {
        ScQuery::Comments(&url, continuation.as_deref()).run(&call)?
    } else if let Some(urn) = crate::sc_likes::track_urn(&track_id) {
        ScQuery::Comments(&urn, continuation.as_deref()).run(&call)?
    } else {
        return Ok(CommentsPage::default());
    };
    check_call(&call)?;
    Ok(reply.into_comments_page())
}

fn validate_stream_url(url: &str) -> Result<(), String> {
    let uri: ureq::http::Uri = url.parse().map_err(|_| "Invalid stream URL")?;
    if !matches!(uri.scheme_str(), Some("http" | "https")) || uri.host().is_none() {
        return Err("Invalid stream URL".into());
    }
    Ok(())
}

fn resolved_catalog_stream(reply: Reply) -> Result<crate::stream_cache::ResolvedStream, String> {
    let url = reply.url.ok_or_else(|| "Invalid catalog response: missing stream URL".to_string())?;
    validate_stream_url(&url)?;
    let mut source = crate::stream_cache::ResolvedStream::new(url, reply.loudness);
    source.expires = reply.stream_expires;
    Ok(source)
}

fn resolved_youtube_stream(mut reply: Reply) -> Result<crate::stream_cache::ResolvedStream, String> {
    let origin = reply.native_media.take();
    let mut source = resolved_catalog_stream(reply)?;
    if let Some(url) = origin.and_then(|url| crate::progressive::register(url, &source.url)) {
        source.url = url;
    }
    Ok(source)
}

pub fn clear_native_streams() -> Result<(), String> {
    crate::stream_disk::clear(&resolve_user_data_dir()?)
}

enum YoutubeRequest<'a> {
    Play { skip_fast: bool, failed: Option<&'a crate::stream_disk::Origin> },
    Prefetch { guest: bool },
}

fn youtube_stream(id: String, request: YoutubeRequest<'_>, call: &CatalogCall)
    -> Result<crate::stream_cache::ResolvedStream, String>
{
    check_call(call)?;
    let prefetch = matches!(request, YoutubeRequest::Prefetch { .. });
    let (skip_fast, failed) = match request {
        YoutubeRequest::Play { skip_fast, failed } => (skip_fast, failed),
        YoutubeRequest::Prefetch { .. } => (false, None),
    };
    let guest = matches!(request, YoutubeRequest::Prefetch { guest: true });
    let guest_generation = guest.then(crate::stream_disk::session_generation);
    let ticket = crate::stream_disk::begin(&id, skip_fast, failed);
    if let Some(generation) = guest_generation {
        let Some(ticket) = ticket.as_ref() else { return Err(CANCELLED.into()); };
        if !ticket.current() || !yt_catalog::guest_allowed(call, generation, &resolve_user_data_dir()?)? {
            return Err(CANCELLED.into());
        }
    }
    let check_disk = !skip_fast || failed.is_some();
    if let Some(stream) = ticket.as_ref().filter(|_| check_disk).and_then(|entry| entry.load(prefetch)) {
        check_call(call)?;
        return Ok(stream);
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(if prefetch { 12 } else { 30 });
    let source = yt_catalog::playback::resolve(ticket.as_ref(), &id, skip_fast, call, deadline)?
        .ok_or_else(|| "Audio stream unavailable".to_owned())?;
    check_call(call)?;
    Ok(source)
}

pub fn prefetch_youtube(id: String, guest: bool, call: &CatalogCall) -> Result<crate::stream_cache::ResolvedStream, String> {
    youtube_stream(id, YoutubeRequest::Prefetch { guest }, call)
}

fn yandex_stream_id(id: &str) -> Result<&str, String> {
    crate::yandex_collection::track_id(id).ok_or_else(|| "Invalid Yandex Music track ID".into())
}

fn resolved_yandex_stream(reply: Reply) -> Result<crate::stream_cache::ResolvedStream, String> {
    let source = resolved_catalog_stream(reply)?;
    if crate::audio::is_loopback_proxy_url(&source.url) {
        return Ok(source);
    }
    let uri: ureq::http::Uri = source.url.parse().map_err(|_| "Invalid Yandex Music stream URL")?;
    let authority = uri.authority().ok_or("Invalid Yandex Music stream URL")?;
    let host = authority.host().to_ascii_lowercase();
    let plain_host = authority.as_str().eq_ignore_ascii_case(&host);
    let https_port = !authority.as_str().contains('@') && authority.port_u16() == Some(443);
    if uri.scheme_str() != Some("https") || !(plain_host || https_port)
        || !(host == "yandex.net" || host.ends_with(".yandex.net"))
    {
        return Err("Invalid Yandex Music stream URL".into());
    }
    Ok(source)
}

#[test]
fn yandex_stream_request_uses_only_numeric_track_ids() {
    for id in ["yandex:123", "ya:123", " YA:123 "] {
        assert_eq!(yandex_stream_id(id).unwrap(), "123");
    }
    for id in ["123", "yandex:", "yandex:album:123", "yandex:123?extra", "youtube:123"] {
        assert!(yandex_stream_id(id).is_err());
    }
}

#[test]
fn yandex_stream_accepts_cdn_and_proxy_but_rejects_unrelated_hosts() {
    for (url, allowed) in [
        ("https://mds.storage.yandex.net/get-mp3/fixture", true),
        ("http://127.0.0.1:41234/s/fixture/id", true),
        ("https://yandex.net.example.test/get-mp3/fixture", false),
        ("https://user@yandex.net/get-mp3/fixture", false),
        ("http://yandex.net/get-mp3/fixture", false),
        ("https://yandex.net:8000/get-mp3/fixture", false),
        ("https://yandex.net:wrong/get-mp3/fixture", false),
        ("file:///tmp/fixture.mp3", false),
    ] {
        let reply = serde_json::from_value(serde_json::json!({"status": "ok", "url": url})).unwrap();
        assert_eq!(resolved_yandex_stream(reply).is_ok(), allowed, "{url}");
    }
}

pub fn resolve_with_options(track: Track, skip_fast: bool, failed: Option<&crate::stream_disk::Origin>, call: &CatalogCall) -> Result<crate::stream_cache::ResolvedStream, String> {
    use crate::stream_cache::ResolvedStream;

    if let Some(path) = track.local {
        let meta = path.metadata().map_err(|e| format!("Cannot open local track: {e}"))?;
        if !meta.is_file() { return Err("Local track is not a file".into()); }
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        let source = path.into_os_string().into_string().map_err(|_| "Unsupported local filename")?;
        return Ok(ResolvedStream::new(source, None));
    }
    if let Some(DirectAudio(url)) = track.direct { return Ok(ResolvedStream::new(url, None)); }
    if track.id.trim().is_empty() { return Err("Missing track ID".into()); }
    if crate::yandex_collection::is_yandex_id(&track.id) {
        return resolved_yandex_stream(yandex_catalog::stream(yandex_stream_id(&track.id)?, call)?);
    }
    if crate::sc_likes::is_track_id(&track.id) {
        let token = crate::load_service_token("sc_token.txt").ok_or("Connect a SoundCloud account")?;
        return crate::sc_auth::with_session(&token, |access| sc_stream_source(access, &track.id, call));
    }
    youtube_stream(track.id, YoutubeRequest::Play { skip_fast, failed }, call)
}

#[cfg(test)]
fn resolve(track: Track) -> Result<String, String> {
    resolve_with_options(track, false, None, &CatalogCall::new()).map(|source| source.url)
}

struct Catalog {
    closed: bool,
    youtube_signed_out: bool,
    http: Option<ureq::Agent>,
}

static CATALOG: Mutex<Catalog> = Mutex::new(Catalog {
    closed: false,
    youtube_signed_out: false,
    http: None,
});

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn artwork(url: String) -> Result<Vec<u8>, String> {
    let http = {
        let mut state = lock(&CATALOG);
        if state.closed { return Err(CLOSED.into()); }
        state.http.get_or_insert_with(|| crate::direct_network::agent(ureq::Agent::config_builder()
            .https_only(true).max_redirects(3)
            .timeout_global(Some(Duration::from_secs(12)))
            .timeout_resolve(Some(Duration::from_secs(4)))
            .timeout_connect(Some(Duration::from_secs(4))))).clone()
    };
    let response = http.get(url.as_str()).header("Accept", "image/*").call()
        .map_err(|e| format!("Artwork request failed: {e}"))?;
    read_artwork(response)
}

fn read_artwork(mut response: ureq::http::Response<ureq::Body>) -> Result<Vec<u8>, String> {
    if !response.status().is_success() { return Err(format!("Artwork HTTP {}", response.status())); }
    let bytes = response.body_mut().with_config().limit(MAX_ART).read_to_vec()
        .map_err(|e| format!("Cannot read artwork: {e}"))?;
    if bytes.is_empty() { return Err("Artwork is empty".into()); }
    Ok(bytes)
}

type RpcResult = Result<Reply, String>;

const CATALOG_EXITED: &str = "Catalog disconnected unexpectedly";

pub(crate) fn resolve_user_data_dir() -> Result<PathBuf, String> {
    let base = env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .or_else(|| env::var_os("APPDATA").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let dir = env::var_os("GOYMUSIC_USER_DATA").filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| base.join("GoyMusic-Native"));
    std::fs::create_dir_all(&dir).map_err(|e| format!("Cannot create user data dir: {e}"))?;
    Ok(dir)
}

fn retryable_read(reason: &str) -> bool {
    matches!(reason, CATALOG_EXITED | "Catalog disconnected" | "Catalog session timed out"
        | "Catalog input closed" | CATALOG_BUSY | "Incomplete catalog response")
        || reason.starts_with("Cannot read catalog output: ")
        || reason.starts_with("Cannot write catalog request: ")
}

pub(crate) async fn home_read<T, F, Fut>(
    call: CatalogCall, current: impl Fn() -> bool, mut read: F,
) -> Result<T, String>
where
    F: FnMut(CatalogCall) -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    let mut delays = [300, 750, 1500].into_iter();
    loop {
        if !current() || lock(&call.state).cancelled { return Err(CANCELLED.into()); }
        let result = read(call.clone()).await;
        if !result.as_ref().is_err_and(|reason| retryable_read(reason)) {
            return result;
        }
        let Some(delay) = delays.next() else { return result; };
        tokio::time::sleep(Duration::from_millis(delay)).await;
    }
}

pub(crate) fn retry_startup_read<T>(
    current: impl Fn() -> bool,
    mut read: impl FnMut(CatalogCall) -> Result<T, String>,
) -> Result<T, String> {
    retry_startup_read_with(current, || std::thread::sleep(Duration::from_millis(300)), &mut read)
}

fn retry_startup_read_with<T>(
    current: impl Fn() -> bool,
    pause: impl FnOnce(),
    read: &mut impl FnMut(CatalogCall) -> Result<T, String>,
) -> Result<T, String> {
    if !current() { return Err(CANCELLED.into()); }
    let result = read(CatalogCall::new());
    let should_retry = result.as_ref().is_err_and(|reason| retryable_read(reason));
    if !should_retry || !current() { return result; }
    pause();
    if !current() { return Err(CANCELLED.into()); }
    read(CatalogCall::new())
}

fn read_catalog_body(
    body: &mut ureq::Body,
    limit: u64,
    check: impl Fn() -> Result<(), String>,
    incomplete: &str,
) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let mut reader = body.with_config().limit(limit).reader();
    let mut bytes = Vec::new();
    let mut buffer = [0; 16 * 1024];
    loop {
        check()?;
        let n = reader.read(&mut buffer).map_err(|_| incomplete)?;
        if n == 0 { break; }
        bytes.extend_from_slice(&buffer[..n]);
    }
    check()?;
    Ok(bytes)
}

fn check_call(call: &CatalogCall) -> Result<(), String> {
    if lock(&call.state).cancelled { return Err(CANCELLED.into()); }
    if lock(&CATALOG).closed { return Err(CLOSED.into()); }
    Ok(())
}

fn no_session(call: &CatalogCall) -> Result<bool, String> {
    check_call(call)?;
    Ok(true)
}

fn rpc(operation: YtOp, timeout: Duration, call: &CatalogCall) -> RpcResult {
    check_call(call)?;
    if let Some(result) = yt_catalog::write(&operation, timeout, call) {
        return result;
    }
    if let Some(result) = yt_catalog::startup_read(&operation, timeout, call) {
        return result;
    }
    Err("Catalog request unavailable".into())
}

pub fn shutdown() {
    let mut state = lock(&CATALOG);
    state.closed = true;
    let http = state.http.take();
    drop(state);
    if let Some(agent) = http { agent.shutdown(); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_page_tokens_are_rejected_before_selecting_a_worker() {
        for token in ["gm:playlist:1:", "gm:playlist:1:a\nb", "\t"] {
            let result = get_playlist_tracks("PLfixture".into(), None, Some(token.into()), CatalogCall::new());
            assert!(matches!(result, Err(message) if message == "Invalid playlist continuation"));
        }
        let liked = get_liked_songs_counted(None, Some("bad\ncursor".into()), CatalogCall::new());
        assert!(matches!(liked, Err(message) if message == INVALID_LIKED_CURSOR));
    }

    #[test]
    fn home_feedback_tracks_the_exact_card_and_redacts_values() {
        let reply: Reply = serde_json::from_value(serde_json::json!({
            "status": "ok",
            "sections": [{"title": "Fixture", "contents": [
                {"id": "missing-title", "type": "song", "menu_tokens": {"pin": "discarded"}},
                {"id": "duplicate", "type": "song", "title": "Pinned copy", "isPinned": true,
                    "menu_tokens": {"pin": "fixture-pin", "unpin": "fixture-unpin", "notInterested": 19}},
                {"id": "duplicate", "type": "song", "title": "Other copy",
                    "menu_tokens": {"pin": "not a token", "unpin": null, "notInterested": "fixture-remove"}},
                {"id": "no-actions", "type": "song", "title": "Invalid container", "menu_tokens": ["garbage"]}
            ]}]
        })).unwrap();
        let page = reply.into_home_page();
        let section = &page.sections[0];
        assert_eq!(section.items.len(), 3);
        assert!(section.feedback[&0].token(HomeFeedbackAction::Pin, true).is_none());
        let unpin = section.feedback[&0].token(HomeFeedbackAction::Unpin, true).unwrap();
        assert_eq!(
            serde_json::json!({"command": "send_feedback", "token": unpin.0.as_str()}),
            serde_json::json!({"command": "send_feedback", "token": "fixture-unpin"})
        );
        assert!(section.feedback[&0].token(HomeFeedbackAction::NotInterested, true).is_none());
        assert!(section.feedback[&1].token(HomeFeedbackAction::Pin, false).is_none());
        assert!(section.feedback[&1].token(HomeFeedbackAction::NotInterested, false).is_some());
        assert!(!section.feedback.contains_key(&2));
        let diagnostic = format!("{page:?}");
        assert!(!diagnostic.contains("fixture-unpin") && !diagnostic.contains("fixture-remove"));

        let mut home = crate::home_view::HomeState { page, data_generation: 42, ..Default::default() };
        let slot = crate::home_view::HomeSlot { generation: 42, section: 0, item: 1 };
        assert_eq!(home.menu_card(slot).unwrap().0.title, "Other copy");
        home.data_generation += 1;
        assert!(home.menu_card(slot).is_none());
    }

    #[test]
    fn collection_rpc_formats_retain_pin_flags_and_redacted_tokens() {
        let reply = || serde_json::from_value::<Reply>(serde_json::json!({
            "id": "fixture", "title": "Collection", "tracks": [], "isPinned": true,
            "menu_tokens": {"unpin": "fixture-unpin-token", "pin": "cannot contain spaces"}
        })).unwrap();
        let album = reply().into_album().unwrap();
        let playlist = reply().into_playlist_page("alternate".into(), "Fallback").unwrap();
        for (pinned, mut feedback) in [(album.is_pinned, album.feedback), (playlist.is_pinned, playlist.feedback)] {
            assert_eq!(pinned, Some(true));
            assert!(feedback.token(HomeFeedbackAction::Unpin, true).is_some());
            assert!(feedback.token(HomeFeedbackAction::Pin, false).is_none());
            assert!(!format!("{feedback:?}").contains("fixture-unpin-token"));
            feedback.remove_action(HomeFeedbackAction::Unpin);
            assert!(feedback.token(HomeFeedbackAction::Unpin, true).is_none());
        }
        let row: HomeItemRow = serde_json::from_value(serde_json::json!({
            "id": "MPREdetail", "type": "album", "title": "Collection", "audioPlaylistId": "OLAKaudio"
        })).unwrap();
        assert_eq!(row.into_home_item().unwrap().playlist_id.as_deref(), Some("OLAKaudio"));
    }

    #[test]
    fn home_feedback_requires_explicit_confirmation() {
        for (status, success, confirmed) in [
            ("ok", Some(true), true), ("ok", Some(false), false),
            ("ok", None, false), ("error", Some(true), false),
        ] {
            let reply: Reply = serde_json::from_value(serde_json::json!({"status": status, "success": success})).unwrap();
            assert_eq!(reply.home_feedback_confirmed(), confirmed);
        }
    }

    #[test]
    fn rate_limit_survives_a_localized_backend_message() {
        let reply: Reply = serde_json::from_value(serde_json::json!({
            "status": "error", "code": "rate_limited", "message": "Повторите позже", "retryAfter": 60
        })).unwrap();
        assert_eq!(reply.check().err().as_deref(), Some("rate_limited"));
    }

    #[test]
    fn sign_in_failures_keep_their_reason_across_rpc() {
        use crate::sc_auth::SignInIssue;
        for (code, expected) in [
            ("cancelled", SignInIssue::Closed),
            ("timeout", SignInIssue::Timeout),
            ("browser_unavailable", SignInIssue::Browser),
        ] {
            let reply: Reply = serde_json::from_value(serde_json::json!({
                "status": "error", "code": code, "message": "legacy message",
            })).unwrap();
            let reason = reply.check().err().unwrap();
            assert_eq!(SignInIssue::from_browser(&reason), expected);
        }
        assert_eq!(SignInIssue::from_browser("Catalog session timed out"), SignInIssue::Timeout);
        assert_eq!(SignInIssue::from_browser("SoundCloud login closed"), SignInIssue::Closed);
    }

    #[test]
    fn progressive_transport_preserves_metadata_and_an_older_backend_still_works() {
        let proxy = "http://127.0.0.1:41234/s/test";
        for (origin, use_rust) in [
            (None, false),
            (Some("https://example.test/track"), false),
            (Some("https://r1.googlevideo.com/videoplayback"), true),
        ] {
            let reply: Reply = serde_json::from_value(serde_json::json!({
                "url": proxy, "nativeMedia": origin, "streamExpires": 2000000000, "loudness": -2.5
            })).unwrap();
            let stream = resolved_youtube_stream(reply).unwrap();
            assert!(crate::audio::is_loopback_proxy_url(&stream.url));
            assert_eq!(stream.url != proxy, use_rust);
            assert_eq!(stream.loudness, Some(-2.5));
            assert_eq!(stream.expires, Some(2000000000));
        }
    }

    #[test]
    fn catalog_stream_uses_backend_normalized_loudness_metadata() {
        for (loudness_field, expected) in [(r#","loudness":-2.5"#, Some(-2.5)), ("", None), (r#","loudness":null"#, None)] {
            let payload = format!(r#"{{"url":"http://127.0.0.1:41234/s/test"{loudness_field}}}"#);
            let reply = serde_json::from_str::<Reply>(&payload).unwrap();
            let stream = resolved_catalog_stream(reply).unwrap();
            assert_eq!(stream.loudness, expected);
        }
    }

    #[test]
    fn soundcloud_short_link_reply_routes_only_validated_entities() {
        let short = "https://on.soundcloud.com/Fixture";
        let url = "https://soundcloud.com/artist/sets/fixture";
        for (kind, expected) in [("album", SoundCloudEntityKind::Album), ("playlist", SoundCloudEntityKind::Playlist)] {
            let reply = serde_json::from_value(serde_json::json!({
                "status": "ok", "resolvedSoundcloudKind": kind, "resolvedSoundcloudUrl": url,
            })).unwrap();
            assert!(matches!(soundcloud_link_reply(short.into(), reply), Ok(SoundCloudResolution::Entity(id, kind)) if id == url && kind == expected));
        }
        let reply = serde_json::from_value(serde_json::json!({
            "status": "ok", "resolvedSoundcloudKind": "album",
            "resolvedSoundcloudUrl": "https://soundcloud.com.example.invalid/artist/sets/fixture",
        })).unwrap();
        assert!(soundcloud_link_reply(short.into(), reply).is_err());
    }

    #[test]
    fn soundcloud_entity_links_route_without_confusing_profiles_tracks_and_sets() {
        let profile = "https://m.soundcloud.com/artist/?utm_source=fixture#bio";
        assert_eq!(soundcloud_entity_kind(profile), Some(SoundCloudEntityKind::Artist));
        assert_eq!(soundcloud_entity_url(profile, SoundCloudEntityKind::Artist).as_deref(),
            Some("https://soundcloud.com/artist"));
        let set = "https://soundcloud.com/artist/sets/new-release";
        assert_eq!(soundcloud_entity_kind(set), Some(SoundCloudEntityKind::Playlist));
        assert_eq!(soundcloud_entity_url(set, SoundCloudEntityKind::Album).as_deref(), Some(set));
        for other in ["https://soundcloud.com/artist/track", "https://soundcloud.com/discover",
            "https://soundcloud.com.example.invalid/artist", "https://on.soundcloud.com/short"]
        {
            assert_eq!(soundcloud_entity_kind(other), None, "{other}");
        }
    }

    #[test]
    fn soundcloud_artist_reply_keeps_tracks_collections_and_related_profiles() {
        let reply = serde_json::from_value(serde_json::json!({
            "status": "ok", "name": "Artist", "followersCount": 120, "verified": true,
            "results": [
                {"url": "https://soundcloud.com/artist/track", "title": "Track",
                 "uploaderUrl": "https://soundcloud.com/artist", "duration": 62, "plays": 42},
                {"url": "https://example.invalid/artist/track", "title": "Invalid"}
            ],
            "albums": [{"url":"https://soundcloud.com/artist/sets/album","title":"Album","year":"2025"}],
            "playlists": [{"url":"https://soundcloud.com/artist/sets/playlist","title":"Playlist","trackCount":3}],
            "related": [{"id":"https://soundcloud.com/related","name":"Related","subscribers":123}]
        })).unwrap();
        let ArtistProfile::Artist(artist) = soundcloud_artist_reply(
            "https://soundcloud.com/artist".into(), reply,
        ).unwrap() else { panic!("expected Artist") };
        assert_eq!(artist.subscribers.as_deref(), Some("120"));
        assert!(artist.verified);
        assert_eq!(artist.top_songs.len(), 1);
        assert_eq!(artist.top_songs[0].artist_ids[0].as_deref(), artist.channel_id.as_deref());
        assert_eq!(artist.top_songs[0].views.as_deref(), Some("42"));
        assert_eq!(artist.albums_preview[0].title, "Album");
        assert_eq!(artist.playlists_preview[0].count.as_deref(), Some("3"));
        assert!(!artist.playlists_preview[0].can_add);
        assert_eq!(artist.related[0].id, "https://soundcloud.com/related");
    }

    #[test]
    fn soundcloud_playlist_uses_numeric_track_id_for_available_tracks_without_links() {
        let reply = serde_json::from_value(serde_json::json!({
            "status":"ok", "title":"Fixture", "tracks":[
                {"title":"First","scId":"23","artist":"DJ","isAvailable":true},
                {"title":"Second","scId":"invalid/link","isAvailable":true}
            ]
        })).unwrap();
        let page = soundcloud_playlist_reply("https://soundcloud.com/owner/sets/fixture".into(), reply).unwrap();
        assert_eq!(page.tracks.len(), 1);
        assert_eq!(page.tracks[0].track.id, "soundcloud:tracks:23");
        assert_eq!(page.tracks[0].track.artist, "DJ");
        assert_eq!(page.unavailable_count, 1);
    }

    #[test]
    fn soundcloud_playlist_preserves_unavailable_rows_and_owner() {
        let reply = serde_json::from_value(serde_json::json!({
            "status":"ok", "title":"Fixture", "artist":"Owner", "trackCount":5, "unavailableCount":3,
            "tracks":[
                {"url":"https://soundcloud.com/artist/first","title":"First","isAvailable":true},
                {"url":"","title":"","scId":"22","isAvailable":false},
                {"url":"https://soundcloud.com/artist/last","title":"Last","isAvailable":true},
                {"url":"https://soundcloud.com/artist/blocked","title":"Blocked","isAvailable":false}
            ]
        })).unwrap();
        let page = soundcloud_playlist_reply("https://soundcloud.com/owner/sets/fixture".into(), reply).unwrap();
        assert_eq!(page.author.as_deref(), Some("Owner"));
        assert_eq!(page.track_count, Some(5));
        assert_eq!(page.unavailable_count, 3);
        assert_eq!(page.tracks.iter().map(|row| row.track.title.as_str()).collect::<Vec<_>>(), ["First", "", "Last", "Blocked"]);
        assert_eq!(page.tracks[1].track.id, "soundcloud:tracks:22");
        assert_eq!(page.tracks[1].is_available, Some(false));
        assert_eq!(page.tracks[3].is_available, Some(false));
    }

    #[test]
    fn soundcloud_collection_replies_keep_track_order_and_native_navigation_ids() {
        let source = "https://soundcloud.com/artist/sets/fixture";
        let rows = serde_json::json!([
            {"url":"https://soundcloud.com/artist/second","title":"Second","duration":62.2},
            {"url":"https://soundcloud.com/artist/first","title":"First","duration":49}
        ]);
        let album = soundcloud_album_reply(source.into(), serde_json::from_value(serde_json::json!({
            "status":"ok", "title":"Album", "artist":"Artist",
            "uploaderUrl":"https://soundcloud.com/artist", "results":rows.clone()
        })).unwrap()).unwrap();
        let playlist = soundcloud_playlist_reply(source.into(), serde_json::from_value(serde_json::json!({
            "status":"ok", "title":"Playlist", "description":"Fixture", "trackCount":2, "tracks":rows
        })).unwrap()).unwrap();

        for tracks in [&album.tracks, &playlist.tracks] {
            assert_eq!(tracks.iter().map(|row| row.track.title.as_str()).collect::<Vec<_>>(), ["Second", "First"]);
            assert_eq!(tracks[0].track.duration.as_deref(), Some("1:02"));
        }
        assert_eq!(album.tracks[0].album_id.as_deref(), Some(source));
        assert_eq!(playlist.tracks[0].playlist_id.as_deref(), Some(source));
        assert!(album.audio_playlist_id.is_none());
        assert!(!playlist.owned);
    }

    #[test]
    fn soundcloud_entity_envelope_validates_urls_without_changing_youtube_artists() {
        let reply: Reply = serde_json::from_value(serde_json::json!({
            "status": "ok",
            "artists": ["YouTube artist"],
            "soundcloudExtra": {
                "artists": [
                    {"url": "https://soundcloud.com/fixture?source=search", "name": "Fixture", "thumbUrl": "https://i1.sndcdn.com/fixture.jpg"},
                    {"url": "https://soundcloud.com/fixture", "name": "Duplicate"},
                    {"url": "https://example.test/fixture", "name": "Invalid source"}
                ],
                "albums": [
                    {"url": "https://soundcloud.com/fixture/sets/first#sample", "title": "First", "artist": "Fixture"},
                    {"url": "https://soundcloud.com/fixture/second", "title": "Track, not album"},
                    {"url": "https://fixture@soundcloud.com/fixture/sets/third", "title": "Invalid URL"}
                ]
            }
        })).unwrap();
        assert_eq!(reply.artists[0].as_deref(), Some("YouTube artist"));
        let extra = reply.soundcloud_extra.unwrap().normalize();
        assert_eq!(extra.artists.len(), 1);
        assert_eq!(extra.artists[0].url, "https://soundcloud.com/fixture");
        assert_eq!(extra.artists[0].artwork.as_deref(), Some("https://i1.sndcdn.com/fixture.jpg"));
        assert_eq!(extra.albums.len(), 1);
        assert_eq!(extra.albums[0].url, "https://soundcloud.com/fixture/sets/first");
        assert!(soundcloud_entity_url("https://soundcloud.com/fixture/sets/%2F", SoundCloudEntityKind::Album).is_none());
    }

    #[test]
    fn soundcloud_station_preserves_real_station_ids_and_order() {
        let id = "soundcloud:system-playlists:genre-fixture";
        assert!(valid_soundcloud_station_id(id));
        assert!(valid_soundcloud_station_id("9182736"));
        assert!(!valid_soundcloud_station_id("https://example.invalid/stations"));
        assert!(!valid_soundcloud_station_id("station?query=value"));
        let call = CatalogCall::new();
        call.cancel();
        assert!(matches!(soundcloud_station_tracks(id.into(), None, call), Err(e) if e == CANCELLED));
        let reply = serde_json::from_value(serde_json::json!({
            "status": "ok",
            "results": [
                {"url": "https://soundcloud.com/artist/second", "title": "Second", "duration": 62},
                {"url": "https://soundcloud.com/artist/first", "title": "First", "duration": 38}
            ]
        })).unwrap();
        let rows = radio_soundcloud_rows(reply).unwrap();
        assert_eq!(rows.iter().map(|item| item.track.title.as_str()).collect::<Vec<_>>(), ["Second", "First"]);
        assert_eq!(rows[0].track.duration.as_deref(), Some("1:02"));
    }

    #[test]
    fn playlist_rename_rejects_other_sources_and_blank_titles() {
        assert!(renamable_playlist_id("PL_demo-1"));
        assert!(!renamable_playlist_id("LM"));
        assert!(!renamable_playlist_id("VLLM"));
        assert!(!renamable_playlist_id("soundcloud:playlists:104"));
        assert!(!renamable_playlist_id("https://soundcloud.com/test/sets/demo"));
        assert!(rename_playlist("PL_demo-1".into(), " ".into(), CatalogCall::new()).is_err());
    }

    #[test]
    fn artwork_limits_apply_without_content_length() {
        fn response(size: u64) -> ureq::http::Response<ureq::Body> {
            let body = ureq::Body::builder().reader(io::repeat(7).take(size));
            ureq::http::Response::new(body)
        }
        assert_eq!(read_artwork(response(3)).unwrap(), [7; 3]);
        assert!(read_artwork(response(0)).is_err());
        assert!(read_artwork(response(MAX_ART + 1)).is_err());
    }

    #[test]
    fn shuffle_library_songs_uses_server_order_and_accepts_empty_tracks() {
        let empty = serde_json::from_value(serde_json::json!({
            "status": "ok", "audioPlaylistId": "MLCT", "tracks": []
        })).unwrap();
        assert!(shuffled_library_tracks(empty).is_empty());

        let reply = serde_json::from_value(serde_json::json!({
            "status": "ok", "audioPlaylistId": "MLCT", "tracks": [
                {"id": "track2", "title": "Second", "artists": ["Artist"], "artistIds": ["UC1"],
                    "album": "Album", "albumId": "MPRE1", "duration": "3:20", "likeStatus": "LIKE"},
                {"id": "missing-title"},
                {"id": "track1", "title": "First"}
            ]
        })).unwrap();
        let tracks = shuffled_library_tracks(reply);
        let ids: Vec<_> = tracks.iter().map(|row| row.track.id.as_str()).collect();
        assert_eq!(ids, ["track2", "track1"]);
        assert_eq!(tracks[0].track.artist, "Artist");
        assert_eq!(tracks[0].album_id.as_deref(), Some("MPRE1"));
        assert_eq!(tracks[0].duration.as_deref(), Some("3:20"));
    }

    #[test]
    fn parses_album_and_artist_profile_shapes() {
        let album = serde_json::from_value::<Reply>(serde_json::json!({
            "status": "ok", "id": "MPRE-album", "title": "Album", "type": "Album",
            "thumbUrl": "https://album", "artists": ["Artist"], "artistIds": ["UC-artist"],
            "year": "2026", "duration": "3:00", "trackCount": 1,
            "audioPlaylistId": "OL-album", "likeStatus": "LIKE", "isPinned": false,
            "owned": false, "tracks": [{
                "id": "track-video-id", "title": "Song", "artists": ["Artist"],
                "artistIds": ["UC-artist"], "album": "Album", "albumId": "MPRE-album",
                "duration": "3:00", "thumbUrl": "https://album", "isAvailable": true
            }]
        })).unwrap().check().unwrap().into_album().unwrap();
        assert_eq!(album.id, "MPRE-album");
        assert_eq!(album.artists, [Some("Artist".into())]);
        assert_eq!(album.artist_ids, [Some("UC-artist".into())]);
        assert_eq!(album.track_count, Some(1));
        assert_eq!(album.tracks[0].track.id, "track-video-id");

        let artist = serde_json::from_value::<Reply>(serde_json::json!({
            "status": "ok", "name": "Artist", "description": "About",
            "thumbUrl": "https://artist", "channelId": "UC-artist", "subscribed": true,
            "subscribers": "1M", "monthlyListeners": "2M", "views": "3M",
            "artistPro": false, "verified": true,
            "topSongs": [{"id": "top-video-id", "title": "Top", "artists": ["Artist"]}],
            "albumsPreview": [{"id": "MPRE-album", "title": "Album", "name": "Album",
                "year": "2026", "type": "Album", "category": "Album", "thumbUrl": "https://album"}],
            "albumsId": "MPRE-all", "albumsParams": "album-params",
            "singlesPreview": [{"id": "MPRE-ep", "title": "EP", "year": "EP", "type": "EP",
                "category": "Single", "thumbUrl": "https://ep"}],
            "videosPreview": [], "playlistsPreview": [],
            "related": [{"id": "UC-related", "name": "Related", "thumbUrl": "https://related"}],
            "seeAllSongsId": "VL-songs", "seeAllSongsParams": "songs-params"
        })).unwrap().check().unwrap().into_artist().unwrap();
        let ArtistProfile::Artist(artist) = artist else { panic!("expected artist profile") };
        assert!(artist.subscribed && artist.verified);
        assert_eq!(artist.top_songs[0].track.id, "top-video-id");
        assert_eq!(artist.albums_preview[0].id, "MPRE-album");
        assert_eq!(artist.albums_preview[0].album_type.as_deref(), Some("Album"));
        assert_eq!(artist.singles_preview[0].album_type.as_deref(), Some("EP"));
        assert_eq!(artist.see_all_songs_params.as_deref(), Some("songs-params"));

        let channel = serde_json::from_value::<Reply>(serde_json::json!({
            "status": "ok", "profileType": "channel", "channelId": "UC-channel",
            "name": "Creator", "description": "Videos", "thumbUrl": "https://channel",
            "subscribed": false, "subscribers": "10K", "videosId": "UU-channel",
            "videosPreview": [{"id": "upload-video-id", "title": "Upload",
                "artists": ["Creator"], "album": "", "duration": "1:00", "thumbUrl": ""}]
        })).unwrap().check().unwrap().into_artist().unwrap();
        let ArtistProfile::Channel(channel) = channel else { panic!("expected channel profile") };
        assert_eq!(channel.channel_id, "UC-channel");
        assert_eq!(channel.videos_preview[0].track.id, "upload-video-id");
        assert_eq!(channel.videos_id.as_deref(), Some("UU-channel"));
    }

    #[test]
    fn youtube_watch_urls_match_one_exact_video() {
        for url in [
            " https://www.youtube.com/watch?v=454y-rYBkHM ",
            "https://music.youtube.com/watch?list=PLabc&v=454y-rYBkHM&si=demo",
            "https://youtu.be/454y-rYBkHM?t=5",
            "http://m.youtube.com/shorts/454y-rYBkHM",
            "https://youtube.com/live/454y-rYBkHM",
            "https://www.youtube-nocookie.com/embed/454y-rYBkHM",
        ] {
            assert_eq!(youtube_video_link(url), Some(Ok("454y-rYBkHM".to_owned())));
        }
        for url in ["https://youtube.com/watch?v=short", "https://youtu.be/454y-rYBkHM/a",
            "https://youtube.com/watch?v=454y-rYBkHM&v=454y-rYBkHM", "https://u@youtu.be/454y-rYBkHM"] {
            assert_eq!(youtube_video_link(url), Some(Err(())));
        }
        for url in ["https://youtube.com.invalid/watch?v=454y-rYBkHM", "https://example.test/a.mp3", "a song"] {
            assert!(youtube_video_link(url).is_none());
        }
    }

    #[test]
    fn linked_video_uses_catalog_track_and_exact_metadata() {
        let info = serde_json::json!({"videoDetails":{"videoId":"454y-rYBkHM", "title":"Test",
            "lengthSeconds":"90","artists":["A","B"], "thumbnail":{"thumbnails":[
            {"url":"https://i.ytimg.com/big.jpg","width":640},{"url":"https://i.ytimg.com/a.jpg","width":120}]}}});
        assert!(youtube_link_results("wrong123456", info.clone()).is_err());
        let results = youtube_link_results("454y-rYBkHM", info).unwrap();
        let track = &results.tracks[0];
        assert!(track.needs_catalog());
        assert_eq!(track.artist, "A, B");
        assert_eq!(track.duration.as_deref(), Some("1:30"));
        assert_eq!(track.artwork.as_deref(), Some("https://i.ytimg.com/big.jpg"));
        assert!(matches!(results.top, Some(SearchResult::Video(_))));
    }

    #[test]
    fn track_info_resolves_only_the_exact_unique_credit_in_the_matching_video() {
        let details = || serde_json::from_value(serde_json::json!({
            "videoId": "example0001",
            "artists": ["First", "Second", "Repeated", "Repeated", "No id"],
            "artistIds": ["UC1111111111111111111111", "UC2222222222222222222222",
                "UC3333333333333333333333", "UC4444444444444444444444", null]
        })).unwrap();
        assert_eq!(track_info_credit(details(), "example0001", "Second").as_deref(),
            Some("UC2222222222222222222222"));
        assert_eq!(track_info_credit(details(), "example0002", "Second"), None);
        for name in ["Repeated", "No id", "Uploader"] {
            assert_eq!(track_info_credit(details(), "example0001", name), None);
        }
    }

    #[test]
    fn parses_artist_song_continuations_and_discography_items() {
        let songs = serde_json::from_value::<Reply>(serde_json::json!({
            "status": "ok", "continuation": "next-token", "tracks": [{
                "id": "song-video-id", "title": "Song", "artists": ["Artist"],
                "album": "Album", "albumId": "MPRE-album", "duration": "3:00",
                "thumbUrl": "https://song", "isAvailable": true
            }]
        })).unwrap().check().unwrap().into_artist_songs().unwrap();
        assert_eq!(songs.continuation.as_deref(), Some("next-token"));
        assert!(matches!(&songs.items[0], ArtistSongsItem::Track(entity) if entity.track.id == "song-video-id"));

        let albums = serde_json::from_value::<Reply>(serde_json::json!({
            "status": "ok", "continuation": null, "tracks": [{
                "id": "MPRE-release", "title": "Release", "type": "Single",
                "display_type": "Single", "artists": ["Artist", null],
                "artistIds": ["UC-artist", "UC-null-name"], "year": "2026",
                "thumbUrl": "https://release"
            }, {
                "id": "MPRE-ep", "title": "EP", "type": "EP", "display_type": "EP",
                "artists": ["Artist"], "artistIds": ["UC-artist"], "year": "2025",
                "thumbUrl": "https://ep"
            }]
        })).unwrap().check().unwrap().into_artist_songs().unwrap();
        assert!(albums.continuation.is_none());
        let ArtistSongsItem::Album(single) = &albums.items[0] else { panic!("expected single") };
        assert_eq!(single.album.id, "MPRE-release");
        assert_eq!(single.album_type.as_deref(), Some("Single"));
        assert_eq!(single.artist_ids[0].as_deref(), Some("UC-artist"));
        assert_eq!(single.artist_ids[1].as_deref(), Some("UC-null-name"));
        let ArtistSongsItem::Album(ep) = &albums.items[1] else { panic!("expected EP") };
        assert_eq!(ep.album.id, "MPRE-ep");
        assert_eq!(ep.album_type.as_deref(), Some("EP"));
        assert_eq!(ep.artist_ids[0].as_deref(), Some("UC-artist"));
    }

    #[test]
    fn entity_wire_fixture_preserves_metadata_duplicates_and_unavailable_tracks() {
        let row = serde_json::json!({
            "id": "duplicate-video-id", "title": "Song",
            "artists": ["Primary", null, "Featured"],
            "artistIds": ["UC-primary", "UC-with-null-name", null],
            "album": "Album", "albumId": "MPRE-album",
            "playlistId": "PL-context", "audioPlaylistId": "OL-audio",
            "duration": "3:14", "likeStatus": "DISLIKE", "isAvailable": false,
            "thumbUrl": "https://song"
        });
        let page = serde_json::from_value::<Reply>(serde_json::json!({
            "status": "ok", "tracks": [row.clone(), row], "continuation": null
        })).unwrap().check().unwrap().into_artist_songs().unwrap();
        assert_eq!(page.items.len(), 2);
        let ArtistSongsItem::Track(first) = &page.items[0] else { panic!("expected entity track") };
        let ArtistSongsItem::Track(second) = &page.items[1] else { panic!("expected entity track") };
        assert_eq!(first.track.id, "duplicate-video-id");
        assert_eq!(second.track.id, first.track.id);
        assert_eq!(first.track.artist, "Primary, Featured");
        assert_eq!(first.artists[1], None);
        assert_eq!(first.artist_ids[1].as_deref(), Some("UC-with-null-name"));
        assert_eq!(first.artists[2].as_deref(), Some("Featured"));
        assert_eq!(first.artist_ids[2], None);
        assert_eq!(first.album.as_deref(), Some("Album"));
        assert_eq!(first.album_id.as_deref(), Some("MPRE-album"));
        assert_eq!(first.playlist_id.as_deref(), Some("PL-context"));
        assert_eq!(first.audio_playlist_id.as_deref(), Some("OL-audio"));
        assert_eq!(first.duration.as_deref(), Some("3:14"));
        assert_eq!(first.like_status.as_deref(), Some("DISLIKE"));
        assert_eq!(first.is_available, Some(false));
    }

    #[test]
    fn parses_mixed_results_and_uses_top_result_discriminator() {
        let reply: Reply = serde_json::from_str(
            r#"{"callId":7,"status":"ok","results":{"top":{"resultType":"artist","id":"UC1","name":"Artist","thumbUrl":"https://artist"},"correction":"corrected query","tracks":[{"id":"S1","title":"Song","artists":["Artist"]}],"artists":[{"id":"UC1","name":"Artist","thumbUrl":"https://artist"}],"albums":[{"id":"MPRE1","title":"Album","artists":["Artist"],"year":"2026","thumbUrl":"https://album"}],"playlists":[{"id":"PL1","title":"Playlist","artists":["Curator"],"thumbUrl":"https://playlist"}]}}"#
        ).unwrap();
        let results = serde_json::from_value::<Results>(reply.check().unwrap().results.unwrap()).unwrap().parse();
        assert_eq!(results.correction.as_deref(), Some("corrected query"));
        assert!(matches!(&results.top, Some(SearchResult::Artist(artist)) if artist.id == "UC1"));
        assert_eq!(results.tracks[0].id, "S1");
        assert_eq!(results.artists[0].artwork.as_deref(), Some("https://artist"));
        assert_eq!(results.albums[0].artist, "Artist");
        assert_eq!(results.albums[0].year.as_deref(), Some("2026"));
        assert_eq!(results.playlists[0].author.as_deref(), Some("Curator"));

        let unknown: Results = serde_json::from_value(serde_json::json!({
            "top": {"resultType": "podcast", "id": "P1", "title": "Not a track"}
        })).unwrap();
        let unknown = unknown.parse();
        assert!(unknown.top.is_none() && unknown.tracks.is_empty());
    }

    #[test]
    #[ignore]
    fn live_pure_rust_smoke() {
        let _guard = crate::stream_disk::TEST_SESSION.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("GOYMUSIC_USER_DATA", tmp.path());
        if let Some(ff) = std::env::var_os("GOYMUSIC_TEST_FFMPEG") {
            std::env::set_var("GOYMUSIC_FFMPEG", ff);
        }
        let authed = read_google_session(CatalogCall::new()).expect("guest session bind");
        assert!(!authed, "isolated temp profile must be guest");

        let found = search_results("Never Gonna Give You Up Rick Astley".into(), CatalogCall::new())
            .expect("YouTube Music search failed");
        println!("YT_SEARCH_TRACKS={}", found.tracks.len());
        assert!(!found.tracks.is_empty(), "YouTube search returned no tracks");
        let track = found
            .tracks
            .iter()
            .find(|t| youtube_video_id(&t.id))
            .cloned()
            .expect("No valid YouTube videoId in search results");
        println!("YT_TRACK_ID={} TITLE={}", track.id, track.title);

        let stream = resolve_with_options(track.clone(), false, None, &CatalogCall::new())
            .expect("Multi-client YouTube stream resolve failed");
        let parsed_url = url::Url::parse(&stream.url).ok();
        let parsed_host = parsed_url
            .as_ref()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_default();
        let path_ends_m3u8 = parsed_url
            .as_ref()
            .is_some_and(|u| u.path().ends_with("/track.yt.m3u8"));
        println!(
            "YT_STREAM_OK=true HOST={} PATH_ENDS_M3U8={} LOUDNESS={:?} EXPIRES={:?}",
            parsed_host, path_ends_m3u8, stream.loudness, stream.expires
        );

        let ffmpeg = crate::runtime_deps::find_ffmpeg().expect("FFmpeg required for live decode");
        let mut cmd1 = std::process::Command::new(&ffmpeg);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd1.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let output = cmd1
            .args([
                "-hide_banner", "-loglevel", "error",
                "-headers", "X-GoyMusic-Revision: 1\r\n",
                "-protocol_whitelist", "http,tcp",
                "-i", &stream.url,
                "-t", "2",
                "-f", "s16le", "-ac", "2", "-ar", "48000", "-",
            ])
            .output()
            .expect("run ffmpeg");
        println!(
            "FFMPEG_STATUS={} PCM_BYTES={} STDERR={}",
            output.status,
            output.stdout.len(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
        assert!(output.status.success(), "FFmpeg decode failed");
        assert!(output.stdout.len() > 1000, "FFmpeg produced too few PCM bytes");

        let direct_track = Track {
            id: "dQw4w9WgXcQ".into(),
            title: "Never Gonna Give You Up".into(),
            artist: "Rick Astley".into(),
            album: None,
            artwork: None,
            duration: Some("3:33".into()),
            local: None,
            direct: None,
        };
        let stream_hls = resolve_with_options(direct_track, true, None, &CatalogCall::new())
            .expect("YouTube HLS stream resolve failed");
        let hls_path = url::Url::parse(&stream_hls.url)
            .ok()
            .map(|u| u.path().to_owned())
            .unwrap_or_default();
        println!(
            "YT_HLS_OK=true PATH_ENDS_M3U8={} EXPIRES={:?}",
            hls_path.ends_with("/track.yt.m3u8"),
            stream_hls.expires
        );
        assert!(
            validate_stream_url(&stream_hls.url).is_ok() && hls_path.ends_with("/track.yt.m3u8"),
            "Expected local proxy YouTube HLS URL, got path={hls_path}"
        );
        let mut cmd2 = std::process::Command::new(&ffmpeg);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd2.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let output2 = cmd2
            .args([
                "-hide_banner", "-loglevel", "error",
                "-headers", "X-GoyMusic-Revision: 2\r\n",
                "-protocol_whitelist", "http,tcp",
                "-i", &stream_hls.url,
                "-t", "2",
                "-f", "s16le", "-ac", "2", "-ar", "48000", "-",
            ])
            .output()
            .expect("run ffmpeg hls");
        println!(
            "HLS_FFMPEG_STATUS={} PCM_BYTES={} STDERR={}",
            output2.status,
            output2.stdout.len(),
            String::from_utf8_lossy(&output2.stderr).trim()
        );
        assert!(output2.status.success(), "FFmpeg HLS decode failed");
        assert!(output2.stdout.len() > 1000, "FFmpeg HLS produced too few PCM bytes");

        let lyrics = get_lyrics(
            Some("dQw4w9WgXcQ".into()),
            "Never Gonna Give You Up".into(),
            "Rick Astley".into(),
            Some(213),
            CatalogCall::new(),
        );
        match &lyrics {
            Ok(data) => println!(
                "LYRICS_OK=true SOURCE={:?} SYNCED={} LINES={}",
                data.source,
                data.synced,
                data.lines.len()
            ),
            Err(e) => println!("LYRICS_ERR={e}"),
        }
        assert!(lyrics.is_ok(), "Lyrics lookup failed: {:?}", lyrics.err());

        let sc = search_soundcloud("ambient".into(), CatalogCall::new());
        match &sc {
            Ok(rows) => println!("SC_SEARCH_OK=true TRACKS={}", rows.len()),
            Err(e) => println!("SC_SEARCH_ERR={e}"),
        }
        assert!(sc.is_ok(), "SoundCloud search failed: {:?}", sc.err());
        assert!(!sc.unwrap().is_empty(), "SoundCloud search returned no tracks");
    }

    #[test]
    fn home_read_retries_temporary_errors_and_drops_cancelled_work() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        runtime.block_on(async {
            let mut attempts = 0;
            let read = home_read(CatalogCall::for_home(), || true, |_| {
                attempts += 1;
                std::future::ready(if attempts < 3 { Err(CATALOG_BUSY.into()) } else { Ok(12) })
            }).await;
            assert_eq!(read, Ok(12));
            assert_eq!(attempts, 3);
            let mut denied = 0;
            let failed: Result<(), _> = home_read(CatalogCall::for_home(), || true, |_| {
                denied += 1;
                std::future::ready(Err("HTTP 403".into()))
            }).await;
            assert_eq!(failed, Err("HTTP 403".into()));
            assert_eq!(denied, 1);
            let cancelled: Result<(), _> = home_read(CatalogCall::for_home(), || true, |call| {
                call.cancel();
                std::future::ready(Err(CATALOG_BUSY.into()))
            }).await;
            assert_eq!(cancelled, Err(CANCELLED.into()));
        });
    }

    #[test]
    fn direct_audio_keeps_signed_query_private_and_never_calls_python() {
        let input = "https://127.0.0.1:4430/Disc%201/A%20Song%0A%E2%80%AE.wav?token=secret#private";
        let track = Track::from_https_audio(input).unwrap();
        assert!(!track.needs_catalog());
        assert_eq!(track.title, "A Song .wav");
        assert_eq!(track.artist, "127.0.0.1");
        assert!(track.id.starts_with("direct:"));
        let debug = format!("{track:?}");
        assert!(!debug.contains("token") && !debug.contains("#private"));
        assert_eq!(resolve(track).unwrap(), input.split('#').next().unwrap());
    }

    #[test]
    fn direct_audio_rejects_non_https_and_userinfo() {
        for url in ["file:///tmp/track", "http://example.org/a", "https:/example.org/a",
            "https://user:pass@example.org/a", "https://@example.org/a", "https://example.org\\@evil.org/a"] {
            assert!(Track::from_https_audio(url).is_err());
        }
    }

    #[test]
    fn local_paths_never_start_the_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Мой трек.mp3");
        let track = Track::local_path(path.clone());
        assert!(!track.needs_catalog());
        assert!(resolve(track.clone()).is_err());
        std::fs::File::create(&path).unwrap();
        assert_eq!(PathBuf::from(resolve(track).unwrap()), path);
    }

    #[test]
    fn parses_home_sections_playlists_and_lyrics_without_panics() {
        let home = serde_json::from_value::<Reply>(serde_json::json!({
            "status": "ok",
            "continuation": "next-home",
            "sections": [{
                "title": "Quick picks",
                "category": "song",
                "homeRole": "quick-picks",
                "contents": [{
                    "id": "vid1",
                    "type": "song",
                    "display_type": "Song",
                    "title": "Track 1",
                    "artists": ["A1", null],
                    "artistIds": ["UC1", ""],
                    "thumbUrl": "https://img",
                    "albumId": "MPRE1",
                    "playlistId": "RDAMVMvid1",
                    "isPinned": true,
                    "duration": "3:05",
                    "views": 1234,
                    "source": "youtube"
                }]
            }]
        })).unwrap().check().unwrap().into_home_page();
        assert_eq!(home.continuation.as_deref(), Some("next-home"));
        assert_eq!(home.sections.len(), 1);
        assert_eq!(home.sections[0].home_role.as_deref(), Some("quick-picks"));
        let item = &home.sections[0].items[0];
        assert_eq!(item.id, "vid1");
        assert_eq!(item.display_type.as_deref(), Some("Song"));
        assert_eq!(item.views.as_deref(), Some("1234"));
        assert!(item.is_pinned);
        assert_eq!(item.to_track().unwrap().artist, "A1");

        let playlist = serde_json::from_value::<Reply>(serde_json::json!({
            "status": "ok",
            "title": "Favorites",
            "author": {"name": "Owner", "id": "UC-owner"},
            "owned": true,
            "trackCount": 1,
            "unavailableCount": 0,
            "tracks": [{"id": "v1", "title": "Song", "artists": ["Art"]}]
        })).unwrap().check().unwrap().into_playlist_page("PL1".into(), "Fallback").unwrap();
        assert_eq!(playlist.id, "PL1");
        assert_eq!(playlist.author.as_deref(), Some("Owner"));
        assert!(playlist.owned);

        let synced = LyricsData::from_text(Some("lrclib".into()),false,Some("[00:01.50]First line\n[01:02.345]Second line\n"),None);
        assert!(synced.synced);
        assert_eq!(synced.source.as_deref(), Some("lrclib"));
        assert_eq!(synced.lines[0].time_ms, Some(1500));
        assert_eq!(synced.lines[1].time_ms, Some(62345));

        let plain = LyricsData::from_text(Some("genius".into()),false,None,Some("Line A\nLine B"));
        assert!(!plain.synced);
        assert_eq!(plain.lines.len(), 2);
        assert_eq!(plain.lines[0].time_ms, None);
    }

    #[test]
    fn like_status_parses_wire_values() {
        assert_eq!(LikeStatus::from_wire("dislike"), Some(LikeStatus::Dislike));
        assert_eq!(LikeStatus::from_wire("invalid"), None);
    }

    #[test]
    fn comment_targets_are_exclusive_and_unsupported_sources_are_local() {
        let url = "https://soundcloud.com/test/track";
        for id in ["yandex:123", "local:1", "https://example.org/a/b", ""] {
            assert_eq!(get_comments(id.into(), None, CatalogCall::new()).unwrap(), CommentsPage::default());
        }
        let call = CatalogCall::new();
        call.cancel();
        for id in ["test0000001", url] {
            assert_eq!(get_comments(id.into(), None, call.clone()).unwrap_err(), CANCELLED);
        }
        for (value, want) in [(0.0, Some(0)), (40.123, Some(40123)), (-2.0, None), (1e28, None)] {
            let item: CommentRow = serde_json::from_value(serde_json::json!({"text":"test","timestamp":value})).unwrap();
            assert_eq!(item.into_comment().unwrap().timestamp_ms, want);
        }
    }

    #[test]
    fn parses_comments_page_and_accepts_loopback_proxy_urls() {
        let page = serde_json::from_value::<Reply>(serde_json::json!({
            "status": "ok",
            "description": "Track info",
            "continuation": "next-c",
            "comments": [
                {"author": "Alice", "text": "Great song", "likes": "42", "published": "2 days ago"},
                {"author": null, "text": "No author", "likes": 5, "time": "1 week ago"},
                {"author": "Empty", "text": "   "}
            ]
        })).unwrap().check().unwrap().into_comments_page();
        assert_eq!(page.description.as_deref(), Some("Track info"));
        assert_eq!(page.continuation.as_deref(), Some("next-c"));
        assert_eq!(page.comments.len(), 2);
        assert_eq!(page.comments[0], CommentItem {
            author: "Alice".into(), text: "Great song".into(),
            likes: Some("42".into()), time: Some("2 days ago".into()), timestamp_ms: None,
        });
        assert_eq!(page.comments[1], CommentItem {
            author: "User".into(), text: "No author".into(),
            likes: Some("5".into()), time: Some("1 week ago".into()), timestamp_ms: None,
        });

        assert!(validate_stream_url("http://127.0.0.1:41234/s/abc123").is_ok());
        assert!(validate_stream_url("https://rr1.googlevideo.com/videoplayback?itag=251").is_ok());
        assert!(validate_stream_url("file:///C:/song.mp3").is_err());

        let rich = serde_json::from_value::<Reply>(serde_json::json!({
            "status": "ok",
            "tracks": [{
                "id": "v1", "title": "Hit", "artists": ["Art"],
                "duration": "3:21", "views": "1.2M plays", "best": true
            }, {
                "id": "v2", "title": "SC Hit", "artists": ["DJ"],
                "duration": 185, "plays": 4200, "tier": "popular"
            }]
        })).unwrap().check().unwrap().into_playlist_page("PL1".into(), "Mix").unwrap();
        assert_eq!(rich.tracks[0].track.duration.as_deref(), Some("3:21"));
        assert_eq!(rich.tracks[0].views.as_deref(), Some("1.2M plays"));
        assert!(rich.tracks[0].is_popular);
        assert_eq!(rich.tracks[1].track.duration.as_deref(), Some("185"));
        assert_eq!(rich.tracks[1].views.as_deref(), Some("4200"));
        assert!(rich.tracks[1].is_popular);

        let search_page = serde_json::from_value::<Reply>(serde_json::json!({
            "status": "ok",
            "results": {
                "tracks": [{
                    "id": "s1", "title": "Song", "artists": ["Artist"],
                    "album": "LP One", "duration": "2:45"
                }]
            }
        })).unwrap().check().unwrap().results.unwrap();
        let parsed = serde_json::from_value::<Results>(search_page).unwrap().parse();
        assert_eq!(parsed.tracks[0].album.as_deref(), Some("LP One"));
        assert_eq!(parsed.tracks[0].duration.as_deref(), Some("2:45"));
    }

    #[test]
    fn cancelled_service_calls_do_not_change_sessions() {
        let call = CatalogCall::new();
        call.cancel();
        assert_eq!(yandex_logout(call.clone()), Err(CANCELLED.into()));
        assert_eq!(yandex_reload(String::new(), call.clone()), Err(CANCELLED.into()));
        assert!(matches!(yandex_liked_tracks(call.clone()), Err(e) if e == CANCELLED));
        assert!(matches!(sc_me("fixture".into(), call), Err(e) if e == CANCELLED));
    }

    #[test]
    fn startup_reads_retry_only_transport_failures_and_only_once() {
        let mut calls = 0;
        let result = retry_startup_read_with(|| true, || {}, &mut |_| {
            calls += 1;
            Err::<(), _>("Catalog session timed out".into())
        });
        assert_eq!(result.unwrap_err(), "Catalog session timed out");
        assert_eq!(calls, 2);

        let result = retry_startup_read_with(|| true, || panic!("unexpected retry"), &mut |_| {
            Err::<(), _>("Authentication required".into())
        });
        assert_eq!(result.unwrap_err(), "Authentication required");

        let mut calls = 0;
        let result = retry_startup_read_with(|| true, || {}, &mut |_| {
            calls += 1;
            if calls == 1 { Err(CATALOG_EXITED.into()) } else { Ok(true) }
        });
        assert_eq!(result, Ok(true));
        assert_eq!(calls, 2);
    }

    #[test]
    fn invalidated_startup_read_does_not_retry() {
        let current = std::cell::Cell::new(true);
        let mut calls = 0;
        let result = retry_startup_read_with(|| current.get(), || current.set(false), &mut |_| {
            calls += 1;
            Err::<(), _>("Catalog disconnected".into())
        });
        assert_eq!(result.unwrap_err(), CANCELLED);
        assert_eq!(calls, 1);
    }

    #[test]
    fn home_track_uses_playable_id_and_collections_keep_their_own_ids() {
        let home = serde_json::from_value::<Reply>(serde_json::json!({
            "status": "ok",
            "sections": [{ "items": [
                {"id": "shelf", "videoId": "abcdefghijk", "type": "Song", "title": "Track", "albumId": "MPREalbum"},
                {"id": "MPREalbum", "videoId": "abcdefghijk", "type": "album", "title": "Album"},
                {"id": "service", "videoId": "abcdefghijk", "type": "song", "source": "soundcloud", "title": "Song"},
            ]}]
        })).unwrap().into_home_page();
        let items = &home.sections[0].items;
        assert_eq!(items[0].to_track().unwrap().id, "abcdefghijk");
        assert_eq!(items[0].album_id.as_deref(), Some("MPREalbum"));
        assert_eq!(items[1].id, "MPREalbum");
        assert_eq!(items[2].id, "service");
    }

    #[test]
    fn release_cards_use_the_same_resource_for_playback_and_artwork() {
        let reply = serde_json::from_value::<Reply>(serde_json::json!({
            "status": "ok",
            "sections": [{ "items": [
                {"id": "MPREwrongKey", "videoId": "abcdefghijk", "type": "song", "title": "Track",
                    "thumbUrl": "https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg"},
                {"id": "notTheAlbum", "browseId": "MPREalbum", "type": "album", "title": "Release"},
                {"id": "MPREpreview", "browseId": "MPREpreview", "type": "song", "title": "Preview"},
                {"id": "other", "playlistId": "PLfixture", "type": "playlist", "title": "Playlist"},
            ]}]
        })).unwrap();
        let page = release_page(reply);
        let items = &page.sections[0].items;
        assert_eq!(items[0].to_track().unwrap().id, "abcdefghijk");
        assert!(items[0].thumb_url.is_some());
        assert_eq!(items[1].album_id.as_deref(), Some("MPREalbum"));
        assert_eq!(items[2].item_type, "album");
        assert_eq!(items[3].id, "PLfixture");
    }

    #[test]
    fn parses_library_metadata_playlist_fields_and_artist_fallbacks() {
        let reply = serde_json::from_value::<Reply>(serde_json::json!({
            "status": "ok",
            "items": [
                {"id": "PL1", "type": "playlist", "title": "Recap", "description": "For user", "count": 100},
                {"id": "PL2", "type": "playlist", "title": "TikTok", "count": "4"},
                {"id": "PL3", "type": "playlist", "title": "Solo", "count": 1},
                {"id": "UC1", "type": "artist", "title": "Artist", "subscribers": "12K tracks"}
            ]
        }))
        .unwrap()
        .check()
        .unwrap();
        let items: Vec<HomeItem> = reply
            .items
            .unwrap()
            .into_iter()
            .filter_map(parse_library_item)
            .collect();
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].description.as_deref(), Some("For user"));
        assert_eq!(items[1].description.as_deref(), Some("4 tracks"));
        assert_eq!(items[2].description.as_deref(), Some("1 track"));
        assert_eq!(items[3].description.as_deref(), Some("12K tracks"));

        let playlist = serde_json::from_value::<Reply>(serde_json::json!({
            "status": "ok",
            "id": "PLX",
            "title": "My List",
            "year": "2026",
            "duration": "12m 34s",
            "privacy": "PRIVATE",
            "tracks": []
        }))
        .unwrap()
        .check()
        .unwrap()
        .into_playlist_page("PLX".into(), "Fallback")
        .unwrap();
        assert_eq!(playlist.year.as_deref(), Some("2026"));
        assert_eq!(playlist.duration.as_deref(), Some("12m 34s"));
        assert_eq!(playlist.privacy.as_deref(), Some("PRIVATE"));

        let alt_rows = serde_json::from_value::<Vec<Row>>(serde_json::json!([
            {"id": "t1", "title": "ByNames", "artistNames": ["A1", "A2"]},
            {"id": "t2", "title": "BySingle", "artist": "Solo"},
            {"id": "t3", "title": "ByAuthor", "author": {"name": "Channel"}}
        ]))
        .unwrap();
        let tracks: Vec<Track> = alt_rows.into_iter().filter_map(Row::track).collect();
        assert_eq!(tracks[0].artist, "A1, A2");
        assert_eq!(tracks[1].artist, "Solo");
        assert_eq!(tracks[2].artist, "Channel");
    }
    #[test]
    fn soundcloud_track_urls_validate_before_opening() {
        assert_eq!(
            soundcloud_track_url("https://soundcloud.com/fake-artist/fake-track?utm_source=test#t=10").as_deref(),
            Some("https://soundcloud.com/fake-artist/fake-track"),
        );
        assert!(soundcloud_track_url("https://on.soundcloud.com/TestCode").is_some());
        assert!(soundcloud_track_url("https://soundcloud.com/fake-artist/sets/mock-set").is_none());
        assert!(soundcloud_track_url("https://soundcloud.com.example.org/fake-artist/fake-track").is_none());
        assert!(soundcloud_track_url("https://example@soundcloud.com/fake-artist/fake-track").is_none());
        assert!(is_soundcloud_url("http://soundcloud.com/fake-artist/fake-track"));
        assert!(soundcloud_track_url("http://soundcloud.com/fake-artist/fake-track").is_none());
    }

    #[test]
    fn soundcloud_metadata_reads_numeric_duration_and_deduplicates_permalink() {
        let rows = serde_json::json!([
            {"url": "https://soundcloud.com/fake-artist/track?utm_source=test", "title": "Mock track", "artist": "Mock artist", "duration": 83.9, "thumbUrl": "https://i1.sndcdn.com/artworks-fixture.jpg"},
            {"url": "https://soundcloud.com/fake-artist/track", "title": "Duplicate"},
            {"url": "https://example.org/fake-artist/track", "title": "Different service"},
            null
        ]);
        let tracks = parse_soundcloud_search(rows).unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].title, "Mock track");
        assert_eq!(tracks[0].artist, "Mock artist");
        assert_eq!(tracks[0].duration.as_deref(), Some("1:23"));
        assert_eq!(tracks[0].artwork.as_deref(), Some("https://i1.sndcdn.com/artworks-fixture.jpg"));
        assert!(soundcloud_search_artwork("https://sndcdn.com.example.test/artwork.jpg".into()).is_none());
        let resolved: Reply = serde_json::from_value(serde_json::json!({
            "status": "ok", "title": "Mock track", "artist": "Mock artist", "duration": 91
        })).unwrap();
        assert_eq!(resolved.duration.as_deref(), Some("1:31"));
    }
}

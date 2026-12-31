use std::collections::HashMap;
use std::env;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::{Deserialize, Serialize};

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

const MAX_FRAME: usize = 16 * 1024 * 1024;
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
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CommentsPage {
    pub description: Option<String>,
    pub comments: Vec<CommentItem>,
    pub continuation: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize)]
pub struct ElectronSyncAuth {
    #[serde(default)]
    pub youtube: bool,
    #[serde(default)]
    pub soundcloud: bool,
    #[serde(default)]
    pub yandex: bool,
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
    pub auth: ElectronSyncAuth,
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

#[derive(Serialize)]
#[serde(tag = "command")]
enum Operation {
    #[serde(rename = "search")]
    Search { query: String },
    #[serde(rename = "search_alternatives")]
    SoundCloudSearch { query: String, limit: u8 },
    #[serde(rename = "search_soundcloud_extra")]
    SoundCloudSearchExtra { query: String, #[serde(rename = "nativeEnvelope")] native_envelope: bool },
    #[serde(rename = "get_soundcloud_artist")]
    SoundCloudArtist { url: String },
    #[serde(rename = "get_soundcloud_album")]
    SoundCloudAlbum { url: String },
    #[serde(rename = "get_soundcloud_playlist")]
    SoundCloudPlaylist {
        url: String,
        #[serde(rename = "includeUnavailable")]
        include_unavailable: bool,
    },
    #[serde(rename = "resolve_sc_track")]
    SoundCloudTrack {
        url: String,
        #[serde(rename = "includeEntity")]
        include_entity: bool,
    },
    #[serde(rename = "get_search_suggestions")]
    Suggestions { query: String },
    #[serde(rename = "search_more")]
    SearchMore { query: String, offset: usize, filter: SearchFilter },
    #[serde(rename = "get_album")]
    Album { #[serde(rename = "albumId")] id: String },
    #[serde(rename = "get_track_info")]
    TrackInfo { #[serde(rename = "videoId")] id: String, compact: bool },
    #[serde(rename = "get_artist")]
    Artist {
        #[serde(rename = "artistId")]
        id: String,
        #[serde(rename = "portraitOnly", skip_serializing_if = "std::ops::Not::not")]
        portrait_only: bool,
    },
    #[serde(rename = "get_artist_songs")]
    ArtistSongs {
        #[serde(rename = "browseId")]
        browse_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        params: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        continuation: Option<String>,
        #[serde(rename = "allReleases", skip_serializing_if = "std::ops::Not::not")]
        all_releases: bool,
    },
    #[serde(rename = "clear_native_streams")]
    ClearNativeStreams,
    #[serde(rename = "get_stream_url")]
    Stream {
        playback: bool,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        prefetch: bool,
        #[serde(rename = "videoId")]
        id: String,
        #[serde(rename = "skipFast", skip_serializing_if = "std::ops::Not::not")]
        skip_fast: bool,
    },
    #[serde(rename = "yandex_stream_url")]
    YandexStream {
        playback: bool,
        #[serde(rename = "yandexId")]
        id: String,
    },
    #[serde(rename = "load_auth")]
    LoadAuth,
    #[serde(rename = "check_auth")]
    CheckAuth,
    #[serde(rename = "get_user_info")]
    GetUserInfo,
    #[serde(rename = "native_logout")]
    Logout,
    #[serde(rename = "get_home_sections")]
    GetHomeSections {
        #[serde(skip_serializing_if = "Option::is_none")]
        continuation: Option<String>,
    },
    #[serde(rename = "get_explore_releases")]
    GetExploreReleases,
    #[serde(rename = "send_feedback")]
    SendHomeFeedback { token: HomeFeedbackToken },
    #[serde(rename = "yandex_auth_status")]
    YandexAuthStatus,
    #[serde(rename = "yandex_native_reload")]
    YandexReload { token: String },
    #[serde(rename = "yandex_logout")]
    YandexLogout,
    #[serde(rename = "sc_setup_profile")]
    ScSetupProfile {
        #[serde(rename = "profileDir")]
        profile_dir: PathBuf,
        #[serde(rename = "browserPath", skip_serializing_if = "Option::is_none")]
        browser_path: Option<PathBuf>,
        #[serde(rename = "windowBounds", skip_serializing_if = "Option::is_none")]
        window_bounds: Option<[i32; 4]>,
    },
    #[serde(rename = "sc_me")]
    ScMe { token: String },
    #[serde(rename = "sc_stream")]
    ScStream {
        #[serde(rename = "trackId")]
        track_id: String,
        token: String,
        playback: bool,
    },
    #[serde(rename = "sc_liked_tracks")]
    ScLikedTracks { token: String },
    #[serde(rename = "sc_liked_meta")]
    ScLikedMeta { token: String },
    #[serde(rename = "import_electron_data")]
    ImportElectronData {
        #[serde(skip_serializing_if = "Vec::is_empty")]
        local_track_ids: Vec<String>,
    },
    #[serde(rename = "yandex_new_releases")]
    YandexNewReleases,
    #[serde(rename = "yandex_new_playlists")]
    YandexNewPlaylists,
    #[serde(rename = "yandex_album_tracks")]
    YandexAlbumTracks { #[serde(rename = "albumId")] album_id: String },
    #[serde(rename = "yandex_playlist_tracks")]
    YandexPlaylistTracks { kind: String, #[serde(rename = "ownerId")] owner_id: String },
    #[serde(rename = "yandex_recommendations")]
    QueueYandexRecommendations { #[serde(rename = "yandexId")] yandex_id: String },
    #[serde(rename = "yandex_search")]
    QueueYandexSearch { query: String },
    #[serde(rename = "yandex_home_genres")]
    YandexHomeGenres,
    #[serde(rename = "yandex_genre_stations")]
    YandexGenreStations { genre: String },
    #[serde(rename = "yandex_liked_tracks")]
    YandexLikedTracks,
    #[serde(rename = "yandex_set_liked")]
    YandexSetLiked { #[serde(rename = "yandexId")] yandex_id: String, liked: bool },
    #[serde(rename = "yandex_wave_stations")]
    YandexWaveStations,
    #[serde(rename = "yandex_wave_tracks")]
    YandexWaveTracks {
        station: String,
        batches: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        queue: Option<String>,
    },
    #[serde(rename = "yandex_rotor_feedback")]
    YandexRotorFeedback {
        station: String,
        #[serde(flatten)]
        feedback: YandexFeedback,
    },
    #[serde(rename = "sc_wave_stations")]
    ScWaveStations {
        #[serde(skip_serializing_if = "Option::is_none")]
        token: Option<String>,
    },
    #[serde(rename = "sc_station_tracks")]
    ScStationTracks {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        token: Option<String>,
    },
    #[serde(rename = "get_mixed_for_you")]
    GetMixedForYou,
    #[serde(rename = "get_playlists")]
    GetPlaylists,
    #[serde(rename = "get_playlist_tracks")]
    GetPlaylistTracks {
        #[serde(rename = "playlistId")]
        playlist_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        continuation: Option<String>,
    },
    #[serde(rename = "get_library_confirmed_likes")]
    LibraryConfirmedLikes {
        #[serde(rename = "knownIds")]
        known_ids: Vec<String>,
    },
    #[serde(rename = "get_liked_songs")]
    GetLikedSongs {
        #[serde(skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
    #[serde(rename = "get_continuation")]
    GetContinuation {
        token: String,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        liked: bool,
    },
    #[serde(rename = "get_library")]
    GetLibrary {
        tab: LibraryTab,
        #[serde(skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
    #[serde(rename = "get_library")]
    GetLibraryRaw {
        tab: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
    #[serde(rename = "shuffle_library_songs")]
    ShuffleLibrarySongs,
    #[serde(rename = "create_playlist")]
    CreatePlaylist { title: String },
    #[serde(rename = "edit_playlist")]
    EditPlaylist {
        #[serde(rename = "playlistId")]
        playlist_id: String,
        title: String,
    },
    #[serde(rename = "delete_playlist")]
    DeletePlaylist {
        #[serde(rename = "playlistId")]
        playlist_id: String,
    },
    #[serde(rename = "add_playlist_items")]
    AddPlaylistItems {
        #[serde(rename = "playlistId")]
        playlist_id: String,
        #[serde(rename = "videoIds")]
        video_ids: Vec<String>,
        duplicates: bool,
    },
    #[serde(rename = "rate_song")]
    RateSong {
        #[serde(rename = "videoId")]
        video_id: String,
        status: LikeStatus,
    },
    #[serde(rename = "rate_playlist")]
    RatePlaylist {
        #[serde(rename = "playlistId")]
        playlist_id: String,
        status: LikeStatus,
    },
    #[serde(rename = "add_history_item")]
    AddHistoryItem {
        #[serde(rename = "videoId")]
        video_id: String,
    },
    #[serde(rename = "sc_recommendations")]
    RadioSoundCloudRelated {
        url: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        token: Option<String>,
    },
    #[serde(rename = "get_queue_recommendations")]
    GetQueueRecommendations {
        #[serde(rename = "videoId", skip_serializing_if = "Option::is_none")]
        video_id: Option<String>,
        #[serde(rename = "recommendationPlaylistId", skip_serializing_if = "Option::is_none")]
        recommendation_playlist_id: Option<String>,
    },
    #[serde(rename = "get_lyrics")]
    GetLyrics {
        #[serde(rename = "videoId", skip_serializing_if = "Option::is_none")]
        video_id: Option<String>,
        title: String,
        artist: String,
    },
    #[serde(rename = "get_comments")]
    GetComments {
        #[serde(rename = "videoId")]
        video_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        continuation: Option<String>,
    },
    #[serde(rename = "subscribe_artist")]
    SubscribeArtist {
        #[serde(rename = "channelId")]
        channel_id: String,
    },
    #[serde(rename = "unsubscribe_artist")]
    UnsubscribeArtist {
        #[serde(rename = "channelId")]
        channel_id: String,
    },
    #[serde(rename = "cancel")]
    Cancel,
}

#[derive(Serialize)]
struct Request {
    #[serde(rename = "callId")]
    id: u64,
    #[serde(flatten)]
    operation: Operation,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reply {
    info: Option<serde_json::Value>,
    loudness: Option<f64>,
    stream_expires: Option<u64>,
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
    soundcloud_extra: Option<RawSoundCloudExtra>,
    #[serde(rename = "count")]
    sc_liked_count: Option<serde_json::Value>,
    #[serde(rename = "headIds")]
    sc_liked_head_ids: Option<serde_json::Value>,
    complete: Option<bool>,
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
    login: Option<String>,
    username: Option<String>,
    avatar_url: Option<String>,
    #[serde(default, deserialize_with = "sync_rows::<_, _, false>")]
    history: Vec<ElectronSyncHistoryItem>,
    #[serde(default, alias = "liked_ids", deserialize_with = "sync_rows::<_, _, false>")]
    liked_ids: Vec<String>,
    #[serde(default, alias = "liked_tracks", deserialize_with = "sync_rows::<_, _, true>")]
    liked_tracks: Vec<ElectronSyncLikedTrack>,
    #[serde(default, alias = "soundcloud_likes", deserialize_with = "sync_rows::<_, _, false>")]
    soundcloud_likes: Vec<ElectronSyncSoundCloudLike>,
    #[serde(alias = "local_overrides")]
    local_overrides: Option<Vec<serde_json::Value>>,
    #[serde(alias = "local_track_metadata")]
    local_track_metadata: Option<Vec<serde_json::Value>>,
    #[serde(alias = "songs_path")]
    songs_path: Option<String>,
    auth: Option<ElectronSyncAuth>,
    sections: Option<Vec<SectionRow>>,
    playlists: Option<Vec<PlaylistRow>>,
    playlist_id: Option<String>,
    author: Option<serde_json::Value>,
    unavailable_count: Option<usize>,
    mixes: Option<Vec<MixRow>>,
    stations: Option<Vec<StationRow>>,
    batch_id: Option<String>,
    plain_lyrics: Option<String>,
    synced_lyrics: Option<String>,
    comments: Option<Vec<CommentRow>>,
    source: Option<String>,
    instrumental: Option<bool>,
}

// В импорте тысячи записей. Держим промежуточный JSON только одной строки.
// Только у карточек лайков контракт разрешает пропустить поврежденную строку.
fn sync_rows<'de, D, T, const SKIP_BAD: bool>(de: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};
    struct Rows<T, const SKIP: bool>(std::marker::PhantomData<T>);

    impl<'de, T: serde::de::DeserializeOwned, const SKIP: bool> Visitor<'de> for Rows<T, SKIP> {
        type Value = Vec<T>;

        fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
            out.write_str("an optional list of imported records")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut rows = Vec::new();
            while let Some(row) = seq.next_element::<serde_json::Value>()? {
                match serde_json::from_value(row) {
                    Ok(item) => rows.push(item),
                    Err(_) if SKIP => continue,
                    Err(_) => {
                        while seq.next_element::<IgnoredAny>()?.is_some() {}
                        return Ok(Vec::new());
                    }
                }
            }
            Ok(rows)
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Vec<T>, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(Vec::new())
        }
        fn visit_unit<E>(self) -> Result<Vec<T>, E> { Ok(Vec::new()) }
        fn visit_str<E>(self, _: &str) -> Result<Vec<T>, E> { Ok(Vec::new()) }
        fn visit_bool<E>(self, _: bool) -> Result<Vec<T>, E> { Ok(Vec::new()) }
        fn visit_i64<E>(self, _: i64) -> Result<Vec<T>, E> { Ok(Vec::new()) }
        fn visit_u64<E>(self, _: u64) -> Result<Vec<T>, E> { Ok(Vec::new()) }
        fn visit_f64<E>(self, _: f64) -> Result<Vec<T>, E> { Ok(Vec::new()) }
    }

    de.deserialize_any(Rows::<T, SKIP_BAD>(std::marker::PhantomData))
}

#[test]
fn sync_rows_preserve_field_errors_and_read_the_following_fields() {
    let reply: Reply = serde_json::from_str(r#"{
        "history":[{"id":"a"},false,{"id":"b"}],
        "likedIds":["a",null,"b"],
        "likedTracks":[{"id":"a"},{"id":1},{"id":"b"}],
        "soundcloudLikes":{"invalid":[1,2]},
        "auth":{"youtube":true}
    }"#).unwrap();
    let sync = reply.into_electron_sync();
    assert!(sync.history.is_empty() && sync.liked_ids.is_empty() && sync.soundcloud_likes.is_empty());
    assert_eq!(sync.liked_tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    assert!(sync.auth.youtube);
    let missing: Reply = serde_json::from_str(
        r#"{"history":null,"liked_ids":false,"liked_tracks":2,"soundcloud_likes":"no"}"#
    ).unwrap();
    assert_eq!(missing.into_electron_sync(), ElectronSyncData::default());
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

    fn into_lyrics(self) -> LyricsData {
        let instrumental = self.instrumental.unwrap_or(false);
        let source = required(self.source);
        if let Some(synced) = self.synced_lyrics.as_deref().filter(|s| !s.trim().is_empty()) {
            let lines = parse_lrc_lines(synced);
            let is_synced = lines.iter().any(|l| l.time_ms.is_some());
            if !lines.is_empty() {
                return LyricsData { lines, synced: is_synced, source, instrumental };
            }
        }
        let lines = self.plain_lyrics.as_deref()
            .map(|text| {
                text.lines()
                    .map(|line| LyricLine { time_ms: None, text: line.trim_end().to_owned() })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        LyricsData { lines, synced: false, source, instrumental }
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

    fn into_electron_sync(self) -> ElectronSyncData {
        ElectronSyncData {
            history: self.history,
            liked_ids: self.liked_ids,
            liked_tracks: self.liked_tracks,
            soundcloud_likes: self.soundcloud_likes,
            local_overrides: self.local_overrides.unwrap_or_default().into_iter()
                .filter_map(|row| serde_json::from_value(row).ok()).collect(),
            local_track_metadata: self.local_track_metadata.unwrap_or_default().into_iter().take(1024)
                .filter_map(|row| serde_json::from_value(row).ok()).collect(),
            songs_path: required(self.songs_path),
            auth: self.auth.unwrap_or_default(),
        }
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

#[derive(Deserialize)]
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

#[derive(Deserialize)]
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

#[derive(Deserialize)]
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


/// A single cancellable RPC. Clones refer to the same call, never to a new backend request.
#[derive(Clone, Default)]
pub struct CatalogCall {
    home: bool,
    state: Arc<Mutex<CallState>>,
}

#[derive(Default)]
struct CallState {
    cancelled: bool,
    active: Option<ActiveCall>,
}

struct ActiveCall {
    id: u64,
    replies: Arc<Mutex<Replies>>,
    requests: mpsc::Sender<Request>,
}

pub const CANCELLED: &str = "Catalog request cancelled";

impl CatalogCall {
    pub fn new() -> Self { Self::default() }

    pub(crate) fn for_home() -> Self {
        Self { home: true, ..Self::default() }
    }

    // Слот воспроизведения освобождается по ответу обработчика, а не при отправке отмены.
    pub(crate) fn cancel_playback(&self) {
        let mut state = lock(&self.state);
        if state.cancelled { return; }
        state.cancelled = true;
        if let Some(active) = &state.active {
            let _ = active.requests.send(Request { id: active.id, operation: Operation::Cancel });
        }
    }

    /// Sends the backend's fire-and-forget `cancel` command with this call's original `callId`.
    pub fn cancel(&self) {
        let active = {
            let mut state = lock(&self.state);
            state.cancelled = true;
            state.active.take()
        };
        if let Some(active) = active { cancel(active); }
    }
}

fn cancel(active: ActiveCall) {
    if let Some(caller) = lock(&active.replies).remove(active.id) {
        let _ = caller.send(Err(CANCELLED.into()));
    }
    // There is deliberately no reply waiter for cancel: the backend emits none.
    let _ = active.requests.send(Request { id: active.id, operation: Operation::Cancel });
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
        let reply = rpc(Operation::TrackInfo { id: id.clone(), compact: true }, Duration::from_secs(20), &call)?;
        return youtube_link_results(&id, reply.info.unwrap_or_default());
    }
    let value = rpc(Operation::Search { query }, Duration::from_secs(45), &call)?.results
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
    let reply = rpc(
        Operation::SoundCloudSearchExtra { query, native_envelope: true },
        Duration::from_secs(120),
        &call,
    )?;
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
    let reply = rpc(Operation::SoundCloudSearch { query, limit: 5 }, Duration::from_secs(120), &call)?;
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
    let reply = rpc(
        Operation::SoundCloudTrack { url: url.clone(), include_entity: true },
        Duration::from_secs(120),
        &call,
    )?;
    soundcloud_link_reply(url, reply)
}

/// Runs `get_search_suggestions` on the same correlated JSONL session as search.
pub fn get_search_suggestions(query: String, call: CatalogCall) -> Result<Vec<String>, String> {
    if !validate_query(&query)? { return Ok(Vec::new()); }
    rpc(Operation::Suggestions { query }, Duration::from_secs(30), &call)?.suggestions
        .ok_or_else(|| "Invalid catalog response: missing search suggestions".into())
}

/// Runs `search_more`; the filter determines both its wire value and page item type.
pub fn search_more(query: String, offset: usize, filter: SearchFilter, call: CatalogCall)
    -> Result<SearchPage, String> {
    if !validate_query(&query)? { return Ok(SearchPage::empty(filter)); }
    let items = rpc(Operation::SearchMore { query, offset, filter }, Duration::from_secs(45), &call)?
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
    rpc(Operation::Album { id: album_id }, Duration::from_secs(45), &call)?.into_album()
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
    let reply = rpc(Operation::TrackInfo { id: video_id.clone(), compact: true }, Duration::from_secs(20), &call)?;
    Ok(reply.info.and_then(|info| serde_json::from_value::<TrackInfo>(info).ok())
        .and_then(|info| info.video_details)
        .and_then(|details| track_info_credit(details, &video_id, &name)))
}

/// Loads either an official artist profile or a creator channel profile.
pub fn get_artist(artist_id: String, portrait_only: bool, call: CatalogCall) -> Result<ArtistProfile, String> {
    if artist_id.trim().is_empty() { return Err("Missing artist ID".into()); }
    rpc(Operation::Artist { id: artist_id, portrait_only }, Duration::from_secs(45), &call)?.into_artist()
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
    let operation = Operation::ArtistSongs {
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

/// Reloads auth credentials on the backend side.
pub fn load_auth(call: CatalogCall) -> Result<bool, String> {
    let reply = rpc(Operation::LoadAuth, Duration::from_secs(15), &call)?;
    Ok(reply.authenticated.unwrap_or(false))
}

/// Checks whether the backend currently holds a valid authenticated session.
pub fn check_auth(call: CatalogCall) -> Result<bool, String> {
    let reply = rpc(Operation::CheckAuth, Duration::from_secs(15), &call)?;
    Ok(reply.authenticated.unwrap_or(false))
}

/// Fetches the current account's display name and avatar URL.
pub fn get_user_info(call: CatalogCall) -> Result<UserInfo, String> {
    let reply = rpc(Operation::GetUserInfo, Duration::from_secs(30), &call)?;
    Ok(UserInfo {
        channel_id: reply.channel_id.filter(|id| youtube_channel_id(id)),
        name: required(reply.name).unwrap_or_else(|| "Account".into()),
        thumb_url: optional_artwork(reply.thumb_url),
    })
}

/// Signs out of the Rust client's Python session.
pub fn logout(call: CatalogCall) -> Result<(), String> {
    let _ = rpc(Operation::Logout, Duration::from_secs(15), &call)?;
    Ok(())
}

/// Fetches paginated home feed sections.
pub fn get_home_sections(continuation: Option<String>, call: CatalogCall) -> Result<HomePage, String> {
    let reply = rpc(Operation::GetHomeSections { continuation }, Duration::from_secs(45), &call)?;
    Ok(reply.into_home_page())
}

pub fn send_home_feedback(token: HomeFeedbackToken, call: CatalogCall) -> bool {
    rpc(Operation::SendHomeFeedback { token }, Duration::from_secs(20), &call)
        .is_ok_and(Reply::home_feedback_confirmed)
}

/// Fetches new release sections from YouTube Music Explore.
pub fn get_explore_releases(call: CatalogCall) -> Result<HomePage, String> {
    let reply = rpc(Operation::GetExploreReleases, Duration::from_secs(45), &call)?;
    Ok(release_page(reply))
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

/// Checks whether Yandex Music is connected on the backend.
pub fn yandex_enabled(call: CatalogCall) -> Result<bool, String> {
    let reply = rpc(Operation::YandexAuthStatus, Duration::from_secs(15), &call)?;
    Ok(reply.connected.unwrap_or(false))
}

/// Checks Yandex Music connection status and account login name.
pub fn yandex_auth_status(call: CatalogCall) -> Result<ServiceAuthStatus, String> {
    let reply = rpc(Operation::YandexAuthStatus, Duration::from_secs(15), &call)?;
    Ok(yandex_status(reply))
}

/// Disconnects Yandex Music in the Rust profile.
pub fn yandex_logout(call: CatalogCall) -> Result<(), String> {
    let _ = rpc(Operation::YandexLogout, Duration::from_secs(15), &call)?;
    Ok(())
}

pub fn yandex_reload(token: String, call: CatalogCall) -> Result<ServiceAuthStatus, String> {
    let reply = rpc(Operation::YandexReload { token }, Duration::from_secs(15), &call)?;
    Ok(yandex_status(reply))
}

fn yandex_status(reply: Reply) -> ServiceAuthStatus {
    ServiceAuthStatus {
        account_id: reply.id.filter(|id| yandex_numeric_id(id).is_some()),
        connected: reply.connected.unwrap_or(false),
        username: required(reply.login),
        avatar_url: None,
    }
}

pub fn sc_browser_login(browser_path: Option<PathBuf>, window_bounds: Option<[i32; 4]>, call: &CatalogCall) -> Result<crate::sc_auth::Session, crate::sc_auth::SignInIssue> {
    use crate::sc_auth::SignInIssue;
    // Только отдельный профиль для явного входа. Профили обычного браузера и Electron не используются.
    let profile = tempfile::Builder::new().prefix("goymusic-sc-").tempdir()
        .map_err(|_| SignInIssue::Browser)?;
    let request = Operation::ScSetupProfile {
        profile_dir: profile.path().join("browser"),
        browser_path,
        window_bounds,
    };
    let reply = isolated_rpc(profile, request, Duration::from_secs(660), call)
        .map_err(|error| if error == CANCELLED { SignInIssue::Closed } else { SignInIssue::from_browser(&error) })?;
    crate::sc_auth::Session::new(reply.token.ok_or(SignInIssue::Closed)?, reply.refresh_token)
        .map_err(|_| SignInIssue::Invalid)
}

/// Validates a SoundCloud OAuth token against `/me` and returns account status.
pub fn sc_me(token: String, call: CatalogCall) -> Result<ServiceAuthStatus, String> {
    if token.trim().is_empty() {
        return Ok(ServiceAuthStatus::default());
    }
    let reply = rpc(Operation::ScMe { token }, Duration::from_secs(20), &call)?;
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
    let reply = rpc(
        Operation::ScStream { track_id, token: token.to_owned(), playback: true },
        Duration::from_secs(30),
        call,
    ).map_err(|error| match error.as_str() {
        "HTTP 403" => "SoundCloud declined access. Check the connected account.".into(),
        "HTTP 429" => "SoundCloud rate limit reached. Try again later.".into(),
        _ => error,
    })?;
    let url = crate::sc_likes::checked_stream_url(reply.url.as_deref().unwrap_or_default())?;
    let mut source = crate::stream_cache::ResolvedStream::new(url, None);
    source.expires = reply.stream_expires;
    Ok(source)
}

pub fn sc_liked_tracks(token: String, call: CatalogCall) -> Result<(Vec<serde_json::Value>, bool), String> {
    let response = rpc(Operation::ScLikedTracks { token }, Duration::from_secs(90), &call)
        .map_err(sc_liked_rpc_error)?;
    if response.status.as_deref() != Some("ok") {
        return Err("SoundCloud did not confirm the likes list".into());
    }
    match response.results {
        Some(serde_json::Value::Array(rows)) => {
            let complete = response.complete.unwrap_or(rows.len() < 1_000);
            Ok((rows, complete))
        }
        _ => Err("Invalid SoundCloud likes response".into()),
    }
}

pub fn sc_liked_meta(token: String, call: CatalogCall) -> Result<(usize, Vec<String>), String> {
    let response = rpc(Operation::ScLikedMeta { token }, Duration::from_secs(30), &call)
        .map_err(sc_liked_rpc_error)?;
    if let (Some("ok"), Some(count), Some(head_ids)) =
        (response.status.as_deref(), response.sc_liked_count, response.sc_liked_head_ids)
    {
        if let (Some(count), Ok(head_ids)) = (
            count.as_u64().and_then(|value| usize::try_from(value).ok()),
            serde_json::from_value(head_ids),
        ) {
            return Ok((count, head_ids));
        }
    }
    Err("Invalid SoundCloud likes summary".into())
}

fn sc_liked_rpc_error(error: String) -> &'static str {
    match error.as_str() {
        crate::sc_auth::UNAUTHORIZED => crate::sc_auth::UNAUTHORIZED,
        "HTTP 403" => crate::sc_likes::LEGACY_ACCESS_DENIED,
        _ => "Could not load SoundCloud likes with the connected session",
    }
}

/// Imports non-secret history, liked IDs/metadata, songs path, and auth booleans from Electron.
pub fn import_electron_data(local_track_ids: Vec<String>, call: CatalogCall) -> Result<ElectronSyncData, String> {
    // Не блокируем общий интерпретатор разбором LevelDB и освобождаем его временные объекты при выходе.
    static IMPORT: Mutex<()> = Mutex::new(());
    let _guard = lock(&IMPORT);
    let scratch = tempfile::Builder::new().prefix("goymusic-import-").tempdir()
        .map_err(|_| "Cannot prepare Electron import folder".to_owned())?;
    let reply = isolated_rpc(scratch, Operation::ImportElectronData { local_track_ids }, Duration::from_secs(60), &call)?;
    Ok(reply.into_electron_sync())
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

fn yandex_collection_operation(item: &HomeItem) -> Result<Operation, String> {
    if !item.is_yandex() {
        return Err("Not a Yandex Music collection".into());
    }
    let id = yandex_numeric_id(&item.id).ok_or("Invalid Yandex Music collection ID")?;
    match item.item_type.as_str() {
        "album" | "single" | "ep" => Ok(Operation::YandexAlbumTracks { album_id: id.into() }),
        "playlist" => {
            let owner_id = item.playlist_id.as_deref().and_then(yandex_numeric_id)
                .ok_or("Missing or invalid Yandex Music playlist owner")?;
            Ok(Operation::YandexPlaylistTracks { kind: id.into(), owner_id: owner_id.into() })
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
    Ok(rows.into_iter().filter_map(|row|
        serde_json::from_value::<YandexCollectionTrack>(row).ok()?.into_entity_track()
    ).collect())
}

#[derive(Clone, Debug)]
pub(crate) struct YandexLikes {
    pub account_id: Option<String>,
    pub complete: bool,
    pub tracks: Vec<EntityTrack>,
}

pub(crate) fn yandex_liked_tracks(call: CatalogCall) -> Result<YandexLikes, String> {
    let reply = rpc(Operation::YandexLikedTracks, Duration::from_secs(45), &call)?;
    let count = reply.results.as_ref().and_then(serde_json::Value::as_array).map(Vec::len);
    let tracks = yandex_collection_tracks(reply.results)?;
    Ok(YandexLikes {
        account_id: reply.id.filter(|id| yandex_numeric_id(id).is_some()),
        complete: reply.complete == Some(true) && count == Some(tracks.len()),
        tracks,
    })
}

pub(crate) fn yandex_set_liked(yandex_id: String, liked: bool, call: CatalogCall) -> Result<(), String> {
    let reply = rpc(Operation::YandexSetLiked { yandex_id, liked }, Duration::from_secs(15), &call)?;
    if reply.liked == Some(liked) { Ok(()) } else { Err("Invalid Yandex Music rating response".into()) }
}

#[derive(Clone, Debug)]
pub(crate) struct YandexWaveBatch {
    pub tracks: Vec<EntityTrack>,
    pub id: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct YandexFeedback {
    #[serde(rename = "type")]
    pub event: YandexFeedbackKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub yandex_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub played: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum YandexFeedbackKind { RadioStarted, TrackStarted, TrackFinished, Skip }

pub(crate) fn yandex_wave_tracks(station: String, queue: Option<String>, call: CatalogCall) -> Result<YandexWaveBatch, String> {
    let reply = rpc(Operation::YandexWaveTracks { station, batches: 1, queue }, Duration::from_secs(20), &call)?;
    Ok(YandexWaveBatch { tracks: yandex_collection_tracks(reply.results)?, id: required(reply.batch_id) })
}

pub(crate) fn yandex_rotor_feedback(station: String, feedback: YandexFeedback, call: CatalogCall) {
    let _ = rpc(Operation::YandexRotorFeedback { station, feedback }, Duration::from_secs(8), &call);
}

pub(crate) fn queue_yandex_recommendations(id: &str, call: CatalogCall) -> Result<Vec<EntityTrack>, String> {
    let id = yandex_numeric_id(id).ok_or("Invalid Yandex Music track ID")?;
    let reply = rpc(Operation::QueueYandexRecommendations { yandex_id: id.into() }, Duration::from_secs(20), &call)?;
    yandex_collection_tracks(reply.results)
}

pub(crate) fn queue_yandex_search(query: &str, call: CatalogCall) -> Result<Vec<EntityTrack>, String> {
    if !validate_query(query)? { return Ok(Vec::new()); }
    let reply = rpc(Operation::QueueYandexSearch { query: query.into() }, Duration::from_secs(20), &call)?;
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
    let operation = yandex_collection_operation(item)?;
    let reply = rpc(operation, Duration::from_secs(60), &call)?;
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
    assert_eq!(
        serde_json::to_value(yandex_collection_operation(&playlist).unwrap()).unwrap(),
        serde_json::json!({"command":"yandex_playlist_tracks","kind":"13","ownerId":"42"}),
    );
    let mut missing_owner = playlist;
    missing_owner.playlist_id = None;
    assert!(yandex_collection_operation(&missing_owner).is_err());
    let rows = serde_json::json!([{"albumId":"17","title":"Release"}]);
    let single = parse_yandex_home_items(Some(rows), "single").pop().unwrap();
    assert_eq!(
        serde_json::to_value(yandex_collection_operation(&single).unwrap()).unwrap(),
        serde_json::json!({"command":"yandex_album_tracks","albumId":"17"}),
    );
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
    if let Ok(reply) = rpc(Operation::YandexNewReleases, Duration::from_secs(30), &call) {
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
    if let Ok(reply) = rpc(Operation::YandexNewPlaylists, Duration::from_secs(30), &call) {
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
    if let Ok(reply) = rpc(Operation::YandexHomeGenres, Duration::from_secs(30), &call) {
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
            let reply = rpc(Operation::YandexWaveStations, Duration::from_secs(30), &call)?;
            Ok(reply.stations.unwrap_or_default().into_iter().filter_map(yandex_station).collect())
        }
        "soundcloud" | "sc" => soundcloud_wave_stations(None, call),
        _ => {
            let reply = rpc(Operation::GetMixedForYou, Duration::from_secs(30), &call)?;
            Ok(reply.mixes.unwrap_or_default().into_iter().filter_map(|m| {
                Some(WaveStation {
                    id: required(m.playlist_id)?,
                    title: required(m.title)?,
                    thumb_url: optional_artwork(m.thumb_url),
                    source: "youtube".into(),
                })
            }).collect())
        }
    }
}

fn yandex_station(row: StationRow) -> Option<WaveStation> {
    Some(WaveStation { id: required(row.id)?, title: required(row.title)?,
        thumb_url: optional_artwork(row.thumb_url), source: "yandex".into() })
}

pub(crate) fn yandex_genre_stations(genre: String, call: CatalogCall) -> Result<Vec<WaveStation>, String> {
    let reply = rpc(Operation::YandexGenreStations { genre }, Duration::from_secs(30), &call)?;
    let Some(serde_json::Value::Array(rows)) = reply.results else {
        return Err("Invalid Yandex Music genre stations response".into());
    };
    Ok(rows.into_iter().filter_map(|row| yandex_station(serde_json::from_value(row).ok()?)).collect())
}

/// Fetches the user's library playlists.
pub fn get_playlists(call: CatalogCall) -> Result<Vec<Playlist>, String> {
    let reply = rpc(Operation::GetPlaylists, Duration::from_secs(45), &call)?;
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
    let is_liked = matches!(playlist_id.as_str(), "LM" | "VLLM");
    let operation = match (continuation, playlist_id.starts_with("MPLA")) {
        (Some(token), false) => Operation::GetContinuation { token, liked: is_liked },
        (cont, _) => Operation::GetPlaylistTracks { playlist_id: playlist_id.clone(), limit, continuation: cont },
    };
    let reply = rpc(operation, Duration::from_secs(60), &call)?;
    reply.into_playlist_page(playlist_id, if is_liked { "Liked Music" } else { "Playlist" })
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

pub(crate) fn library_confirmed_likes(known_ids: Vec<String>) -> Result<Vec<EntityTrack>, String> {
    let reply = rpc(Operation::LibraryConfirmedLikes { known_ids }, Duration::from_secs(90), &CatalogCall::new())?;
    let page = reply.into_playlist_page("LM".into(), "Liked Music")?;
    Ok(page.tracks.into_iter().filter(|row| youtube_video_id(&row.track.id)
        && row.like_status.as_deref() == Some("LIKE")).collect())
}

pub(crate) fn get_liked_songs_counted(
    limit: Option<usize>,
    continuation: Option<String>,
    call: CatalogCall,
) -> Result<LikedPageRead, String> {
    let operation = match continuation {
        Some(token) => Operation::GetContinuation { token, liked: true },
        None => Operation::GetLikedSongs { limit },
    };
    let reply = rpc(operation, Duration::from_secs(60), &call)?;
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

/// Fetches library items for the specified tab.
pub fn get_library(tab: LibraryTab, limit: Option<usize>, call: CatalogCall) -> Result<Vec<HomeItem>, String> {
    let reply = rpc(Operation::GetLibrary { tab, limit }, Duration::from_secs(45), &call)?;
    Ok(reply.items.unwrap_or_default().into_iter().filter_map(parse_library_item).collect())
}

/// Fetches subscribed artists from the library via `get_library(tab="subscriptions")`.
pub fn get_library_subscriptions(limit: Option<usize>, call: CatalogCall) -> Result<Vec<HomeItem>, String> {
    let reply = rpc(
        Operation::GetLibraryRaw { tab: "subscriptions", limit },
        Duration::from_secs(45),
        &call,
    )?;
    Ok(reply.items.unwrap_or_default().into_iter().filter_map(parse_library_item).collect())
}

/// Fetches saved songs from the library via `get_library(tab="songs")`.
pub fn get_library_songs(limit: Option<usize>, call: CatalogCall) -> Result<Vec<EntityTrack>, String> {
    let reply = rpc(
        Operation::GetLibraryRaw { tab: "songs", limit },
        Duration::from_secs(45),
        &call,
    )?;
    Ok(reply.items.unwrap_or_default().into_iter().filter_map(Row::entity_track).collect())
}

pub fn shuffle_library_songs(call: CatalogCall) -> Result<Vec<EntityTrack>, String> {
    let reply = rpc(Operation::ShuffleLibrarySongs, Duration::from_secs(45), &call)?;
    Ok(shuffled_library_tracks(reply))
}

fn shuffled_library_tracks(reply: Reply) -> Vec<EntityTrack> {
    reply.tracks.unwrap_or_default().into_iter().filter_map(Row::entity_track).collect()
}

/// Creates a private playlist and returns its new ID.
pub fn create_playlist(title: String, call: CatalogCall) -> Result<String, String> {
    if title.trim().is_empty() { return Err("Playlist title is empty".into()); }
    let reply = rpc(Operation::CreatePlaylist { title }, Duration::from_secs(30), &call)?;
    required(reply.playlist_id).ok_or_else(|| "Invalid catalog response: missing playlist ID".into())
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
    rpc(Operation::EditPlaylist { playlist_id, title }, Duration::from_secs(30), &call)?;
    Ok(())
}

/// Deletes a user-owned playlist.
pub fn delete_playlist(playlist_id: String, call: CatalogCall) -> Result<(), String> {
    if playlist_id.trim().is_empty() { return Err("Missing playlist ID".into()); }
    let _ = rpc(Operation::DeletePlaylist { playlist_id }, Duration::from_secs(30), &call)?;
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
        Operation::AddPlaylistItems {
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
    let _ = rpc(Operation::RateSong { video_id, status }, Duration::from_secs(30), &call)?;
    Ok(())
}

/// Rates an album or playlist (`LIKE` or `INDIFFERENT`).
pub fn rate_playlist(playlist_id: String, status: LikeStatus, call: CatalogCall) -> Result<(), String> {
    if playlist_id.trim().is_empty() { return Err("Missing playlist ID".into()); }
    let _ = rpc(Operation::RatePlaylist { playlist_id, status }, Duration::from_secs(30), &call)?;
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
    if video_id.trim().is_empty() { return Err("Missing video ID".into()); }
    let _ = rpc(Operation::AddHistoryItem { video_id }, Duration::from_secs(30), &call)?;
    Ok(())
}

/// Fetches radio/autoplay queue recommendations for a seed video or playlist.
/// Note: the Python `get_queue_recommendations` command currently queries YouTube Music only;
/// `sources` is kept in the signature for future multi-source blending.
pub fn get_queue_recommendations(
    video_id: Option<String>,
    playlist_id: Option<String>,
    _sources: Option<Vec<String>>,
    call: CatalogCall,
) -> Result<Vec<EntityTrack>, String> {
    if video_id.as_deref().is_none_or(|s| s.trim().is_empty())
        && playlist_id.as_deref().is_none_or(|s| s.trim().is_empty()) {
        return Ok(Vec::new());
    }
    let reply = rpc(
        Operation::GetQueueRecommendations { video_id, recommendation_playlist_id: playlist_id },
        Duration::from_secs(45),
        &call,
    )?;
    Ok(reply.tracks.unwrap_or_default().into_iter().filter_map(Row::entity_track).collect())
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
    let reply = rpc(Operation::SoundCloudArtist { url: url.clone() }, Duration::from_secs(60), &call)?;
    soundcloud_artist_reply(url, reply)
}

fn soundcloud_album_reply(url: String, reply: Reply) -> Result<AlbumDetail, String> {
    let title = required(reply.title).ok_or("SoundCloud album not found")?;
    let mut tracks = soundcloud_result_tracks(reply.results)?;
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
    let reply = rpc(Operation::SoundCloudAlbum { url: url.clone() }, Duration::from_secs(120), &call)?;
    soundcloud_album_reply(url, reply)
}

fn soundcloud_playlist_reply(url: String, reply: Reply) -> Result<PlaylistPage, String> {
    let title = required(reply.title).ok_or("SoundCloud playlist not found")?;
    let rows = reply.tracks.unwrap_or_default();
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
            item.playlist_id = Some(url.clone());
            item.is_available = Some(available);
            tracks.push(item);
        }
    }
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
    let reply = rpc(Operation::SoundCloudPlaylist { url: url.clone(), include_unavailable: true }, Duration::from_secs(45), &call)?;
    soundcloud_playlist_reply(url, reply)
}

pub fn radio_soundcloud_search(query: String, limit: u8, call: CatalogCall) -> Result<Vec<EntityTrack>, String> {
    if !validate_query(&query)? { return Ok(Vec::new()); }
    let reply = rpc(Operation::SoundCloudSearch { query, limit }, Duration::from_secs(20), &call)?;
    radio_soundcloud_rows(reply)
}

fn soundcloud_wave_request(
    token: Option<String>,
    call: &CatalogCall,
    operation: impl Fn(Option<String>) -> Operation,
) -> Result<Reply, String> {
    let request = |token| rpc(operation(token), Duration::from_secs(30), call);
    sc_optional_request(token, request)
}

fn sc_optional_request<T>(
    token: Option<String>,
    request: impl Fn(Option<String>) -> Result<T, String>,
) -> Result<T, String> {
    let Some(token) = token else { return request(None); };
    match crate::sc_auth::with_session(&token, |token| request(Some(token.to_owned()))) {
        Err(error) if error == crate::sc_auth::UNAUTHORIZED => request(None),
        result => result,
    }
}

pub fn soundcloud_wave_stations(token: Option<String>, call: CatalogCall) -> Result<Vec<WaveStation>, String> {
    let reply = soundcloud_wave_request(token, &call, |token| Operation::ScWaveStations { token })?;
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
    let reply = soundcloud_wave_request(token, &call, |token| {
        Operation::ScStationTracks { id: id.clone(), token }
    })?;
    radio_soundcloud_rows(reply)
}

pub fn radio_soundcloud_related(
    url: String,
    token: Option<String>,
    call: CatalogCall,
) -> Result<Vec<EntityTrack>, String> {
    let url = soundcloud_track_url(&url).ok_or("Invalid SoundCloud track URL")?;
    let request = |token| {
        rpc(Operation::RadioSoundCloudRelated { url: url.clone(), token }, Duration::from_secs(20), &call)
    };
    radio_soundcloud_rows(sc_optional_request(token, request)?)
}

/// Fetches synced or plain lyrics from the Python backend providers.
pub fn get_lyrics(
    track_id: Option<String>,
    title: String,
    artist: String,
    call: CatalogCall,
) -> Result<LyricsData, String> {
    if title.trim().is_empty() { return Err("Missing track title".into()); }
    let reply = rpc(
        Operation::GetLyrics { video_id: track_id, title, artist },
        Duration::from_secs(30),
        &call,
    )?;
    Ok(reply.into_lyrics())
}

/// Subscribes or unsubscribes an artist channel by `channelId`.
pub fn subscribe_artist(
    channel_id: String,
    subscribe: bool,
    call: CatalogCall,
) -> Result<(), String> {
    if channel_id.trim().is_empty() { return Err("Missing channel ID".into()); }
    let op = if subscribe {
        Operation::SubscribeArtist { channel_id }
    } else {
        Operation::UnsubscribeArtist { channel_id }
    };
    let _ = rpc(op, Duration::from_secs(30), &call)?;
    Ok(())
}

/// Fetches comments and optional video description for a YouTube Music track.
pub fn get_comments(
    video_id: String,
    continuation: Option<String>,
    call: CatalogCall,
) -> Result<CommentsPage, String> {
    if video_id.trim().is_empty() { return Err("Missing video ID".into()); }
    let reply = rpc(
        Operation::GetComments { video_id, continuation },
        Duration::from_secs(30),
        &call,
    )?;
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

pub fn clear_native_streams() -> Result<(), String> {
    rpc(Operation::ClearNativeStreams, Duration::from_secs(8), &CatalogCall::new()).map(|_| ())
}

pub fn prefetch_youtube(id: String, call: &CatalogCall) -> Result<crate::stream_cache::ResolvedStream, String> {
    resolved_catalog_stream(rpc(
        Operation::Stream { playback: true, prefetch: true, id, skip_fast: false },
        Duration::from_secs(12),
        call,
    )?)
}

fn yandex_stream_operation(id: &str) -> Result<Operation, String> {
    let id = crate::yandex_collection::track_id(id).ok_or("Invalid Yandex Music track ID")?;
    Ok(Operation::YandexStream { id: id.into(), playback: true })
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
    let expected = serde_json::json!({"command": "yandex_stream_url", "yandexId": "123", "playback": true});
    for id in ["yandex:123", "ya:123", " YA:123 "] {
        assert_eq!(serde_json::to_value(yandex_stream_operation(id).unwrap()).unwrap(), expected);
    }
    for id in ["123", "yandex:", "yandex:album:123", "yandex:123?extra", "youtube:123"] {
        assert!(yandex_stream_operation(id).is_err());
    }
    assert_eq!(serde_json::to_value(Operation::YandexReload { token: String::new() }).unwrap(),
        serde_json::json!({"command": "yandex_native_reload", "token": ""}));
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

pub fn resolve_with_options(track: Track, skip_fast: bool, call: &CatalogCall) -> Result<crate::stream_cache::ResolvedStream, String> {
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
        return resolved_yandex_stream(rpc(yandex_stream_operation(&track.id)?, Duration::from_secs(30), call)?);
    }
    if crate::sc_likes::is_track_id(&track.id) {
        let token = crate::load_service_token("sc_token.txt").ok_or("Connect a SoundCloud account")?;
        return crate::sc_auth::with_session(&token, |access| sc_stream_source(access, &track.id, call));
    }
    resolved_catalog_stream(rpc(
        Operation::Stream { playback: true, prefetch: false, id: track.id, skip_fast },
        Duration::from_secs(30),
        call,
    )?)
}

#[cfg(test)]
fn resolve(track: Track) -> Result<String, String> {
    resolve_with_options(track, false, &CatalogCall::new()).map(|source| source.url)
}

struct Catalog {
    closed: bool,
    session: Option<Session>,
    login_session: Option<Session>,
    import_session: Option<Session>,
    http: Option<ureq::Agent>,
    next_id: u64,
}

static CATALOG: Mutex<Catalog> = Mutex::new(Catalog {
    closed: false, session: None, login_session: None, import_session: None, http: None, next_id: 1,
});

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn artwork(url: String) -> Result<Vec<u8>, String> {
    let http = {
        let mut state = lock(&CATALOG);
        if state.closed { return Err(CLOSED.into()); }
        state.http.get_or_insert_with(|| ureq::Agent::config_builder()
            .https_only(true).max_redirects(3)
            .timeout_global(Some(Duration::from_secs(12)))
            .timeout_resolve(Some(Duration::from_secs(4)))
            .timeout_connect(Some(Duration::from_secs(4)))
            .build().into()).clone()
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

// One table per child. An EOF or late reply from an old child cannot wake a caller of its replacement.
#[derive(Default)]
struct Replies {
    failed: Option<String>,
    home: Option<(u64, mpsc::Sender<RpcResult>)>,
    waiting: HashMap<u64, mpsc::Sender<RpcResult>>,
    playback: HashMap<u64, mpsc::Sender<RpcResult>>,
}

impl Replies {
    // К моменту проверки аккаунта все обычные места могут занимать рекомендации и синхронизация.
    fn register_home(&mut self, id: u64) -> Result<mpsc::Receiver<RpcResult>, String> {
        if self.home.is_some() { return Err(CATALOG_BUSY.into()); }
        let (tx, rx) = mpsc::channel();
        self.home = Some((id, tx));
        Ok(rx)
    }

    fn register(&mut self, id: u64, playback: bool) -> Result<mpsc::Receiver<RpcResult>, String> {
        let (pending, limit) = if playback {
            (&mut self.playback, crate::stream_resolve::MAX_ACTIVE)
        } else {
            (&mut self.waiting, MAX_PENDING)
        };
        if pending.len() >= limit { return Err(CATALOG_BUSY.into()); }
        let (tx, rx) = mpsc::channel();
        pending.insert(id, tx);
        Ok(rx)
    }

    fn remove(&mut self, id: u64) -> Option<mpsc::Sender<RpcResult>> {
        if self.home.as_ref().is_some_and(|(active, _)| *active == id) {
            return self.home.take().map(|(_, sender)| sender);
        }
        self.waiting.remove(&id).or_else(|| self.playback.remove(&id))
    }

    fn fail(&mut self, reason: String) {
        if self.failed.is_some() { return; }
        if let Some((_, caller)) = self.home.take() { let _ = caller.send(Err(reason.clone())); }
        for (_, caller) in self.waiting.drain().chain(self.playback.drain()) { let _ = caller.send(Err(reason.clone())); }
        self.failed = Some(reason);
    }
}

const CATALOG_EXITED: &str = "Python catalog exited; check the bundled Python runtime and dependencies";

fn read_replies(mut stdout: impl BufRead, replies: &Mutex<Replies>) -> String {
    let mut line = Vec::new();
    loop {
        if line.capacity() > 1024 * 1024 {
            line = Vec::new();
        }
        line.clear();
        let n = match (&mut stdout).take(MAX_FRAME as u64 + 1).read_until(b'\n', &mut line) {
            Ok(n) => n,
            Err(e) => return format!("Cannot read catalog output: {e}"),
        };
        if n == 0 { return CATALOG_EXITED.into(); }
        if n > MAX_FRAME { return "Catalog response exceeds size limit".into(); }
        if !line.ends_with(b"\n") { return "Incomplete catalog response".into(); }
        if !line.trim_ascii_start().starts_with(b"{") { continue; } // dependency stdout, not JSONL
        let reply: Reply = match serde_json::from_slice(&line) {
            Ok(value) => value,
            Err(e) => return format!("Invalid catalog response: {e}"),
        };
        if reply.event.is_some() { continue; }
        if let Some(id) = reply.call_id {
            if let Some(caller) = lock(replies).remove(id) { let _ = caller.send(reply.check()); }
        }
    }
}

struct Session {
    child: Child,
    #[cfg(windows)]
    job: Option<std::os::windows::io::OwnedHandle>,
    replies: Arc<Mutex<Replies>>,
    requests: Option<mpsc::Sender<Request>>,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
    _temporary_data: Option<tempfile::TempDir>,
}

fn find_repo_root(start: &std::path::Path) -> Option<PathBuf> {
    let mut dir = Some(start);
    while let Some(current) = dir {
        if current.join("python/api.py").is_file() {
            return Some(current.to_path_buf());
        }
        dir = current.parent();
    }
    None
}

fn locate_python(root: &std::path::Path) -> PathBuf {
    if let Some(explicit) = env::var_os("GOYMUSIC_PYTHON").filter(|v| !v.is_empty()) {
        return PathBuf::from(explicit);
    }
    let bundled = if cfg!(windows) {
        root.join("python/bin/python.exe")
    } else {
        root.join("python/bin/python3")
    };
    if bundled.is_file() {
        return bundled;
    }
    let venv = if cfg!(windows) {
        root.join("venv/Scripts/python.exe")
    } else {
        root.join("venv/bin/python")
    };
    if venv.is_file() {
        return venv;
    }
    if let Some(runtime_py) = crate::runtime_deps::find_python() {
        return runtime_py;
    }
    PathBuf::from("python")
}

fn resolve_user_data_dir() -> Result<PathBuf, String> {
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

impl Session {
    fn start() -> Result<Self, String> {
        Self::start_with_data(None, "api.py")
    }

    fn start_with_data(temporary_data: Option<tempfile::TempDir>, script_name: &str) -> Result<Self, String> {
        let exe = env::current_exe().map_err(|e| format!("Cannot locate Deck: {e}"))?;
        let exe_dir = exe.parent().ok_or("Cannot locate executable directory")?;
        let root = find_repo_root(exe_dir)
            .or_else(|| env::current_dir().ok().and_then(|cwd| find_repo_root(&cwd)))
            .ok_or("Missing python/api.py; run from the repository or full Deck archive")?;
        let script = root.join("python").join(script_name);
        if !script.is_file() {
            return Err(format!("Missing python/{script_name}"));
        }
        let python = locate_python(&root);
        let user_data = match &temporary_data {
            Some(data) => data.path().to_owned(),
            None => resolve_user_data_dir()?,
        };
        let mut cmd = Command::new(&python);
        cmd.args(["-I", "-B", "-u"]).arg(&script).current_dir(&user_data)
            .env("GOYMUSIC_USER_DATA", &user_data)
            .env("GOYMUSIC_STREAM_PROXY", "1")
            .env("GOYMUSIC_NATIVE_STREAM_CACHE", "1")
            .env("GOYMUSIC_LAZY_STREAM_HELPERS", "1")
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        cmd.env_remove("GOYMUSIC_NATIVE_CLIENT").env_remove("GOYMUSIC_NATIVE_YANDEX_FILE");
        if temporary_data.is_some() && script_name != "electron_sync.py" {
            cmd.env_remove("GOYMUSIC_ELECTRON_PROFILE");
        }
        if script_name == "api.py" && temporary_data.is_none() {
            let explicit_data = env::var_os("GOYMUSIC_USER_DATA").is_some_and(|v| !v.is_empty());
            cmd.env("GOYMUSIC_NATIVE_CLIENT", if explicit_data { "override" } else { "1" });
            if let Some(path) = crate::service_token_path("yandex_token.txt") {
                cmd.env("GOYMUSIC_NATIVE_YANDEX_FILE", path);
            }
        }
        if script_name == "electron_sync.py" {
            // При отмене Python может не дойти до finally. Родитель удалит копию после закрытия процесса.
            cmd.env("TMPDIR", &user_data).env("TEMP", &user_data).env("TMP", &user_data);
        }
        let ffmpeg = root.join("tools/ffmpeg.exe");
        if ffmpeg.is_file() {
            cmd.env("IMAGEIO_FFMPEG_EXE", ffmpeg);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let child = cmd.spawn().map_err(|e| format!("Cannot start Python ({}): {e}", python.display()))?;
        // Establish ownership before any fallible pipe, job or thread setup.
        let mut session = Self { child, #[cfg(windows)] job: None, replies: Arc::default(),
            requests: None, reader: None, writer: None, _temporary_data: temporary_data };
        #[cfg(windows)]
        {
            session.job = Some(child_job(&session.child)
                .map_err(|e| format!("Cannot contain Python process tree: {e}"))?);
        }
        let stdout = session.child.stdout.take().ok_or("Missing Python stdout")?;
        let stdin = session.child.stdin.take().ok_or("Missing Python stdin")?;
        let replies = Arc::clone(&session.replies);
        session.reader = Some(thread::Builder::new().name("catalog-reader".into()).spawn(move || {
            let reason = read_replies(BufReader::new(stdout), &replies);
            lock(&replies).fail(reason);
        }).map_err(|e| format!("Cannot start catalog reader: {e}"))?);
        let (tx, rx) = mpsc::channel::<Request>();
        let replies = Arc::clone(&session.replies);
        session.writer = Some(thread::Builder::new().name("catalog-writer".into()).spawn(move || {
            let mut stdin = BufWriter::new(stdin);
            for request in rx {
                let result = serde_json::to_writer(&mut stdin, &request).map_err(io::Error::other)
                    .and_then(|()| stdin.write_all(b"\n")).and_then(|()| stdin.flush());
                if let Err(e) = result { lock(&replies).fail(format!("Cannot write catalog request: {e}")); break; }
            }
        }).map_err(|e| format!("Cannot start catalog writer: {e}"))?);
        session.requests = Some(tx);
        Ok(session)
    }

    fn submit_once(&self, operation: Operation, call: &CatalogCall) -> Result<mpsc::Receiver<RpcResult>, String> {
        let mut replies = lock(&self.replies);
        if let Some(reason) = &replies.failed { return Err(reason.clone()); }
        let mut call_state = lock(&call.state);
        if call_state.cancelled { return Err(CANCELLED.into()); }
        let (sender, receiver) = mpsc::channel();
        replies.waiting.insert(1, sender);
        let requests = self.requests.as_ref().unwrap();
        call_state.active = Some(ActiveCall {
            id: 1, replies: Arc::clone(&self.replies), requests: requests.clone(),
        });
        if requests.send(Request { id: 1, operation }).is_err() {
            replies.fail("Catalog input closed".into());
        }
        Ok(receiver)
    }
}

#[cfg(windows)]
fn child_job(child: &Child) -> io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::*;
    // The unnamed job is non-inheritable. Closing the last handle (including on Deck crash)
    // ends the backend and its helpers. No operation is sent before this assignment succeeds.
    unsafe {
        let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if handle.is_null() { return Err(io::Error::last_os_error()); }
        let job = OwnedHandle::from_raw_handle(handle);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(handle, JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&limits) as u32) == 0
            || AssignProcessToJobObject(handle, child.as_raw_handle()) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        lock(&self.replies).fail(CLOSED.into());
        self.requests.take();
        #[cfg(windows)]
        drop(self.job.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(thread) = self.reader.take() { let _ = thread.join(); }
        if let Some(thread) = self.writer.take() { let _ = thread.join(); }
    }
}

fn isolated_rpc(profile: tempfile::TempDir, operation: Operation, timeout: Duration, call: &CatalogCall) -> RpcResult {
    let importing = matches!(operation, Operation::ImportElectronData { .. });
    if lock(&call.state).cancelled { return Err(CANCELLED.into()); }
    if lock(&CATALOG).closed { return Err(CLOSED.into()); }
    let script = if importing { "electron_sync.py" } else { "api.py" };
    let session = Session::start_with_data(Some(profile), script)?;
    let generation = Arc::clone(&session.replies);
    let wait = {
        let mut state = lock(&CATALOG);
        if state.closed { return Err(CLOSED.into()); }
        let slot = if importing { &mut state.import_session } else { &mut state.login_session };
        if slot.is_some() {
            return Err(if importing { "Electron import is already in progress" } else { "SoundCloud sign-in is already in progress" }.into());
        }
        let wait = session.submit_once(operation, call)?;
        *slot = Some(session);
        wait
    };
    let result = wait_for_reply(wait, &generation, timeout);
    lock(&call.state).active = None;
    let session = {
        let mut state = lock(&CATALOG);
        if importing { state.import_session.take() } else { state.login_session.take() }
    };
    drop(session);
    result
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

fn wait_for_reply(wait: mpsc::Receiver<RpcResult>, generation: &Mutex<Replies>, timeout: Duration) -> RpcResult {
    match wait.recv_timeout(timeout) {
        Ok(result) => result,
        Err(e) => {
            let reason = match e {
                mpsc::RecvTimeoutError::Disconnected => "Catalog disconnected",
                mpsc::RecvTimeoutError::Timeout => "Catalog session timed out",
            };
            lock(generation).fail(reason.into());
            Err(reason.into())
        }
    }
}

fn wait_for_playback_reply(wait: mpsc::Receiver<RpcResult>, call: &CatalogCall, timeout: Duration) -> RpcResult {
    match wait.recv_timeout(timeout) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Disconnected) => Err("Catalog disconnected".into()),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            // Задержка одного трека не должна разрывать соединение с остальными страницами.
            call.cancel();
            Err("Track request timed out".into())
        }
    }
}

fn rpc(operation: Operation, timeout: Duration, call: &CatalogCall) -> RpcResult {
    let playback = matches!(operation,
        Operation::Stream { playback: true, .. } | Operation::ScStream { playback: true, .. }
        | Operation::YandexStream { playback: true, .. });
    if lock(&call.state).cancelled { return Err(CANCELLED.into()); }
    let replaced;
    let (wait, generation) = {
        let mut state = lock(&CATALOG);
        if state.closed { return Err(CLOSED.into()); }
        replaced = if state.session.as_ref().is_some_and(|s| lock(&s.replies).failed.is_some()) {
            state.session.take()
        } else { None };
        if state.session.is_none() { state.session = Some(Session::start()?); }
        let id = state.next_id;
        state.next_id += 1;
        let session = state.session.as_ref().unwrap();
        let mut replies = lock(&session.replies);
        if let Some(reason) = &replies.failed { return Err(reason.clone()); }
        let wait = if call.home && !playback {
            replies.register_home(id)?
        } else {
            replies.register(id, playback)?
        };
        let mut call_state = lock(&call.state);
        if call_state.cancelled {
            replies.remove(id);
            return Err(CANCELLED.into());
        }
        call_state.active = Some(ActiveCall {
            id, replies: Arc::clone(&session.replies), requests: session.requests.as_ref().unwrap().clone(),
        });
        // Keep call_state locked until the operation is queued, so cancel is always queued after it.
        if session.requests.as_ref().unwrap().send(Request { id, operation }).is_err() {
            replies.fail("Catalog input closed".into());
        }
        (wait, Arc::clone(&session.replies))
    };
    drop(replaced);
    let result = if playback {
        wait_for_playback_reply(wait, call, timeout)
    } else {
        wait_for_reply(wait, &generation, timeout)
    };
    lock(&call.state).active = None;
    if result.is_err() && lock(&generation).failed.is_some() {
        let failed = {
            let mut state = lock(&CATALOG);
            if state.session.as_ref().is_some_and(|s| Arc::ptr_eq(&s.replies, &generation)) {
                state.session.take()
            } else { None }
        };
        drop(failed);
    }
    result
}

pub fn shutdown() {
    let (http, session, login_session, import_session) = {
        let mut state = lock(&CATALOG);
        state.closed = true;
        (state.http.take(), state.session.take(), state.login_session.take(), state.import_session.take())
    };
    drop(import_session);
    drop(login_session);
    drop(session);
    if let Some(agent) = http { agent.shutdown(); }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(serde_json::to_value(Request {
            id: 8, operation: Operation::SendHomeFeedback { token: unpin.clone() },
        }).unwrap(), serde_json::json!({"callId": 8, "command": "send_feedback", "token": "fixture-unpin"}));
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
    fn soundcloud_station_rpc_preserves_real_station_ids_and_order() {
        let id = "soundcloud:system-playlists:genre-fixture";
        assert!(valid_soundcloud_station_id(id));
        assert!(valid_soundcloud_station_id("9182736"));
        assert!(!valid_soundcloud_station_id("https://example.invalid/stations"));
        assert!(!valid_soundcloud_station_id("station?query=value"));
        let request = Request { id: 11, operation: Operation::ScStationTracks { id: id.into(), token: None } };
        assert_eq!(serde_json::to_value(request).unwrap(), serde_json::json!({
            "callId": 11, "command": "sc_station_tracks", "id": id
        }));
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
    fn playlist_rename_uses_edit_playlist_contract_and_rejects_other_sources() {
        let request = Request {
            id: 17,
            operation: Operation::EditPlaylist {
                playlist_id: "PL_demo-1".into(),
                title: "New title".into(),
            },
        };
        assert_eq!(serde_json::to_value(request).unwrap(), serde_json::json!({
            "callId": 17, "command": "edit_playlist", "playlistId": "PL_demo-1", "title": "New title",
        }));
        assert!(renamable_playlist_id("PL_demo-1"));
        assert!(!renamable_playlist_id("LM"));
        assert!(!renamable_playlist_id("VLLM"));
        assert!(!renamable_playlist_id("soundcloud:playlists:104"));
        assert!(!renamable_playlist_id("https://soundcloud.com/test/sets/demo"));
        assert!(rename_playlist("PL_demo-1".into(), " ".into(), CatalogCall::new()).is_err());
    }

    #[test]
    fn login_timeout_leaves_concurrent_catalog_calls_alive() {
        let login = Mutex::new(Replies::default());
        let catalog = Mutex::new(Replies::default());
        let (login_tx, login_rx) = mpsc::channel();
        let (catalog_tx, catalog_rx) = mpsc::channel();
        lock(&login).waiting.insert(1, login_tx);
        lock(&catalog).waiting.insert(1, catalog_tx);

        assert!(matches!(
            wait_for_reply(login_rx, &login, Duration::ZERO),
            Err(error) if error == "Catalog session timed out",
        ));
        assert!(lock(&login).failed.is_some());
        assert!(lock(&catalog).failed.is_none());
        read_replies(b"{\"callId\":1,\"status\":\"ok\"}\n".as_slice(), &catalog);
        assert!(wait_for_reply(catalog_rx, &catalog, Duration::ZERO).is_ok());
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
    fn ordinary_commands_use_flat_protocol_fields() {
        let request = Request { id: 19, operation: Operation::Stream { playback: true, prefetch: false, id: "video-id".into(), skip_fast: false } };
        assert_eq!(serde_json::to_value(request).unwrap(), serde_json::json!({
            "command": "get_stream_url", "playback": true, "videoId": "video-id", "callId": 19
        }));
        let prefetch = Request { id: 26, operation: Operation::Stream {
            playback: true, prefetch: true, id: "testaudioA1".into(), skip_fast: false,
        } };
        assert_eq!(serde_json::to_value(prefetch).unwrap(), serde_json::json!({
            "command": "get_stream_url", "playback": true, "videoId": "testaudioA1", "prefetch": true, "callId": 26
        }));
        let retry = Request { id: 25, operation: Operation::Stream { playback: true, prefetch: false, id: "video-id".into(), skip_fast: true } };
        assert_eq!(serde_json::to_value(retry).unwrap(), serde_json::json!({
            "command": "get_stream_url", "playback": true, "videoId": "video-id", "skipFast": true, "callId": 25
        }));
        let suggestions = Request { id: 20, operation: Operation::Suggestions { query: "a query".into() } };
        assert_eq!(serde_json::to_value(suggestions).unwrap(), serde_json::json!({
            "command": "get_search_suggestions", "query": "a query", "callId": 20
        }));
        let more = Request { id: 21, operation: Operation::SearchMore {
            query: "a query".into(), offset: 40, filter: SearchFilter::Videos,
        } };
        assert_eq!(serde_json::to_value(more).unwrap(), serde_json::json!({
            "command": "search_more", "query": "a query", "offset": 40,
            "filter": "videos", "callId": 21
        }));
        let album = Request { id: 22, operation: Operation::Album { id: "MPRE1".into() } };
        assert_eq!(serde_json::to_value(album).unwrap(), serde_json::json!({
            "command": "get_album", "albumId": "MPRE1", "callId": 22
        }));
        let artist = Request { id: 23, operation: Operation::Artist { id: "UC1".into(), portrait_only: false } };
        assert_eq!(serde_json::to_value(artist).unwrap(), serde_json::json!({
            "command": "get_artist", "artistId": "UC1", "callId": 23
        }));
        let songs = Request { id: 24, operation: Operation::ArtistSongs {
            browse_id: "UU1".into(), params: Some("params-token".into()),
            continuation: Some("next-token".into()), all_releases: false,
        } };
        assert_eq!(serde_json::to_value(songs).unwrap(), serde_json::json!({
            "command": "get_artist_songs", "browseId": "UU1", "params": "params-token",
            "continuation": "next-token", "callId": 24
        }));
        let cancel = Request { id: 21, operation: Operation::Cancel };
        assert_eq!(serde_json::to_value(cancel).unwrap(), serde_json::json!({
            "command": "cancel", "callId": 21
        }));
    }

    #[test]
    fn shuffle_library_songs_uses_server_order_and_accepts_empty_tracks() {
        let request = Request { id: 27, operation: Operation::ShuffleLibrarySongs };
        assert_eq!(serde_json::to_value(request).unwrap(), serde_json::json!({
            "command": "shuffle_library_songs", "callId": 27
        }));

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
    fn correlates_interleaved_replies_and_ignores_events() {
        let replies = Mutex::new(Replies::default());
        let (first, search) = mpsc::channel();
        let (second, stream) = mpsc::channel();
        lock(&replies).waiting.extend([(1, first), (2, second)]);
        let wire = concat!("library diagnostic\n",
            "{\"event\":\"progress\",\"callId\":1}\n",
            "{\"callId\":2,\"status\":\"error\",\"message\":\"not available\"}\r\n",
            r#"{"callId":1,"status":"ok","results":{"top":{"resultType":"song","id":"A","title":"Song","artists":["One","Two"],"thumbUrl":"https://cover"},"tracks":[{"id":"A","title":"Duplicate"},{"id":"B","title":"Offline","isAvailable":false},{"id":"C","title":"Next"}]}}"#, "\n");
        read_replies(wire.as_bytes(), &replies);
        assert!(matches!(stream.try_recv().unwrap(), Err(s) if s == "not available"));
        let tracks = serde_json::from_value::<Results>(search.try_recv().unwrap().unwrap().results.unwrap()).unwrap().parse().tracks();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].artist, "One, Two");
        assert_eq!(tracks[0].artwork.as_deref(), Some("https://cover"));
        assert_eq!(tracks[1].id, "C");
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
        let replies = Mutex::new(Replies::default());
        let (tx, rx) = mpsc::channel();
        lock(&replies).waiting.insert(7, tx);
        let wire = concat!(r#"{"callId":7,"status":"ok","results":{"top":{"resultType":"artist","id":"UC1","name":"Artist","thumbUrl":"https://artist"},"correction":"corrected query","tracks":[{"id":"S1","title":"Song","artists":["Artist"]}],"artists":[{"id":"UC1","name":"Artist","thumbUrl":"https://artist"}],"albums":[{"id":"MPRE1","title":"Album","artists":["Artist"],"year":"2026","thumbUrl":"https://album"}],"playlists":[{"id":"PL1","title":"Playlist","artists":["Curator"],"thumbUrl":"https://playlist"}]}}"#, "\n");
        read_replies(wire.as_bytes(), &replies);
        let results = serde_json::from_value::<Results>(rx.try_recv().unwrap().unwrap().results.unwrap()).unwrap().parse();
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
    fn home_is_admitted_when_catalog_and_playback_are_full() {
        let mut replies = Replies::default();
        for id in 0..MAX_PENDING { let _rx = replies.register(id as u64, false).unwrap(); }
        for id in 0..crate::stream_resolve::MAX_ACTIVE { let _rx = replies.register(50 + id as u64, true).unwrap(); }
        assert!(replies.register(20, false).is_err());
        let first = replies.register_home(21).unwrap();
        assert!(replies.register_home(22).is_err());
        assert!(replies.remove(20).is_none());
        replies.remove(21).unwrap().send(Err(CANCELLED.into())).unwrap();
        assert_eq!(first.try_recv().unwrap().err().unwrap(), CANCELLED);
        let retry = replies.register_home(23).unwrap();
        replies.fail("offline".into());
        assert_eq!(retry.try_recv().unwrap().err().unwrap(), "offline");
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
    fn playback_and_page_capacity_are_independent_in_either_order() {
        for first in [true, false] {
            let mut replies = Replies::default();
            let mut readers = Vec::new();
            for playback in [first, !first] {
                let max = if playback { crate::stream_resolve::MAX_ACTIVE } else { MAX_PENDING };
                for _ in 0..max {
                    readers.push(replies.register(readers.len() as u64 + 1, playback).unwrap());
                }
                assert!(replies.register(50, playback).is_err());
            }
            replies.fail("offline".into());
            for reader in readers {
                assert!(reader.try_recv().unwrap().is_err());
            }
        }
    }

    #[test]
    fn playback_cancellation_holds_the_slot_until_reply_or_isolated_timeout() {
        let replies = Arc::new(Mutex::new(Replies::default()));
        let (requests, sent) = mpsc::channel();
        let start = |id| {
            let rx = lock(&replies).register(id, id != 3).unwrap();
            let call = CatalogCall::new();
            lock(&call.state).active = Some(ActiveCall {
                id, replies: Arc::clone(&replies), requests: requests.clone(),
            });
            (call, rx)
        };
        let (obsolete, old) = start(1);
        let (stuck, timeout) = start(2);
        let (_, other) = start(3);
        obsolete.cancel_playback();
        obsolete.cancel_playback();
        assert_eq!(sent.try_recv().unwrap().id, 1);
        assert!(sent.try_recv().is_err());
        assert!(matches!(old.try_recv(), Err(mpsc::TryRecvError::Empty)));
        assert!(wait_for_playback_reply(timeout, &stuck, Duration::ZERO).is_err());
        assert_eq!(sent.try_recv().unwrap().id, 2);
        assert!(!lock(&replies).playback.contains_key(&2));
        let wire = concat!(
            "{\"callId\":1,\"status\":\"error\",\"message\":\"Catalog request cancelled\"}\n",
            "{\"callId\":2,\"status\":\"ok\"}\n",
            "{\"callId\":3,\"status\":\"ok\"}\n",
        );
        read_replies(wire.as_bytes(), &replies);
        assert!(wait_for_playback_reply(old, &obsolete, Duration::ZERO).is_err());
        assert!(other.try_recv().unwrap().is_ok());
        assert!(lock(&replies).failed.is_none());
    }

    #[test]
    fn cancellation_is_scoped_and_late_replies_do_not_wake_other_calls() {
        let replies = Arc::new(Mutex::new(Replies::default()));
        let (cancelled_tx, cancelled) = mpsc::channel();
        let (parallel_tx, parallel) = mpsc::channel();
        lock(&replies).waiting.extend([(11, cancelled_tx), (12, parallel_tx)]);
        let (requests, sent) = mpsc::channel();
        let call = CatalogCall::new();
        lock(&call.state).active = Some(ActiveCall {
            id: 11, replies: Arc::clone(&replies), requests,
        });

        call.cancel();
        assert!(matches!(cancelled.try_recv().unwrap(), Err(error) if error == CANCELLED));
        assert_eq!(serde_json::to_value(sent.try_recv().unwrap()).unwrap(), serde_json::json!({
            "command": "cancel", "callId": 11
        }));
        call.cancel();
        assert!(sent.try_recv().is_err());

        let wire = concat!(
            "{\"callId\":11,\"status\":\"error\",\"message\":\"late command error\"}\n",
            "{\"callId\":12,\"status\":\"ok\",\"suggestions\":[\"still pending\"]}\n",
        );
        read_replies(wire.as_bytes(), &replies);
        assert_eq!(parallel.try_recv().unwrap().unwrap().suggestions.unwrap(), ["still pending"]);
        assert!(lock(&replies).failed.is_none());
        assert!(!lock(&replies).waiting.contains_key(&11));
    }

    #[test]
    fn broken_frames_fail_all_waiters() {
        for (bytes, expected) in [(b"{invalid}\n".to_vec(), "Invalid"),
            (b"{\"callId\":1}".to_vec(), "Incomplete"), (vec![b'x'; MAX_FRAME + 1], "size limit")] {
            let replies = Mutex::new(Replies::default());
            let (tx, rx) = mpsc::channel();
            lock(&replies).waiting.insert(1, tx);
            let reason = read_replies(&bytes[..], &replies);
            lock(&replies).fail(reason);
            assert!(matches!(rx.try_recv().unwrap(), Err(s) if s.contains(expected)));
        }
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

        let synced = serde_json::from_value::<Reply>(serde_json::json!({
            "status": "ok",
            "source": "lrclib",
            "syncedLyrics": "[00:01.50]First line\n[01:02.345]Second line\n"
        })).unwrap().check().unwrap().into_lyrics();
        assert!(synced.synced);
        assert_eq!(synced.source.as_deref(), Some("lrclib"));
        assert_eq!(synced.lines[0].time_ms, Some(1500));
        assert_eq!(synced.lines[1].time_ms, Some(62345));

        let plain = serde_json::from_value::<Reply>(serde_json::json!({
            "status": "ok",
            "source": "genius",
            "plainLyrics": "Line A\nLine B"
        })).unwrap().check().unwrap().into_lyrics();
        assert!(!plain.synced);
        assert_eq!(plain.lines.len(), 2);
        assert_eq!(plain.lines[0].time_ms, None);
    }

    #[test]
    fn serializes_new_protocol_commands_matching_backend() {
        assert_eq!(serde_json::to_value(Request {
            id: 1, operation: Operation::RateSong { video_id: "abc".into(), status: LikeStatus::Like }
        }).unwrap(), serde_json::json!({"callId": 1, "command": "rate_song", "videoId": "abc", "status": "LIKE"}));

        assert_eq!(serde_json::to_value(Request {
            id: 2, operation: Operation::GetLibrary { tab: LibraryTab::Albums, limit: Some(25) }
        }).unwrap(), serde_json::json!({"callId": 2, "command": "get_library", "tab": "albums", "limit": 25}));

        assert_eq!(serde_json::to_value(Request {
            id: 3, operation: Operation::GetQueueRecommendations {
                video_id: Some("v1".into()), recommendation_playlist_id: Some("RDAMPL1".into())
            }
        }).unwrap(), serde_json::json!({
            "callId": 3, "command": "get_queue_recommendations",
            "videoId": "v1", "recommendationPlaylistId": "RDAMPL1"
        }));

        assert_eq!(LikeStatus::from_wire("dislike"), Some(LikeStatus::Dislike));
        assert_eq!(LikeStatus::from_wire("invalid"), None);
    }

    #[test]
    fn parses_comments_page_and_accepts_loopback_proxy_urls() {
        assert_eq!(serde_json::to_value(Request {
            id: 4, operation: Operation::GetComments { video_id: "vid9".into(), continuation: Some("tok".into()) }
        }).unwrap(), serde_json::json!({
            "callId": 4, "command": "get_comments", "videoId": "vid9", "continuation": "tok"
        }));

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
            likes: Some("42".into()), time: Some("2 days ago".into()),
        });
        assert_eq!(page.comments[1], CommentItem {
            author: "User".into(), text: "No author".into(),
            likes: Some("5".into()), time: Some("1 week ago".into()),
        });

        assert!(validate_stream_url("http://127.0.0.1:41234/s/abc123").is_ok());
        assert!(validate_stream_url("https://rr1.googlevideo.com/videoplayback?itag=251").is_ok());
        assert!(validate_stream_url("file:///C:/song.mp3").is_err());

        assert_eq!(serde_json::to_value(Request {
            id: 5, operation: Operation::SubscribeArtist { channel_id: "UC123".into() }
        }).unwrap(), serde_json::json!({"callId": 5, "command": "subscribe_artist", "channelId": "UC123"}));
        assert_eq!(serde_json::to_value(Request {
            id: 6, operation: Operation::UnsubscribeArtist { channel_id: "UC123".into() }
        }).unwrap(), serde_json::json!({"callId": 6, "command": "unsubscribe_artist", "channelId": "UC123"}));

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
    fn parses_electron_sync_and_service_auth_shapes() {
        assert_eq!(serde_json::to_value(Request {
            id: 10, operation: Operation::ImportElectronData { local_track_ids: Vec::new() }
        }).unwrap(), serde_json::json!({"callId": 10, "command": "import_electron_data"}));
        assert_eq!(serde_json::to_value(Request {
            id: 11, operation: Operation::YandexLogout
        }).unwrap(), serde_json::json!({"callId": 11, "command": "yandex_logout"}));
        assert_eq!(serde_json::to_value(Request {
            id: 12, operation: Operation::ScMe { token: "tok".into() }
        }).unwrap(), serde_json::json!({"callId": 12, "command": "sc_me", "token": "tok"}));

        let sync = serde_json::from_value::<Reply>(serde_json::json!({
            "status": "ok",
            "history": [{
                "id": "v1", "title": "Song", "artist": "Art",
                "artwork": "https://img", "duration": "3:10",
                "played_at_secs": 1700000000, "source": "youtube"
            }],
            "local_track_metadata": [{
                "id": "v1", "artist": "Artist", "title": "Linked track", "duration": "3:10",
                "artwork": "https://yt3.googleusercontent.com/fixture"
            }],
            "liked_ids": ["v1", "sc:2"],
            "liked_tracks": [
                {"id": "v1", "title": "Song", "artist": "Art"},
                {"id": 100, "title": "Wrong type"},
                {"id": "abcdef-123_", "title": "Fallback", "youtube_liked": true, "liked_at_ms": 1700000000000_u64}
            ],
            "soundcloud_likes": [{
                "source": "soundcloud", "urn": "soundcloud:tracks:2",
                "url": "https://soundcloud.com/fixture/song", "account_id": null,
                "title": "Imported Song", "artist": "Fixture", "artwork": null,
                "duration": "3:10", "liked_at_ms": 1700000000000_u64, "local_only": true
            }],
            "songs_path": "H:\\Programs\\GoyMusicSongs",
            "auth": {"youtube": true, "soundcloud": false, "yandex": true}
        })).unwrap().check().unwrap().into_electron_sync();
        assert_eq!(sync.history.len(), 1);
        assert_eq!(sync.history[0].played_at_secs, 1700000000);
        assert_eq!(sync.liked_ids, vec!["v1", "sc:2"]);
        let card = crate::local_library::validate_imported_metadata(sync.local_track_metadata[0].clone()).unwrap();
        assert_eq!(card.artwork.as_deref(), Some("https://yt3.googleusercontent.com/fixture"));
        assert_eq!(sync.liked_tracks.len(), 2);
        assert_eq!(sync.liked_tracks[1].liked_at_ms, Some(1700000000000));
        assert!(sync.liked_tracks[1].clone().into_youtube().is_some());
        assert!(sync.liked_tracks[0].clone().into_youtube().is_none());
        let local = ElectronSyncLikedTrack {
            id: "abcdef-123_".into(), youtube_liked: true,
            album: Some("Record".into()), artist_ids: vec![None, Some("UC2".into())],
            ..Default::default()
        }.into_youtube().unwrap();
        assert_eq!(local.track.album.as_deref(), Some("Record"));
        assert_eq!(local.artist_ids[1].as_deref(), Some("UC2"));
        assert_eq!(sync.soundcloud_likes.len(), 1);
        assert!(sync.soundcloud_likes[0].local_only);
        assert_eq!(sync.soundcloud_likes[0].account_id, None);
        assert_eq!(sync.soundcloud_likes[0].liked_at_ms, Some(1700000000000));
        let legacy = serde_json::from_value::<Reply>(serde_json::json!({"status": "ok"}))
            .unwrap().into_electron_sync();
        assert!(legacy.soundcloud_likes.is_empty());
        assert_eq!(sync.songs_path.as_deref(), Some("H:\\Programs\\GoyMusicSongs"));
        assert!(sync.auth.youtube && !sync.auth.soundcloud && sync.auth.yandex);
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
    fn finds_repo_root_and_prefers_bundled_or_venv_python() {
        let tmp = tempfile::tempdir().unwrap();
        let nested = tmp.path().join("native/target/release");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(tmp.path().join("python/bin")).unwrap();
        std::fs::write(tmp.path().join("python/api.py"), "").unwrap();
        let root = find_repo_root(&nested).unwrap();
        assert_eq!(root, tmp.path());
        if cfg!(windows) {
            let py = tmp.path().join("python/bin/python.exe");
            std::fs::write(&py, "").unwrap();
            assert_eq!(locate_python(&root), py);
        }
    }

    #[test]
    fn parses_library_metadata_playlist_fields_and_artist_fallbacks() {
        assert_eq!(
            serde_json::to_value(Request {
                id: 20,
                operation: Operation::GetLibraryRaw {
                    tab: "subscriptions",
                    limit: Some(50),
                },
            })
            .unwrap(),
            serde_json::json!({"callId": 20, "command": "get_library", "tab": "subscriptions", "limit": 50})
        );
        assert_eq!(
            serde_json::to_value(Request {
                id: 21,
                operation: Operation::GetLibraryRaw {
                    tab: "songs",
                    limit: Some(100),
                },
            })
            .unwrap(),
            serde_json::json!({"callId": 21, "command": "get_library", "tab": "songs", "limit": 100})
        );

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

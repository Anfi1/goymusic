use std::{cell::RefCell, collections::{HashMap, HashSet}, ops::Range, path::Path, sync::{Arc, Weak}};

use crate::catalog::{
    self, Album, AlbumDetail, ArtistDetail, ArtistProfile, ArtistSongsItem, ArtistSongsPage,
    CatalogCall, EntityAlbum, EntityTrack, HomeItem, LikeStatus, PlaylistPage, SoundCloudEntityKind, Track,
};
use crate::entity_view::{
    track_row_height,
    ArtistPage, Carousel, CarouselInput, CarouselState, LikedSort, LikedSource, LikedView, Model, Page, PageAction, PageKind, PageStatus,
    PlaylistView, ReleaseKind, ReleasePage, TrackList, TrackPage, TrackSource, VideoPage, Viewport,
    ARTIST_PREVIEW_SONGS, TRACK_ROW,
};
use crate::liked_index::LikedIndex;

const VIDEO_ROW: f32 = 224.0;
const PREVIEW_ITEMS: usize = 12;
const MAX_VISIBLE: usize = 128;
const OVERSCAN: usize = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Identity {
    view: u64,
    request: u64,
}

pub enum Request {
    YandexCollection {
        identity: Identity,
        item: Box<HomeItem>,
        call: CatalogCall,
    },
    Album {
        identity: Identity,
        id: String,
        call: CatalogCall,
    },
    Artist {
        identity: Identity,
        id: String,
        call: CatalogCall,
    },
    Songs {
        identity: Identity,
        browse_id: String,
        params: Option<String>,
        continuation: Option<String>,
        releases: bool,
        call: CatalogCall,
    },
    Playlist {
        identity: Identity,
        id: String,
        continuation: Option<String>,
        call: CatalogCall,
    },
    LikedSongs {
        identity: Identity,
        continuation: Option<String>,
        call: CatalogCall,
        refresh: bool,
    },
}

fn soundcloud_entity_request(id: &str, kind: SoundCloudEntityKind) -> Result<Option<String>, String> {
    if let Some(url) = catalog::soundcloud_entity_url(id, kind) {
        return Ok(Some(url));
    }
    let soundcloud_host = url::Url::parse(id).ok().is_some_and(|url| {
        matches!(url.host_str(), Some("soundcloud.com" | "www.soundcloud.com" | "m.soundcloud.com" | "on.soundcloud.com" | "snd.sc"))
    });
    if soundcloud_host || id.starts_with("soundcloud:") || id.starts_with("sc:") {
        return Err("Invalid SoundCloud collection or profile link".into());
    }
    Ok(None)
}

pub(crate) fn load_artist_profile(id: String, portrait_only: bool, call: CatalogCall) -> Result<ArtistProfile, String> {
    if let Some(url) = soundcloud_entity_request(&id, SoundCloudEntityKind::Artist)? {
        catalog::get_soundcloud_artist(url, call)
    } else {
        catalog::get_artist(id, portrait_only, call)
    }
}

impl Request {
    pub fn identity(&self) -> Identity {
        match self {
            Self::YandexCollection { identity, .. }
            | Self::Album { identity, .. }
            | Self::Artist { identity, .. }
            | Self::Songs { identity, .. }
            | Self::Playlist { identity, .. }
            | Self::LikedSongs { identity, .. } => *identity,
        }
    }

    pub fn execute(self) -> Response {
        let identity = self.identity();
        let result = match self {
            Self::YandexCollection { item, call, .. } => crate::yandex_collection::load(&item, call)
                .map(|page| match page {
                    crate::yandex_collection::Collection::Album(detail) => ResponseData::Album(detail),
                    crate::yandex_collection::Collection::Playlist(page) => ResponseData::Playlist(page),
                }),
            Self::Album { id, call, .. } => soundcloud_entity_request(&id, SoundCloudEntityKind::Album).and_then(|url| {
                if let Some(url) = url {
                    catalog::get_soundcloud_album(url, call)
                } else {
                    catalog::get_album(id, call)
                }
            }).map(ResponseData::Album),
            Self::Artist { id, call, .. } => load_artist_profile(id, false, call).map(ResponseData::Artist),
            Self::Songs { browse_id, params, continuation, releases, call, .. } => {
                let fetch = if releases { catalog::get_artist_releases } else { catalog::get_artist_songs };
                fetch(browse_id, params, continuation, call).map(ResponseData::Songs)
            }
            Self::Playlist { id, continuation, call, .. } => soundcloud_entity_request(&id, SoundCloudEntityKind::Playlist).and_then(|url| {
                if let Some(url) = url {
                    catalog::get_soundcloud_playlist(url, call).map(|mut page| {
                        page.continuation = None;
                        page
                    })
                } else {
                    catalog::get_playlist_tracks(id, None, continuation, call)
                }
            }).map(ResponseData::Playlist),
            Self::LikedSongs { continuation, call, .. } => {
                catalog::get_liked_songs(None, continuation, call)
                    .map(|page| ResponseData::LikedSongs(Arc::new(page)))
            }
        };
        Response { identity, result }
    }
}

#[derive(Clone, Debug)]
pub enum ResponseData {
    Album(AlbumDetail),
    Artist(ArtistProfile),
    Songs(ArtistSongsPage),
    Playlist(PlaylistPage),
    LikedSongs(Arc<PlaylistPage>),
    RecoveredLikedSongs(Arc<PlaylistPage>),
}

#[derive(Clone, Debug)]
pub struct Response {
    identity: Identity,
    result: Result<ResponseData, String>,
}

impl Response {
    pub fn liked(identity: Identity, result: Result<Arc<PlaylistPage>, String>) -> Self {
        Self { identity, result: result.map(ResponseData::LikedSongs) }
    }

    pub fn recovered_liked(identity: Identity, snapshot: Arc<PlaylistPage>) -> Self {
        Self { identity, result: Ok(ResponseData::RecoveredLikedSongs(snapshot)) }
    }

    pub fn error(identity: Identity, error: String) -> Self {
        Self { identity, result: Err(error) }
    }
}

#[derive(Default)]
pub struct EntityState {
    views: Vec<View>,
    parked: std::collections::HashMap<u64, Vec<View>>,
    outgoing: Option<View>,
    next_id: u64,
    liked_source_availability: Option<[bool; 3]>,
    sc_import_visible: bool,
    youtube_liked_fallback: Option<Arc<PlaylistPage>>,
    youtube_liked_recovery: Option<Arc<PlaylistPage>>,
    liked_projection: Option<(Arc<PlaylistPage>, bool)>,
    liked_counts: RefCell<LikedCountsCache>,
    liked_dates: LikedDates,
    confirmed_youtube_ratings: Vec<(String, ConfirmedYoutubeRating)>,
}

#[derive(Default)]
struct LikedCountsCache {
    page: Weak<PlaylistPage>,
    active_sources: [bool; 3],
    counts: (usize, usize),
}

impl LikedCountsCache {
    fn get(&mut self, page: &Arc<PlaylistPage>, sources: [bool; 3], available: [bool; 3]) -> (usize, usize) {
        let active = std::array::from_fn(|index| sources[index] && available[index]);
        if self.page.as_ptr() != Arc::as_ptr(page) || self.active_sources != active {
            self.counts = liked_collection_counts(page, active, [true; 3]);
            // Arc::make_mut отсоединяет Weak даже при единственном владельце снимка.
            self.page = Arc::downgrade(page);
            self.active_sources = active;
        }
        self.counts
    }
}

#[derive(Default)]
struct LikedDates {
    youtube: HashMap<String, u64>,
    soundcloud: HashMap<String, u64>,
    yandex: HashMap<String, u64>,
}

enum ConfirmedYoutubeRating {
    Like(Option<Box<EntityTrack>>),
    Remove,
}

const RETAINED_ROOT_MODELS: usize = 6;
const RETAINED_ROOT_ROWS: usize = 1_000;

struct View {
    id: u64,
    data: Data,
    request: Option<ActiveRequest>,
    error: Option<String>,
    viewport: Viewport,
    raw_scroll_offset: Option<f32>,
    restore_compacted_scroll: bool,
    used_continuations: HashSet<String>,
}

pub(crate) struct CollectionPinTarget<'a> {
    pub id: &'a str,
    pub alias: Option<&'a str>,
    pub album: bool,
    pub title: &'a str,
    pub pinned: bool,
    pub feedback: &'a catalog::HomeFeedback,
}

pub(crate) fn same_collection_pin_id(left: &str, right: &str) -> bool {
    fn canonical(id: &str) -> &str { id.strip_prefix("VL").unwrap_or(id) }
    !left.is_empty() && !right.is_empty() && (left == right || canonical(left) == canonical(right))
}

struct ActiveRequest {
    id: u64,
    target: Target,
    call: CatalogCall,
}

#[derive(Clone, Copy)]
enum Target {
    Root,
    List,
    PrefetchSongs,
    InheritedSongs(u64),
    Releases(bool),
    PrefetchReleases(bool, u64),
    InheritedReleases(bool, u64),
    MorePlaylist,
    MoreLiked,
}

enum Data {
    Album {
        id: String,
        detail: Option<AlbumDetail>,
        yandex: Option<Box<HomeItem>>,
    },
    Artist {
        id: String,
        profile: Option<ArtistProfile>,
        about_expanded: bool,
        carousels: [CarouselState; 4],
        songs_prefetch: SongsPrefetch,
        songs_likes_only: bool,
        releases: Option<Discography>,
    },
    List(ListData),
    Discography(Discography),
    Playlist {
        id: String,
        title: String,
        page: Option<PlaylistPage>,
        yandex: Option<Box<HomeItem>>,
    },
    LikedSongs {
        page: Option<Arc<PlaylistPage>>,
        network_loaded: bool,
        filter: String,
        sort: LikedSort,
        reversed: bool,
        sources: [bool; 3],
        order: Vec<usize>,
    },
}

#[derive(Default)]
enum SongsPrefetch {
    #[default]
    Idle,
    Attempted,
    Ready(ArtistSongsPage),
}

struct ListData {
    title: String,
    subtitle: &'static str,
    kind: PageKind,
    list: TrackList,
    items: Vec<ArtistSongsItem>,
    source: Browse,
    artist_songs: ArtistSongFilter,
}

#[derive(Default)]
struct ArtistSongFilter {
    artist_id: Option<String>,
    preview: Vec<EntityTrack>,
    liked_order: Option<Vec<usize>>,
}

impl ListData {
    fn uses_artist_preview(&self) -> bool {
        !self.artist_songs.preview.is_empty() && !self.items.iter().any(|item| as_track(item).is_some())
    }

    fn tracks(&self) -> TrackSource<'_> {
        let order = self.artist_songs.liked_order.as_deref();
        match (self.uses_artist_preview(), order) {
            (true, Some(indices)) => TrackSource::Indexed { tracks: &self.artist_songs.preview, indices },
            (true, None) => TrackSource::Slice(&self.artist_songs.preview),
            (false, Some(indices)) => TrackSource::IndexedItems { items: &self.items, indices },
            (false, None) => TrackSource::Items(&self.items),
        }
    }

    fn sync_artist_likes(&mut self, liked: &LikedIndex) -> bool {
        if self.artist_songs.liked_order.is_none() { return false; }
        let is_liked = |row: &EntityTrack| {
            liked.status_of(&row.track.id, row.like_status.as_deref().and_then(LikeStatus::from_wire)) == LikeStatus::Like
        };
        let order: Vec<_> = if self.uses_artist_preview() {
            self.artist_songs.preview.iter().enumerate()
                .filter_map(|(index, row)| is_liked(row).then_some(index)).collect()
        } else {
            self.items.iter().enumerate().filter_map(|(index, item)| {
                as_track(item).filter(|row| is_liked(row)).map(|_| index)
            }).collect()
        };
        if self.artist_songs.liked_order.as_ref() == Some(&order) { return false; }
        self.artist_songs.liked_order = Some(order);
        true
    }
}

#[derive(Clone)]
struct Discography {
    title: String,
    items: Vec<ArtistSongsItem>,
    kind: ReleaseKind,
    albums: Browse,
    singles: Browse,
    grid_width: f32,
    used_continuations: [HashSet<String>; 2],
}

#[derive(Clone)]
struct Browse {
    id: Option<String>,
    params: Option<String>,
    continuation: Option<String>,
    loaded: bool,
    error: Option<String>,
}

impl Browse {
    fn remote(id: Option<String>, params: Option<String>) -> Self {
        Self {
            loaded: id.is_none(),
            id,
            params,
            continuation: None,
            error: None,
        }
    }

    fn needs_first_page(&self) -> bool {
        !self.loaded && self.error.is_none() && self.id.is_some()
    }
}

impl Discography {
    fn for_artist(detail: &ArtistDetail, previous: Option<Self>) -> Option<Self> {
        let albums = Browse::remote(clean(detail.albums_id.clone()), detail.albums_params.clone());
        let singles = Browse::remote(clean(detail.singles_id.clone()), detail.singles_params.clone());
        let mut items = Vec::new();
        append_releases(&mut items, &detail.albums_preview, "album");
        append_releases(&mut items, &detail.singles_preview, "single");
        if albums.loaded && singles.loaded && items.is_empty() { return None; }
        let mut releases = Self {
            title: format!("{} discography", detail.name), items, kind: ReleaseKind::Album,
            albums, singles, grid_width: 0.0, used_continuations: Default::default(),
        };
        if let Some(previous) = previous {
            for album in [true, false] {
                let old = if album { &previous.albums } else { &previous.singles };
                let current = releases.source_mut(album);
                if current.id.is_some() && current.id == old.id && current.params == old.params {
                    *current = old.clone();
                    if old.loaded {
                        let kind = if album { ReleaseKind::Album } else { ReleaseKind::Single };
                        let page = previous.items.iter().filter(|item| matches!(item,
                            ArtistSongsItem::Album(release) if kind.matches(release.album_type.as_deref())
                        )).cloned().collect();
                        merge_releases(&mut releases.items, page, kind, true);
                        let index = usize::from(!album);
                        releases.used_continuations[index].clone_from(&previous.used_continuations[index]);
                    }
                }
            }
        }
        sort_releases(&mut releases.items);
        Some(releases)
    }

    fn first_kind(&self) -> ReleaseKind {
        if self.items.iter().any(|item| matches!(item, ArtistSongsItem::Album(release)
            if ReleaseKind::Album.matches(release.album_type.as_deref())))
            || (!self.albums.loaded && self.albums.id.is_some()) {
            ReleaseKind::Album
        } else {
            ReleaseKind::Single
        }
    }

    fn source_mut(&mut self, albums: bool) -> &mut Browse {
        if albums { &mut self.albums } else { &mut self.singles }
    }

    fn finish_page(&mut self, albums: bool, page: ArtistSongsPage) {
        let source = if albums { &mut self.albums } else { &mut self.singles };
        let kind = if albums { ReleaseKind::Album } else { ReleaseKind::Single };
        merge_releases(&mut self.items, page.items, kind, !source.loaded);
        source.loaded = true;
        source.continuation = next_unseen_continuation(source.continuation.take(), page.continuation,
            &mut self.used_continuations[usize::from(!albums)]);
        source.error = None;
    }
}

impl EntityState {
    pub fn is_loading_visible(&self) -> bool {
        self.views.last().is_some_and(View::is_loading_visible)
    }

    pub fn is_yandex_collection(&self) -> bool {
        self.views.last().is_some_and(|view| matches!(&view.data,
            Data::Album { yandex: Some(_), .. } | Data::Playlist { yandex: Some(_), .. }
        ))
    }

    pub fn is_open(&self) -> bool {
        !self.views.is_empty()
    }

    pub fn route(&self) -> Option<u64> {
        self.views.last().map(|view| view.id)
    }

    pub fn current_kind(&self) -> Option<PageKind> {
        let view = self.views.last()?;
        Some(match &view.data {
            Data::Album { .. } => PageKind::Album,
            Data::Artist { profile: Some(ArtistProfile::Channel(_)), .. } => PageKind::Channel,
            Data::Artist { .. } => PageKind::Artist,
            Data::List(list) => list.kind,
            Data::Discography(_) => PageKind::Discography,
            Data::Playlist { .. } => PageKind::Playlist,
            Data::LikedSongs { .. } => PageKind::LikedSongs,
        })
    }

    pub fn current_playlist(&self) -> Option<&PlaylistPage> {
        match &self.views.last()?.data {
            Data::Playlist { page: Some(page), .. } => Some(page),
            Data::LikedSongs { page: Some(page), .. } => Some(page.as_ref()),
            _ => None,
        }
    }

    pub fn current_network_liked_playlist(&self) -> Option<&PlaylistPage> {
        match &self.views.last()?.data {
            Data::LikedSongs { page: Some(page), network_loaded: true, .. } => Some(page),
            _ => None,
        }
    }

    pub fn liked_diagnostic_counts(&self) -> (usize, Option<(usize, usize)>) {
        let visible = self.views.last().and_then(|view| match &view.data {
            Data::LikedSongs { page: Some(page), order, .. } => Some((order.len(), order.iter()
                .filter(|&&index| page.tracks.get(index).is_some_and(|row| row.is_available == Some(false)))
                .count())),
            _ => None,
        });
        (self.youtube_liked_fallback.as_ref().map_or(0, |page| page.tracks.len()), visible)
    }

    pub(crate) fn set_electron_youtube_likes(&mut self, rows: Vec<catalog::ElectronSyncLikedTrack>) {
        let mut dates = Vec::new();
        let tracks = rows.into_iter().filter_map(|row| {
            let date = row.liked_at_ms.filter(|date| *date > 0);
            let track = row.into_youtube()?;
            if let Some(date) = date {
                dates.push((track.track.id.clone(), date));
            }
            Some(track)
        }).collect();
        let dates_changed = self.extend_youtube_liked_dates(dates);
        self.replace_youtube_liked_fallback(tracks, dates_changed);
    }

    pub fn set_youtube_liked_fallback(&mut self, tracks: Vec<EntityTrack>) {
        let dates_changed = !self.liked_dates.youtube.is_empty();
        self.liked_dates.youtube.clear();
        self.replace_youtube_liked_fallback(tracks, dates_changed);
    }

    pub(crate) fn youtube_liked_dates(&self) -> &HashMap<String, u64> {
        &self.liked_dates.youtube
    }

    pub(crate) fn merge_youtube_liked_dates(&mut self, dates: impl IntoIterator<Item = (String, u64)>) {
        if self.extend_youtube_liked_dates(dates) {
            self.refresh_youtube_liked_orders();
        }
    }

    fn extend_youtube_liked_dates(&mut self, dates: impl IntoIterator<Item = (String, u64)>) -> bool {
        let removed: HashSet<_> = self.confirmed_youtube_ratings.iter().filter_map(|(id, rating)|
            matches!(rating, ConfirmedYoutubeRating::Remove).then_some(id.as_str())).collect();
        let mut changed = false;
        for (id, date) in dates {
            if !removed.contains(id.as_str()) {
                changed |= self.liked_dates.note_youtube_like(id, date);
            }
        }
        changed
    }

    fn refresh_youtube_liked_orders(&mut self) {
        for view in self.views.iter_mut().chain(self.parked.values_mut().flatten()) {
            if let Data::LikedSongs { page: Some(page), filter, sort: LikedSort::Default, reversed, sources, order, .. } = &mut view.data {
                *order = compute_liked_order_with_dates(&page.tracks, filter, LikedSort::Default, *reversed, *sources, &self.liked_dates);
            }
        }
    }

    fn replace_youtube_liked_fallback(&mut self, mut tracks: Vec<EntityTrack>, dates_changed: bool) {
        let mut ids = HashSet::new();
        tracks.retain(|row| LikedSource::from_track_id(&row.track.id) == LikedSource::YouTube
            && ids.insert(row.track.id.clone()));
        self.youtube_liked_fallback = (!tracks.is_empty()).then(|| Arc::new(PlaylistPage { tracks, ..empty_liked_page() }));
        if self.liked_projection.as_ref().is_some_and(|(_, online)| *online) {
            if dates_changed { self.refresh_youtube_liked_orders(); }
            return;
        }
        let seed = self.youtube_liked_seed();
        let previous = self.liked_projection.as_ref().map(|(page, _)| page.as_ref());
        self.liked_projection = seed.or_else(|| previous.map(|_| Arc::new(empty_liked_page())))
            .map(|snapshot| (self.confirmed_youtube_liked_projection(liked_page_with_other_sources(snapshot, previous)), false));
        if !self.restore_liked_projection() && dates_changed {
            self.refresh_youtube_liked_orders();
        }
    }

    pub fn remember_youtube_liked_snapshot(&mut self, snapshot: Arc<PlaylistPage>, authoritative: bool) {
        self.youtube_liked_recovery = (!authoritative).then(|| Arc::clone(&snapshot));
        let next = if authoritative {
            self.confirmed_youtube_liked_projection(snapshot)
        } else {
            self.recovered_youtube_liked_projection(snapshot)
        };
        let previous = self.liked_projection.as_ref().map(|(page, _)| page.as_ref());
        self.liked_projection = Some((liked_page_with_other_sources(next, previous), authoritative));
        self.restore_liked_projection();
    }

    pub(crate) fn youtube_liked_seed(&self) -> Option<Arc<PlaylistPage>> {
        self.youtube_liked_recovery.clone().map(|snapshot|
            preserve_youtube_liked_rows(snapshot, self.youtube_liked_fallback.as_deref()))
            .or_else(|| self.youtube_liked_fallback.clone())
    }

    pub fn recovered_youtube_liked_projection(&self, snapshot: Arc<PlaylistPage>) -> Arc<PlaylistPage> {
        let next = preserve_youtube_liked_rows(snapshot, self.youtube_liked_fallback.as_deref());
        self.confirmed_youtube_liked_projection(next)
    }

    pub fn confirmed_youtube_liked_projection(&self, snapshot: Arc<PlaylistPage>) -> Arc<PlaylistPage> {
        apply_confirmed_youtube_ratings(&self.confirmed_youtube_ratings, snapshot)
    }

    pub fn preview_liked_songs(&mut self, identity: Identity, mut snapshot: Arc<PlaylistPage>, complete: bool) {
        let Some(view) = self.views.last_mut() else { return };
        if view.id != identity.view || !view.request.as_ref().is_some_and(|request|
            request.id == identity.request && matches!(request.target, Target::Root)
        ) { return; }
        let Data::LikedSongs { page, network_loaded, filter, sort, reversed, sources, order } = &mut view.data
            else { return; };
        if !complete {
            if *network_loaded { return; }
            if let Some(existing) = page.as_mut().filter(|page|
                page.tracks.iter().any(|row| LikedSource::from_track_id(&row.track.id) == LikedSource::YouTube)
            ) {
                if existing.title == snapshot.title && existing.year == snapshot.year
                    && existing.thumb_url == snapshot.thumb_url
                {
                    self.cache_active_liked_projection();
                    return;
                }
                // На первом ответе обновляем шапку, сохраняя все строки локальной библиотеки.
                release_liked_projection(&mut self.liked_projection, existing);
                let current = Arc::make_mut(existing);
                current.title.clone_from(&snapshot.title);
                current.year.clone_from(&snapshot.year);
                current.thumb_url.clone_from(&snapshot.thumb_url);
                self.cache_active_liked_projection();
                return;
            }
        }
        if snapshot.continuation.is_some() {
            Arc::make_mut(&mut snapshot).continuation = None;
        }
        let next = apply_confirmed_youtube_ratings(&self.confirmed_youtube_ratings, liked_page_with_other_sources(snapshot, page.as_deref()));
        *order = compute_liked_order_with_dates(&next.tracks, filter, *sort, *reversed, *sources, &self.liked_dates);
        *page = Some(next);
        self.cache_active_liked_projection();
    }

    fn cache_active_liked_projection(&mut self) {
        if let Some(Data::LikedSongs { page: Some(page), network_loaded, .. }) = self.views.last().map(|view| &view.data) {
            self.liked_projection = Some((Arc::clone(page), *network_loaded));
        }
    }

    pub(crate) fn liked_projection(&self) -> (Option<Arc<PlaylistPage>>, bool) {
        if let Some((page, online)) = &self.liked_projection {
            (Some(Arc::clone(page)), *online)
        } else {
            let snapshot = self.youtube_liked_seed()
                .or_else(|| (!self.confirmed_youtube_ratings.is_empty()).then(|| Arc::new(empty_liked_page())));
            (snapshot.map(|snapshot| apply_confirmed_youtube_ratings(&self.confirmed_youtube_ratings, snapshot)), false)
        }
    }

    pub fn record_confirmed_youtube_rating(&mut self, id: String, status: catalog::LikeStatus, row: Option<EntityTrack>,
                                            liked_at_ms: Option<u64>) {
        if LikedSource::from_track_id(&id) != LikedSource::YouTube { return; }
        let dates_changed = if status == catalog::LikeStatus::Like {
            liked_at_ms.is_some_and(|date| self.liked_dates.note_youtube_like(id.clone(), date))
        } else {
            self.liked_dates.youtube.remove(&id).is_some()
        };
        let rating = if status == catalog::LikeStatus::Like {
            let row = row.filter(|row| row.track.id == id).map(Box::new);
            ConfirmedYoutubeRating::Like(row)
        } else {
            ConfirmedYoutubeRating::Remove
        };
        self.confirmed_youtube_ratings.retain(|(previous, _)| previous != &id);
        self.confirmed_youtube_ratings.push((id, rating));
        let (snapshot, online) = self.liked_projection();
        self.liked_projection = snapshot.map(|snapshot| (self.confirmed_youtube_liked_projection(snapshot), online));
        if !self.restore_liked_projection() && dates_changed {
            self.refresh_youtube_liked_orders();
        }
    }

    pub fn reset_youtube_liked_session(&mut self) {
        self.confirmed_youtube_ratings.clear();
        self.liked_dates.youtube.clear();
        self.youtube_liked_recovery = None;
        self.liked_projection = None;
        for view in &mut self.views {
            if let Data::LikedSongs { page, network_loaded, order, .. } = &mut view.data {
                *page = None;
                *network_loaded = false;
                *order = Vec::new();
            }
        }
        self.restore_liked_projection();
    }

    pub fn reconcile_confirmed_youtube_ratings(&mut self, snapshot: &PlaylistPage) {
        let ids: HashSet<_> = snapshot.tracks.iter().map(|row| row.track.id.as_str()).collect();
        let pending: HashSet<_> = self.confirmed_youtube_ratings.iter().filter_map(|(id, rating)|
            matches!(rating, ConfirmedYoutubeRating::Like(_)).then_some(id.as_str())).collect();
        self.liked_dates.youtube.retain(|id, _| ids.contains(id.as_str()) || pending.contains(id.as_str()));
        self.confirmed_youtube_ratings.retain(|(id, rating)| match rating {
            ConfirmedYoutubeRating::Like(_) => !ids.contains(id.as_str()),
            ConfirmedYoutubeRating::Remove => ids.contains(id.as_str()),
        });
    }

    pub fn rating_track(&self, id: &str) -> Option<&EntityTrack> {
        let tracks = match &self.views.last()?.data {
            Data::Album { detail: Some(detail), .. } => Some(detail.tracks.as_slice()),
            Data::Playlist { page: Some(page), .. } => Some(page.tracks.as_slice()),
            Data::LikedSongs { page: Some(page), .. } => Some(page.tracks.as_slice()),
            Data::Artist { profile: Some(ArtistProfile::Artist(detail)), .. } =>
                detail.top_songs.iter().chain(&detail.videos_preview).find(|row| row.track.id == id).map(std::slice::from_ref),
            Data::Artist { profile: Some(ArtistProfile::Channel(detail)), .. } => Some(detail.videos_preview.as_slice()),
            Data::List(list) => list.items.iter().filter_map(as_track).find(|row| row.track.id == id).map(std::slice::from_ref),
            _ => None,
        }?;
        tracks.iter().find(|row| row.track.id == id)
    }

    pub(crate) fn collection_pin_target(&self) -> Option<CollectionPinTarget<'_>> {
        let target = match &self.views.last()?.data {
            Data::Album { id, detail: Some(detail), yandex: None } => CollectionPinTarget {
                id, alias: detail.audio_playlist_id.as_deref().or_else(|| (detail.id != *id).then_some(detail.id.as_str())),
                album: true, title: &detail.title, pinned: detail.is_pinned == Some(true), feedback: &detail.feedback,
            },
            Data::Playlist { id, page: Some(page), yandex: None, .. } => CollectionPinTarget {
                id, alias: (page.id != *id).then_some(page.id.as_str()), album: false,
                title: &page.title, pinned: page.is_pinned == Some(true), feedback: &page.feedback,
            },
            _ => return None,
        };
        catalog::youtube_resource_id(target.id).then_some(target)
    }

    pub(crate) fn update_collection_pin(
        &mut self, id: &str, alias: Option<&str>, album: bool, pinned: bool,
        feedback: Result<&catalog::HomeFeedback, catalog::HomeFeedbackAction>,
    ) {
        let matches = |candidate: &str| same_collection_pin_id(candidate, id)
            || alias.is_some_and(|alias| same_collection_pin_id(candidate, alias));
        for view in self.views.iter_mut().chain(self.parked.values_mut().flatten()) {
            let (field, actions) = match &mut view.data {
                Data::Album { id: current, detail: Some(detail), yandex: None } if album
                    && (matches(current) || matches(&detail.id) || detail.audio_playlist_id.as_deref().is_some_and(matches)) =>
                        (&mut detail.is_pinned, &mut detail.feedback),
                Data::Playlist { id: current, page: Some(page), yandex: None, .. } if !album
                    && (matches(current) || matches(&page.id)) =>
                        (&mut page.is_pinned, &mut page.feedback),
                _ => continue,
            };
            *field = Some(pinned);
            match feedback {
                Ok(next) => *actions = next.clone(),
                Err(action) => actions.remove_action(action),
            }
        }
    }

    pub fn current_album_id(&self) -> Option<&str> {
        match &self.views.last()?.data {
            Data::Album { id, .. } => Some(id.as_str()),
            _ => None,
        }
    }

    pub fn set_soundcloud_likes(&mut self, likes: Option<&[crate::sc_likes::LikedTrack]>) {
        let availability = self.liked_source_availability.unwrap_or([true; 3]);
        let soundcloud_enabled = self.liked_source_availability
            .is_some_and(|available| available[LikedSource::SoundCloud.index()]);
        let mut dated = Vec::new();
        let mut undated = Vec::new();
        let mut dates = HashMap::new();
        for entry in likes.into_iter().flatten() {
            if let Some(at) = entry.liked_at_ms.filter(|at| *at > 0) {
                dated.push((at, &entry.row));
                dates.insert(entry.row.track.id.clone(), at);
            } else {
                undated.push(&entry.row);
            }
        }
        dated.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        let dates_changed = dates != self.liked_dates.soundcloud;
        if dates_changed {
            self.liked_dates.soundcloud = dates;
        }
        for view in &mut self.views {
            let Data::LikedSongs { page, filter, sort, reversed, sources, order, .. } = &mut view.data else {
                continue;
            };
            let reset_sources = !sources.iter().zip(availability).any(|(enabled, available)| *enabled && available);
            if reset_sources {
                sources[LikedSource::YouTube.index()] = true;
            }
            if page.is_none() && (soundcloud_enabled || likes.is_some()) {
                *page = Some(Arc::new(empty_liked_page()));
            }
            if let Some(page) = page {
                let expected = dated.iter().map(|(_, row)| *row).chain(undated.iter().copied());
                let existing = page.tracks.iter().filter(|row| crate::sc_likes::is_track_id(&row.track.id));
                let same_layout = page.tracks.iter().take(dated.len()).eq(dated.iter().map(|(_, row)| *row))
                    && page.tracks.iter().rev().take(undated.len()).eq(undated.iter().rev().copied());
                if same_layout && existing.eq(expected) {
                    if reset_sources || dates_changed {
                        *order = compute_liked_order_with_dates(&page.tracks, filter, *sort, *reversed, *sources, &self.liked_dates);
                    }
                    continue;
                }
                let page = Arc::make_mut(page);
                page.tracks.retain(|row| !crate::sc_likes::is_track_id(&row.track.id));
                page.tracks.splice(..0, dated.iter().map(|(_, row)| (**row).clone()));
                page.tracks.extend(undated.iter().map(|row| (**row).clone()));
                *order = compute_liked_order_with_dates(&page.tracks, filter, *sort, *reversed, *sources, &self.liked_dates);
            }
        }
        self.cache_active_liked_projection();
    }

    pub fn set_liked_source_availability(&mut self, soundcloud: bool, yandex: bool) {
        self.liked_source_availability = Some([true, soundcloud, yandex]);
    }

    pub(crate) fn set_yandex_likes(&mut self, rows: &[EntityTrack], dates: &HashMap<String, u64>) {
        let dates_changed = *dates != self.liked_dates.yandex;
        if dates_changed {
            self.liked_dates.yandex = dates.clone();
        }
        let (snapshot, online) = self.liked_projection();
        let rows_same = snapshot.as_ref().map_or_else(|| rows.is_empty(), |page| {
            page.tracks.iter().filter(|row| LikedSource::from_track_id(&row.track.id) == LikedSource::Yandex)
                .eq(rows)
        });
        if rows_same {
            if dates_changed {
                for view in &mut self.views {
                    if let Data::LikedSongs { page: Some(page), filter, sort, reversed, sources, order, .. } = &mut view.data {
                        *order = compute_liked_order_with_dates(&page.tracks, filter, *sort, *reversed, *sources, &self.liked_dates);
                    }
                }
            }
            return;
        }
        let mut page = snapshot.unwrap_or_else(|| Arc::new(empty_liked_page()));
        let tracks = &mut Arc::make_mut(&mut page).tracks;
        tracks.retain(|row| LikedSource::from_track_id(&row.track.id) != LikedSource::Yandex);
        tracks.extend_from_slice(rows);
        self.liked_projection = Some((page, online));
        self.restore_liked_projection();
    }

    pub(crate) fn merge_yandex_like_dates(&mut self, dates: &HashMap<String, u64>) {
        let mut changed = false;
        for (id, &ms) in dates {
            if ms > 0 {
                if let std::collections::hash_map::Entry::Vacant(slot) = self.liked_dates.yandex.entry(id.clone()) {
                    slot.insert(ms);
                    changed = true;
                }
            }
        }
        if changed {
            for view in &mut self.views {
                if let Data::LikedSongs { page: Some(page), filter, sort, reversed, sources, order, .. } = &mut view.data {
                    *order = compute_liked_order_with_dates(&page.tracks, filter, *sort, *reversed, *sources, &self.liked_dates);
                }
            }
        }
    }

    pub fn set_sc_import_visible(&mut self, visible: bool) {
        self.sc_import_visible = visible;
    }

    pub fn current_artist_id(&self) -> Option<&str> {
        match &self.views.last()?.data {
            Data::Artist { id, .. } => Some(id.as_str()),
            _ => None,
        }
    }

    pub fn set_artist_subscribed(&mut self, channel_id: &str, subscribed: bool) {
        for view in &mut self.views {
            let mut lost_subscription = false;
            if let Data::Artist { profile: Some(profile), .. } = &mut view.data {
                match profile {
                    ArtistProfile::Artist(detail) => {
                        if detail.channel_id.as_deref() == Some(channel_id) {
                            lost_subscription = detail.subscribed && !subscribed;
                            detail.subscribed = subscribed;
                        }
                    }
                    ArtistProfile::Channel(detail) => {
                        if detail.channel_id == channel_id {
                            detail.subscribed = subscribed;
                        }
                    }
                }
            }
            if lost_subscription && view.request.as_ref().is_some_and(|request| matches!(request.target, Target::PrefetchSongs)) {
                Self::cancel_view(view);
                if let Data::Artist { songs_prefetch, .. } = &mut view.data {
                    *songs_prefetch = SongsPrefetch::Attempted;
                }
            }
        }
    }

    pub fn set_album_like_status(&mut self, album_id: &str, status: Option<String>) {
        for view in &mut self.views {
            if let Data::Album { id, detail: Some(detail), .. } = &mut view.data {
                if id == album_id || detail.audio_playlist_id.as_deref() == Some(album_id) {
                    detail.like_status = status.clone();
                }
            }
        }
    }

    pub fn current_tracks(&self, list: TrackList) -> Vec<Track> {
        self.current_entity_tracks(list).into_iter().map(|row| row.track.clone()).collect()
    }

    pub fn current_liked_rows(&self) -> impl Iterator<Item = &EntityTrack> {
        self.views.last().and_then(|view| match &view.data {
            Data::LikedSongs { page: Some(page), order, .. } => Some((page, order)),
            _ => None,
        }).into_iter().flat_map(|(page, order)| {
            order.iter().filter_map(|&index| page.tracks.get(index))
        }).filter(|row| row.is_available != Some(false))
    }

    pub fn current_entity_tracks(&self, list: TrackList) -> Vec<&EntityTrack> {
        let Some(view) = self.views.last() else { return Vec::new() };
        match (list, &view.data) {
            (TrackList::Album, Data::Album { detail: Some(detail), .. }) => {
                available_entity_tracks(detail.tracks.iter())
            }
            (TrackList::TopSongs, Data::Artist { profile: Some(ArtistProfile::Artist(detail)), .. }) => {
                available_entity_tracks(detail.top_songs.iter())
            }
            (TrackList::ArtistVideos, Data::Artist { profile: Some(ArtistProfile::Artist(detail)), .. }) => {
                available_entity_tracks(detail.videos_preview.iter())
            }
            (TrackList::ChannelVideos, Data::Artist { profile: Some(ArtistProfile::Channel(detail)), .. }) => {
                available_entity_tracks(detail.videos_preview.iter())
            }
            (requested, Data::List(page)) if requested == page.list => {
                available_entity_tracks(page.tracks().iter())
            }
            (TrackList::Playlist, Data::Playlist { page: Some(page), .. }) => {
                available_entity_tracks(page.tracks.iter())
            }
            (TrackList::LikedSongs, Data::LikedSongs { .. }) => self.current_liked_rows().collect(),
            _ => Vec::new(),
        }
    }

    pub fn artist_song_batch(
        &self,
        list: TrackList,
        selected: usize,
        playable: impl FnMut(&Track) -> bool,
    ) -> Option<(Vec<EntityTrack>, usize)> {
        let view = self.views.last()?;
        let (rows, start) = match (list, &view.data) {
            (TrackList::TopSongs, Data::Artist { profile: Some(ArtistProfile::Artist(detail)), .. }) =>
                select_artist_song_batch(detail.top_songs.iter().take(ARTIST_PREVIEW_SONGS), selected, playable),
            (TrackList::AllSongs, Data::List(page)) if page.list == TrackList::AllSongs =>
                select_artist_song_batch(page.tracks().iter(), selected, playable),
            _ => None,
        }?;
        Some((rows.into_iter().cloned().collect(), start))
    }

    pub fn collection_song_batch(
        &self,
        list: TrackList,
        selected: usize,
        playable: impl FnMut(&Track) -> bool,
    ) -> Option<(Vec<&EntityTrack>, usize)> {
        let view = self.views.last()?;
        match (list, &view.data) {
            (TrackList::Album, Data::Album { detail: Some(detail), .. }) =>
                select_artist_song_batch(detail.tracks.iter(), selected, playable),
            (TrackList::Playlist, Data::Playlist { page: Some(page), .. }) =>
                select_artist_song_batch(page.tracks.iter(), selected, playable),
            (TrackList::LikedSongs, Data::LikedSongs { page: Some(page), order, .. }) =>
                select_artist_song_batch(order.iter().filter_map(|&index| page.tracks.get(index)), selected, playable),
            _ => None,
        }
    }

    #[cfg(test)]
    fn pending_liked_continuation(&self) -> bool {
        self.views.last().and_then(|view| view.request.as_ref())
            .is_some_and(|request| matches!(request.target, Target::MoreLiked))
    }

    pub fn pending_liked_snapshot(&self) -> bool {
        self.views.last().is_some_and(|view| matches!(view.data, Data::LikedSongs { .. })
            && view.request.as_ref().is_some_and(|request| matches!(request.target, Target::Root | Target::MoreLiked)))
    }

    /// Возвращает все доступные треки активной страницы (для ShuffleAll).
    pub fn active_playable_tracks(&self) -> Vec<Track> {
        let Some(view) = self.views.last() else { return Vec::new() };
        match &view.data {
            Data::Album { .. } => self.current_tracks(TrackList::Album),
            Data::Artist { profile: Some(ArtistProfile::Artist(_)), .. } => {
                self.current_tracks(TrackList::TopSongs)
            }
            Data::Artist { profile: Some(ArtistProfile::Channel(_)), .. } => {
                self.current_tracks(TrackList::ChannelVideos)
            }
            Data::List(list) => self.current_tracks(list.list),
            Data::Playlist { .. } => self.current_tracks(TrackList::Playlist),
            Data::LikedSongs { .. } => self.current_tracks(TrackList::LikedSongs),
            Data::Discography(_) | Data::Artist { profile: None, .. } => Vec::new(),
        }
    }

    pub fn scroll_target(&self) -> Option<(iced::widget::Id, f32)> {
        let kind = self.current_kind()?;
        let view = self.views.last()?;
        if view.restore_compacted_scroll { return None; }
        Some((crate::entity_view::scroll_id(kind, view.id), view.scroll_offset()))
    }

    pub fn protects_scroll_on_back(&self) -> bool {
        self.views.last().is_some_and(|view| view.scroll_offset() > 0.0)
    }

    pub fn take_reloaded_scroll(&mut self) -> bool {
        let Some(view) = self.views.last_mut() else { return false; };
        if view.restorable_root_rows().is_none() { return false; }
        std::mem::take(&mut view.restore_compacted_scroll)
    }

    fn trim_inactive_roots(&mut self) {
        // Оставляем текущую страницу и прямого родителя для быстрого Back.
        let inactive = self.views.len().saturating_sub(2);
        let mut candidates: Vec<_> = self.views[..inactive].iter_mut()
            .chain(self.parked.values_mut().flat_map(|views| views.iter_mut()))
            .filter_map(|view| view.restorable_root_rows().map(|rows| (view, rows)))
            .collect();
        candidates.sort_unstable_by_key(|(view, _)| std::cmp::Reverse(view.id));
        let mut retained_pages = 0;
        let mut retained_rows: usize = 0;
        for (view, rows) in candidates {
            if retained_pages < RETAINED_ROOT_MODELS && retained_rows.saturating_add(rows) <= RETAINED_ROOT_ROWS {
                retained_pages += 1;
                retained_rows += rows;
            } else {
                view.compact_root();
            }
        }
    }

    fn id(&mut self) -> u64 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }

    fn cancel_view(view: &mut View) {
        if let Some(active) = view.request.take() {
            active.call.cancel();
            if matches!(active.target, Target::PrefetchSongs) {
                if let Data::Artist { songs_prefetch, .. } = &mut view.data {
                    *songs_prefetch = SongsPrefetch::Idle;
                }
            }
        }
    }

    fn cancel_active(&mut self) {
        if let Some(view) = self.views.last_mut() {
            Self::cancel_view(view);
        }
    }

    pub fn park(&mut self, instance: u64) {
        if self.views.is_empty() { return; }
        self.cancel_active();
        for view in &mut self.views {
            if let Data::LikedSongs { page, order, .. } = &mut view.data {
                *page = None;
                *order = Vec::new();
            }
        }
        self.parked.insert(instance, std::mem::take(&mut self.views));
        self.trim_inactive_roots();
    }

    pub fn playlist_id(&self) -> Option<&str> {
        match &self.views.last()?.data {
            Data::Playlist { id, .. } => Some(id),
            _ => None,
        }
    }

    pub fn rename_playlist(&mut self, playlist_id: &str, new_title: &str) {
        for view in &mut self.views {
            let Data::Playlist { id, title, page, yandex: None } = &mut view.data else { continue };
            if id == playlist_id || page.as_ref().is_some_and(|page| page.id == playlist_id) {
                *title = new_title.to_owned();
                if let Some(page) = page {
                    page.title.clone_from(title);
                }
            }
        }
    }

    pub fn forget_playlist(&mut self, id: &str) -> Vec<u64> {
        let remove = |view: &mut View| {
            if matches!(&view.data, Data::Playlist { id: current, .. } if current == id) {
                Self::cancel_view(view);
                false
            } else {
                true
            }
        };
        self.views.retain_mut(remove);
        let mut removed = Vec::new();
        self.parked.retain(|instance, views| {
            views.retain_mut(remove);
            if views.is_empty() {
                removed.push(*instance);
            }
            !views.is_empty()
        });
        removed
    }

    pub fn is_parked(&self, instance: u64) -> bool {
        self.parked.contains_key(&instance)
    }

    pub fn discard(&mut self, instance: u64) {
        self.parked.remove(&instance);
    }

    pub fn resume(&mut self, instance: u64) {
        if let Some(views) = self.parked.remove(&instance) {
            self.views = views;
            self.restore_liked_projection();
        }
    }

    fn restore_liked_projection(&mut self) -> bool {
        let (snapshot, online) = self.liked_projection();
        let Some(view) = self.views.last_mut() else { return false; };
        if let Data::LikedSongs { page, network_loaded, filter, sort, reversed, sources, order } = &mut view.data {
            if online && view.error.as_deref() == Some(crate::YOUTUBE_LIKES_DISCONNECTED) {
                view.error = None;
            }
            let unchanged = match (page.as_ref(), snapshot.as_ref()) {
                (Some(current), Some(latest)) => Arc::ptr_eq(current, latest),
                (None, None) => true,
                _ => false,
            };
            if unchanged && *network_loaded == online { return false; }
            *order = snapshot.as_ref().map_or_else(Vec::new, |page|
                compute_liked_order_with_dates(&page.tracks, filter, *sort, *reversed, *sources, &self.liked_dates));
            *page = snapshot;
            *network_loaded = online;
            return true;
        }
        false
    }

    pub fn resume_request(&mut self) -> Option<Request> {
        let view = self.views.last()?;
        if view.request.is_some() || view.error.is_some() { return None; }
        match view.data {
            Data::Album { detail: None, .. } | Data::Artist { profile: None, .. }
            | Data::Playlist { page: None, .. } | Data::LikedSongs { network_loaded: false, .. } => self.begin_root(),
            Data::List(ref list) if list.list == TrackList::AllSongs && !list.source.loaded => self.begin_list(),
            Data::Artist { profile: Some(_), .. } => self.prefetch_artist_songs().or_else(|| self.prefetch_artist_releases()),
            Data::Discography(_) => self.prefetch_artist_releases(),
            _ => None,
        }
    }

    pub fn clear(&mut self) {
        for view in &mut self.views {
            Self::cancel_view(view);
        }
        self.views.clear();
        self.parked.clear();
        self.outgoing = None;
        self.liked_projection = None;
        self.youtube_liked_recovery = None;
        self.confirmed_youtube_ratings.clear();
    }

    pub fn open_yandex_collection(&mut self, item: HomeItem) -> Option<Request> {
        let id = crate::yandex_collection::collection_id(&item)?;
        let data = if item.item_type == "playlist" {
            Data::Playlist { id, title: item.title.clone(), page: None, yandex: Some(Box::new(item)) }
        } else {
            Data::Album { id, detail: None, yandex: Some(Box::new(item)) }
        };
        self.push_loaded(data);
        self.begin_root()
    }

    pub fn open_album(&mut self, id: String) -> Option<Request> {
        if id.trim().is_empty() || crate::yandex_collection::is_yandex_id(&id) {
            return None;
        }
        let id = catalog::soundcloud_entity_url(&id, SoundCloudEntityKind::Album).unwrap_or(id);
        if matches!(self.views.last().map(|view| &view.data), Some(Data::Album { id: current, .. }) if *current == id) {
            return self.refresh();
        }
        self.cancel_active();
        let identity = Identity { view: self.id(), request: self.id() };
        let call = CatalogCall::new();
        self.views.push(View {
            id: identity.view,
            data: Data::Album { id: id.clone(), detail: None, yandex: None },
            request: Some(ActiveRequest { id: identity.request, target: Target::Root, call: call.clone() }),
            error: None,
            viewport: Viewport::default(),
            used_continuations: HashSet::new(),
            raw_scroll_offset: None,
            restore_compacted_scroll: false,
        });
        self.trim_inactive_roots();
        Some(Request::Album { identity, id, call })
    }

    pub fn open_artist(&mut self, id: String) -> Option<Request> {
        if id.trim().is_empty() || crate::yandex_collection::is_yandex_id(&id) {
            return None;
        }
        let id = catalog::soundcloud_entity_url(&id, SoundCloudEntityKind::Artist).unwrap_or(id);
        if matches!(self.views.last().map(|view| &view.data), Some(Data::Artist { id: current, .. }) if *current == id) {
            return self.begin_root();
        }
        self.cancel_active();
        let identity = Identity { view: self.id(), request: self.id() };
        let call = CatalogCall::new();
        self.views.push(View {
            id: identity.view,
            data: Data::Artist { id: id.clone(), profile: None, about_expanded: false,
                carousels: Default::default(), songs_prefetch: SongsPrefetch::Idle, songs_likes_only: false, releases: None },
            request: Some(ActiveRequest { id: identity.request, target: Target::Root, call: call.clone() }),
            error: None,
            viewport: Viewport::default(),
            used_continuations: HashSet::new(),
            raw_scroll_offset: None,
            restore_compacted_scroll: false,
        });
        self.trim_inactive_roots();
        Some(Request::Artist { identity, id, call })
    }

    pub fn open_playlist(&mut self, id: String, title: String) -> Option<Request> {
        let trimmed = id.trim();
        if trimmed.is_empty() || crate::yandex_collection::is_yandex_id(trimmed) {
            return None;
        }
        if matches!(trimmed, "LM" | "VLLM") {
            return self.open_liked_songs();
        }
        let id = catalog::soundcloud_entity_url(trimmed, SoundCloudEntityKind::Playlist).unwrap_or_else(|| trimmed.to_owned());
        if self.playlist_id() == Some(id.as_str()) {
            return self.refresh();
        }
        self.cancel_active();
        let identity = Identity { view: self.id(), request: self.id() };
        let call = CatalogCall::new();
        self.views.push(View {
            id: identity.view,
            data: Data::Playlist { id: id.clone(), title, page: None, yandex: None },
            request: Some(ActiveRequest { id: identity.request, target: Target::Root, call: call.clone() }),
            error: None,
            viewport: Viewport::default(),
            used_continuations: HashSet::new(),
            raw_scroll_offset: None,
            restore_compacted_scroll: false,
        });
        self.trim_inactive_roots();
        Some(Request::Playlist { identity, id, continuation: None, call })
    }

    pub fn open_liked_songs(&mut self) -> Option<Request> {
        if self.current_kind() == Some(PageKind::LikedSongs) {
            return self.refresh();
        }
        self.cancel_active();
        let identity = Identity { view: self.id(), request: self.id() };
        let call = CatalogCall::new();
        let (fallback, network_loaded) = self.liked_projection();
        let order = fallback.as_ref().map_or_else(Vec::new, |page| {
            compute_liked_order_with_dates(&page.tracks, "", LikedSort::Default, false, [true; 3], &self.liked_dates)
        });
        self.views.push(View {
            id: identity.view,
            data: Data::LikedSongs {
                page: fallback,
                network_loaded,
                filter: String::new(),
                sort: LikedSort::Default,
                reversed: false,
                sources: [true, true, true],
                order,
            },
            request: Some(ActiveRequest { id: identity.request, target: Target::Root, call: call.clone() }),
            error: None,
            viewport: Viewport::default(),
            used_continuations: HashSet::new(),
            raw_scroll_offset: None,
            restore_compacted_scroll: false,
        });
        self.trim_inactive_roots();
        Some(Request::LikedSongs { identity, continuation: None, call, refresh: false })
    }

    pub fn refresh(&mut self) -> Option<Request> {
        let view = self.views.last_mut()?;
        if let Data::Artist { profile, songs_prefetch, releases, .. } = &mut view.data {
            *songs_prefetch = SongsPrefetch::Idle;
            *releases = match profile.as_ref() {
                Some(ArtistProfile::Artist(detail)) => Discography::for_artist(detail, None),
                _ => None,
            };
        }
        let mut request = self.begin_root()?;
        if let Request::LikedSongs { refresh, .. } = &mut request {
            *refresh = true;
        }
        Some(request)
    }

    fn begin_root(&mut self) -> Option<Request> {
        self.cancel_active();
        let view_id = self.views.last()?.id;
        let request_id = self.id();
        let identity = Identity { view: view_id, request: request_id };
        let call = CatalogCall::new();
        let req = match &self.views.last()?.data {
            Data::Album { yandex: Some(item), .. } | Data::Playlist { yandex: Some(item), .. } => {
                Request::YandexCollection { identity, item: item.clone(), call: call.clone() }
            }
            Data::Album { id, .. } => Request::Album { identity, id: id.clone(), call: call.clone() },
            Data::Artist { id, .. } => Request::Artist { identity, id: id.clone(), call: call.clone() },
            Data::Playlist { id, .. } => Request::Playlist {
                identity,
                id: id.clone(),
                continuation: None,
                call: call.clone(),
            },
            Data::LikedSongs { .. } => Request::LikedSongs {
                identity,
                continuation: None,
                call: call.clone(),
                refresh: false,
            },
            _ => return None,
        };
        let view = self.views.last_mut()?;
        view.error = None;
        view.request = Some(ActiveRequest { id: identity.request, target: Target::Root, call });
        Some(req)
    }

    fn begin_playlist_more(&mut self) -> Option<Request> {
        let request_id = self.id();
        let view = self.views.last_mut()?;
        if view.request.is_some() {
            return None;
        }
        let Data::Playlist { id, page: Some(page), yandex: None, .. } = &view.data else { return None };
        let continuation = page.continuation.clone()?;
        let identity = Identity { view: view.id, request: request_id };
        let call = CatalogCall::new();
        let id = id.clone();
        view.error = None;
        view.request = Some(ActiveRequest { id: request_id, target: Target::MorePlaylist, call: call.clone() });
        Some(Request::Playlist {
            identity,
            id,
            continuation: Some(continuation),
            call,
        })
    }

    fn begin_liked_more(&mut self) -> Option<Request> {
        let request_id = self.id();
        let view = self.views.last_mut()?;
        if view.request.is_some() {
            return None;
        }
        let Data::LikedSongs { page: Some(page), .. } = &view.data else { return None };
        let continuation = page.continuation.clone()?;
        let identity = Identity { view: view.id, request: request_id };
        let call = CatalogCall::new();
        view.error = None;
        view.request = Some(ActiveRequest { id: request_id, target: Target::MoreLiked, call: call.clone() });
        Some(Request::LikedSongs {
            identity,
            continuation: Some(continuation),
            call,
            refresh: false,
        })
    }

    fn push_loaded(&mut self, data: Data) {
        self.cancel_active();
        let id = self.id();
        self.views.push(View {
            id,
            data,
            request: None,
            error: None,
            viewport: Viewport::default(),
            used_continuations: HashSet::new(),
            raw_scroll_offset: None,
            restore_compacted_scroll: false,
        });
        self.trim_inactive_roots();
    }

    fn artist(&self) -> Option<&ArtistDetail> {
        match &self.views.last()?.data {
            Data::Artist { profile: Some(ArtistProfile::Artist(detail)), .. } => Some(detail),
            _ => None,
        }
    }

    pub fn prefetch_artist_songs(&mut self) -> Option<Request> {
        let request = self.id();
        let view = self.views.last_mut()?;
        if view.request.is_some() || view.error.is_some() { return None; }
        let Data::Artist { id, profile: Some(ArtistProfile::Artist(detail)), songs_prefetch, .. } = &mut view.data else { return None; };
        if !matches!(songs_prefetch, SongsPrefetch::Idle) || catalog::is_soundcloud_url(id)
            || LikedSource::from_track_id(id) != LikedSource::YouTube
            || !detail.top_songs.iter().take(ARTIST_PREVIEW_SONGS).any(|row| {
                row.duration.as_deref().is_none_or(|value| value.trim().is_empty())
                    && row.track.duration.as_deref().is_none_or(|value| value.trim().is_empty())
            }) { return None; }
        let id = clean(detail.see_all_songs_id.clone())?;
        let mut source = Browse::remote(Some(id), detail.see_all_songs_params.clone());
        let (next, call) = Self::source_request(view.id, &mut source, request, false)?;
        *songs_prefetch = SongsPrefetch::Attempted;
        view.request = Some(ActiveRequest { id: request, target: Target::PrefetchSongs, call });
        Some(next)
    }

    fn open_songs(&mut self) -> Option<Request> {
        let parent = self.views.last_mut()?;
        let Data::Artist { id: artist_id, profile: Some(ArtistProfile::Artist(detail)), songs_prefetch, songs_likes_only, .. } = &parent.data else { return None; };
        let id = clean(detail.see_all_songs_id.clone());
        if id.is_none() && detail.top_songs.len() <= ARTIST_PREVIEW_SONGS {
            return None;
        }
        let mut source = Browse::remote(id.clone(), detail.see_all_songs_params.clone());
        let has_cached = matches!(songs_prefetch, SongsPrefetch::Ready(_));
        let items = if let SongsPrefetch::Ready(page) = songs_prefetch {
            source.loaded = true;
            source.continuation.clone_from(&page.continuation);
            page.items.clone()
        } else {
            Vec::new()
        };
        let data = Data::List(ListData {
            title: detail.name.clone(),
            subtitle: "All songs",
            kind: PageKind::Songs,
            list: TrackList::AllSongs,
            items,
            source,
            artist_songs: ArtistSongFilter {
                artist_id: Some(artist_id.clone()), preview: detail.top_songs.clone(), liked_order: songs_likes_only.then(Vec::new),
            },
        });
        let pending = if parent.request.as_ref().is_some_and(|request| matches!(request.target, Target::PrefetchSongs)) {
            parent.request.take().map(|request| ActiveRequest { target: Target::InheritedSongs(parent.id), ..request })
        } else { None };
        self.push_loaded(data);
        if let Some(pending) = pending {
            self.views.last_mut().unwrap().request = Some(pending);
            None
        } else if has_cached {
            None
        } else {
            self.begin_list()
        }
    }

    fn open_videos(&mut self) -> Option<Request> {
        let (title, id, preview, list, cached) = match &self.views.last()?.data {
            Data::Artist { profile: Some(ArtistProfile::Artist(detail)), .. } => (
                detail.name.clone(),
                clean(detail.videos_id.clone()),
                &detail.videos_preview,
                TrackList::ArtistVideos,
                None,
            ),
            Data::Artist { profile: Some(ArtistProfile::Channel(detail)), .. } => (
                detail.name.clone(),
                clean(detail.videos_id.clone()),
                &detail.videos_preview,
                TrackList::ChannelVideos,
                detail.video_tail.as_deref(),
            ),
            _ => return None,
        };
        if id.is_none() && preview.len() <= PREVIEW_ITEMS {
            return None;
        }
        let mut source = Browse::remote(id, None);
        let mut items = Vec::new();
        if source.id.is_none() || cached.is_some() {
            items.extend(preview.iter().cloned().map(ArtistSongsItem::Track));
        }
        if let Some(tail) = cached {
            source.loaded = true;
            source.continuation.clone_from(&tail.continuation);
            items.extend_from_slice(&tail.items);
        }
        let needs_fetch = items.is_empty();
        self.push_loaded(Data::List(ListData {
            title,
            subtitle: "All videos",
            kind: PageKind::Videos,
            list,
            items,
            source,
            artist_songs: ArtistSongFilter::default(),
        }));
        if needs_fetch { self.begin_list() } else { None }
    }

    fn open_discography(&mut self) -> Option<Request> {
        let parent = self.views.last_mut()?;
        let Data::Artist { releases: Some(releases), .. } = &parent.data else { return None; };
        let mut discography = releases.clone();
        discography.kind = discography.first_kind();
        // Ошибка фонового запроса не переносится на первое явное открытие списка.
        discography.albums.error = None;
        discography.singles.error = None;
        let pending = match parent.request.as_ref().map(|request| request.target) {
            Some(Target::PrefetchReleases(albums, origin)) => parent.request.take().map(|request| ActiveRequest {
                target: Target::InheritedReleases(albums, origin), ..request
            }),
            _ => None,
        };
        self.push_loaded(Data::Discography(discography));
        if let Some(pending) = pending {
            self.views.last_mut().unwrap().request = Some(pending);
            None
        } else {
            self.prefetch_artist_releases()
        }
    }

    pub fn prefetch_artist_releases(&mut self) -> Option<Request> {
        let request = self.id();
        let view = self.views.last_mut()?;
        if view.request.is_some() || view.error.is_some() { return None; }
        let (source, target) = match &mut view.data {
            Data::Artist { id, releases: Some(releases), .. }
                if !catalog::is_soundcloud_url(id) && LikedSource::from_track_id(id) == LikedSource::YouTube => {
                let albums = releases.albums.needs_first_page();
                let source = if albums { &mut releases.albums } else { &mut releases.singles };
                (source, Target::PrefetchReleases(albums, view.id))
            }
            Data::Discography(releases) => {
                let albums = releases.kind == ReleaseKind::Album;
                let source = if albums { &mut releases.albums } else { &mut releases.singles };
                (source, Target::Releases(albums))
            }
            _ => return None,
        };
        if !source.needs_first_page() { return None; }
        let (next, call) = Self::source_request(view.id, source, request, true)?;
        view.request = Some(ActiveRequest { id: request, target, call });
        Some(next)
    }

    fn source_request(view: u64, source: &mut Browse, request: u64, releases: bool) -> Option<(Request, CatalogCall)> {
        let continuation = if source.loaded { source.continuation.clone() } else { None };
        if source.loaded && continuation.is_none() {
            return None;
        }
        let browse_id = source.id.clone()?;
        let identity = Identity { view, request };
        let call = CatalogCall::new();
        source.error = None;
        Some((
            Request::Songs {
                identity,
                browse_id,
                params: source.params.clone(),
                continuation,
                releases,
                call: call.clone(),
            },
            call,
        ))
    }

    fn begin_list(&mut self) -> Option<Request> {
        let request = self.id();
        let view = self.views.last_mut()?;
        if view.request.is_some() {
            return None;
        }
        let (next, call) = {
            let Data::List(list) = &mut view.data else { return None };
            if list.source.loaded && list.artist_songs.liked_order.is_some() { return None; }
            Self::source_request(view.id, &mut list.source, request, false)?
        };
        view.error = None;
        view.request = Some(ActiveRequest { id: request, target: Target::List, call });
        Some(next)
    }

    fn begin_releases(&mut self) -> Option<Request> {
        let request = self.id();
        let view = self.views.last_mut()?;
        if view.request.is_some() {
            return None;
        }
        let (next, call, target) = {
            let Data::Discography(discography) = &mut view.data else { return None };
            let albums = discography.kind == ReleaseKind::Album;
            let source = if albums { &mut discography.albums } else { &mut discography.singles };
            let (next, call) = Self::source_request(view.id, source, request, true)?;
            (next, call, Target::Releases(albums))
        };
        view.error = None;
        view.request = Some(ActiveRequest { id: request, target, call });
        Some(next)
    }

    fn retry(&mut self) -> Option<Request> {
        if self.is_yandex_collection() { return self.begin_root(); }
        match &self.views.last()?.data {
            Data::List(_) => return self.begin_list(),
            Data::Discography(_) => return self.begin_releases(),
            Data::Playlist { page: Some(_), .. } => return self.begin_playlist_more(),
            Data::LikedSongs { page: Some(_), network_loaded: true, .. } => return self.begin_liked_more(),
            _ => {}
        }
        self.begin_root()
    }

    pub fn back(&mut self) -> bool {
        if let Some(mut view) = self.views.pop() {
            if let Some(parent) = self.views.last_mut() {
                let target = match view.request.as_ref().map(|request| request.target) {
                    Some(Target::InheritedSongs(origin)) if parent.id == origin => Some(Target::PrefetchSongs),
                    Some(Target::InheritedReleases(albums, origin)) if matches!(parent.data, Data::Artist { .. }) =>
                        Some(Target::PrefetchReleases(albums, origin)),
                    Some(Target::Releases(albums)) if matches!(parent.data, Data::Artist { .. }) => {
                        if let Data::Discography(releases) = &mut view.data {
                            (!releases.source_mut(albums).loaded).then_some(Target::PrefetchReleases(albums, view.id))
                        } else { None }
                    }
                    _ => None,
                };
                if let Some(target) = target {
                    parent.request = view.request.take().map(|request| ActiveRequest { target, ..request });
                }
            }
            Self::cancel_view(&mut view);
            self.outgoing = Some(view);
            self.restore_liked_projection();
            return true;
        }
        false
    }

    fn select_releases(&mut self, kind: ReleaseKind) -> Option<Request> {
        let view = self.views.last_mut()?;
        let Data::Discography(discography) = &mut view.data else { return None };
        if discography.kind == kind {
            return None;
        }
        discography.kind = kind;
        view.viewport.offset = 0.0;
        view.raw_scroll_offset = None;
        self.prefetch_artist_releases()
    }

    pub fn set_liked_filter(&mut self, query: String) {
        if let Some(view) = self.views.last_mut() {
            if let Data::LikedSongs { page, filter, sort, reversed, sources, order, .. } = &mut view.data {
                *filter = query;
                if let Some(page) = page.as_ref() {
                    *order = compute_liked_order_with_dates(&page.tracks, filter, *sort, *reversed, *sources, &self.liked_dates);
                } else {
                    order.clear();
                }
                view.viewport.offset = 0.0;
                view.raw_scroll_offset = None;
            }
        }
    }

    pub fn toggle_artist_likes(&mut self, liked: &LikedIndex) -> bool {
        let Some((View { data: Data::List(list), viewport, raw_scroll_offset, .. }, parents)) = self.views.split_last_mut() else { return false; };
        if list.list != TrackList::AllSongs { return false; }
        let enabled = list.artist_songs.liked_order.is_none();
        list.artist_songs.liked_order = enabled.then(Vec::new);
        if let Some(Data::Artist { songs_likes_only, .. }) = parents.last_mut().map(|view| &mut view.data) {
            *songs_likes_only = enabled;
        }
        list.sync_artist_likes(liked);
        viewport.offset = 0.0;
        *raw_scroll_offset = None;
        true
    }

    pub fn sync_artist_likes(&mut self, liked: &LikedIndex) -> bool {
        let current = self.route();
        let mut active_changed = false;
        for view in self.views.iter_mut().chain(self.parked.values_mut().flatten()) {
            if let Data::List(list) = &mut view.data {
                if list.sync_artist_likes(liked) && current == Some(view.id) {
                    active_changed = true;
                }
            }
        }
        active_changed
    }

    pub fn set_liked_sort(&mut self, next_sort: LikedSort) {
        if let Some(view) = self.views.last_mut() {
            if let Data::LikedSongs { page, filter, sort, reversed, sources, order, .. } = &mut view.data {
                if *sort == next_sort {
                    return;
                }
                *sort = next_sort;
                if let Some(page) = page.as_ref() {
                    *order = compute_liked_order_with_dates(&page.tracks, filter, *sort, *reversed, *sources, &self.liked_dates);
                } else {
                    order.clear();
                }
                view.viewport.offset = 0.0;
                view.raw_scroll_offset = None;
            }
        }
    }

    pub fn toggle_liked_reverse(&mut self) {
        if let Some(view) = self.views.last_mut() {
            if let Data::LikedSongs { page, filter, sort, reversed, sources, order, .. } = &mut view.data {
                *reversed = !*reversed;
                if let Some(page) = page.as_ref() {
                    *order = compute_liked_order_with_dates(&page.tracks, filter, *sort, *reversed, *sources, &self.liked_dates);
                } else {
                    order.clear();
                }
                view.viewport.offset = 0.0;
                view.raw_scroll_offset = None;
            }
        }
    }

    pub fn toggle_liked_source(&mut self, source: LikedSource) {
        let availability = self.liked_source_availability.unwrap_or([true; 3]);
        if let Some(view) = self.views.last_mut() {
            if let Data::LikedSongs { page, filter, sort, reversed, sources, order, .. } = &mut view.data {
                let idx = source.index();
                if !availability[idx] {
                    return;
                }
                let next = !sources[idx];
                // Keep at least one source enabled, matching Electron MainView.tsx.
                let enabled_count = sources.iter().zip(availability)
                    .filter(|(on, available)| **on && *available).count();
                if !next && enabled_count <= 1 {
                    return;
                }
                sources[idx] = next;
                if let Some(page) = page.as_ref() {
                    *order = compute_liked_order_with_dates(&page.tracks, filter, *sort, *reversed, *sources, &self.liked_dates);
                } else {
                    order.clear();
                }
                view.viewport.offset = 0.0;
                view.raw_scroll_offset = None;
            }
        }
    }

    pub fn handle(&mut self, message: crate::entity_view::Message) -> Option<Request> {
        use crate::entity_view::Message;
        match message {
            Message::OpenArtist { id } => self.open_artist(id),
            Message::OpenAlbum { id } => self.open_album(id),
            Message::OpenPlaylist { id, title } => self.open_playlist(id, title),
            Message::OpenLikedSongs => self.open_liked_songs(),
            Message::SetLikedFilter(query) => {
                self.set_liked_filter(query);
                None
            }
            Message::SetLikedSort(sort) => {
                self.set_liked_sort(sort);
                None
            }
            Message::ToggleLikedReverse => {
                self.toggle_liked_reverse();
                None
            }
            Message::ToggleLikedSource(source) => {
                self.toggle_liked_source(source);
                None
            }
            Message::ToggleLikeCollection | Message::ToggleArtistLikes => None,
            Message::ToggleAboutExpanded => {
                if let Some(view) = self.views.last_mut() {
                    if let Data::Artist { about_expanded, .. } = &mut view.data {
                        *about_expanded = !*about_expanded;
                    }
                }
                None
            }
            Message::Scroll { route, offset, height } => {
                if let Some(view) = self.views.last_mut().filter(|view| view.id == route) {
                    if view.restore_compacted_scroll { return None; }
                    let offset = offset.max(0.0);
                    view.raw_scroll_offset = Some(offset);
                    let q_offset = match &view.data {
                        Data::Album { .. } | Data::LikedSongs { .. } => offset,
                        Data::List(list) if list.list == TrackList::AllSongs => {
                            let height = track_row_height(list.list);
                            (offset / height).floor() * height
                        }
                        _ => (offset / TRACK_ROW).floor() * TRACK_ROW,
                    };
                    let q_height = height.max(0.0);
                    if (view.viewport.offset - q_offset).abs() >= f32::EPSILON
                        || (view.viewport.height - q_height).abs() >= 1.0
                    {
                        view.viewport = Viewport { offset: q_offset, height: q_height };
                    }
                }
                None
            }
            Message::Page(PageAction::Back) => {
                self.back();
                None
            }
            Message::Page(PageAction::Retry) => self.retry(),
            Message::Page(PageAction::Refresh) => self.refresh(),
            Message::AutoLoadMore { route, token } => {
                let view = self.views.last()?;
                if view.id != route || view.auto_continuation() != Some(token.as_str()) {
                    return None;
                }
                match &view.data {
                    Data::List(list) if list.list == TrackList::AllSongs => self.begin_list(),
                    Data::Playlist { .. } => self.begin_playlist_more(),
                    Data::LikedSongs { .. } => self.begin_liked_more(),
                    _ => None,
                }
            }
            Message::Page(PageAction::LoadMore) => match &self.views.last()?.data {
                Data::List(_) => self.begin_list(),
                Data::Discography(_) => self.begin_releases(),
                Data::Playlist { .. } => self.begin_playlist_more(),
                Data::LikedSongs { .. } => self.begin_liked_more(),
                _ => None,
            },
            Message::Page(PageAction::AllSongs) => self.open_songs(),
            Message::Page(PageAction::AllVideos) => self.open_videos(),
            Message::Page(PageAction::Discography) => self.open_discography(),
            Message::Page(PageAction::DiscographyKind(kind)) => self.select_releases(kind),
            Message::DiscographyScroll { route, kind, offset, height, width } => {
                let view = self.views.last_mut().filter(|view| view.id == route)?;
                let Data::Discography(discography) = &mut view.data else { return None };
                if discography.kind == kind {
                    discography.grid_width = width;
                    view.raw_scroll_offset = Some(offset.max(0.0));
                    view.viewport = Viewport { offset: offset.max(0.0), height: height.max(0.0) };
                }
                None
            }
            Message::Play { .. }
            | Message::SheetFromKeyboard(_)
            | Message::ResolveArtistCredit { .. }
            | Message::Queue { .. }
            | Message::PlayAll(_)
            | Message::ReleaseCard(_)
            | Message::QueueAll(_)
            | Message::CopySoundCloudLink(_)
            | Message::RateTrack { .. }
            | Message::HoverRow(..)
            | Message::ArtistCarousel { .. }
            | Message::ContextMenuTrack { .. }
            | Message::OpenCoverViewer { .. }
            | Message::ToggleSubscribe { .. }
            | Message::PinCollection
            | Message::RenamePlaylist
            | Message::CopyLink
            | Message::CreatePlaylist
            | Message::DeletePlaylist
            | Message::ShuffleAll => None,
        }
    }

    pub fn finish(&mut self, response: Response) -> bool {
        let Some((view, parents)) = self.views.split_last_mut() else { return false };
        let Some(active) = &view.request else { return false; };
        let request_view = match active.target {
            Target::InheritedSongs(origin) | Target::InheritedReleases(_, origin) | Target::PrefetchReleases(_, origin) => origin,
            _ => view.id,
        };
        if request_view != response.identity.view || active.id != response.identity.request {
            return false;
        }
        let target = view.request.take().map(|active| active.target).unwrap_or(Target::Root);
        if matches!(target, Target::PrefetchSongs) {
            if let (Data::Artist { profile: Some(ArtistProfile::Artist(detail)), songs_prefetch, .. }, Ok(ResponseData::Songs(page))) =
                (&mut view.data, response.result)
            {
                fill_top_song_durations(&mut detail.top_songs, page.items.iter().filter_map(as_track).flat_map(entity_duration_hints));
                *songs_prefetch = SongsPrefetch::Ready(page);
            }
            return true;
        }
        if let Target::PrefetchReleases(albums, _) = target {
            let Data::Artist { releases: Some(releases), .. } = &mut view.data else { return false; };
            match response.result {
                Ok(ResponseData::Songs(page)) => releases.finish_page(albums, page),
                Err(error) => releases.source_mut(albums).error = Some(error),
                _ => releases.source_mut(albums).error = Some("Invalid catalog response type".into()),
            }
            return true;
        }
        match response.result {
            Err(error) => {
                match (target, &mut view.data) {
                    (Target::Releases(albums) | Target::InheritedReleases(albums, _), Data::Discography(discography)) => {
                        if let Some(Data::Artist { releases: Some(releases), .. }) = parents.last_mut().map(|view| &mut view.data) {
                            if !discography.source_mut(albums).loaded {
                                releases.source_mut(albums).error = Some(error.clone());
                            }
                        }
                        discography.source_mut(albums).error = Some(error);
                    }
                    _ => view.error = Some(error),
                }
                true
            }
            Ok(data) => {
                let valid = match (target, &mut view.data, data) {
                    (Target::Root, Data::Album { detail, .. }, ResponseData::Album(next)) => {
                        *detail = Some(next);
                        view.error = None;
                        true
                    }
                    (Target::Root, Data::Artist { profile, songs_prefetch, releases, .. }, ResponseData::Artist(mut next)) => {
                        if let SongsPrefetch::Ready(page) = songs_prefetch {
                            match (profile.as_ref(), &mut next) {
                                (Some(ArtistProfile::Artist(old)), ArtistProfile::Artist(new))
                                    if old.see_all_songs_id == new.see_all_songs_id && old.see_all_songs_params == new.see_all_songs_params => {
                                    fill_top_song_durations(&mut new.top_songs, page.items.iter().filter_map(as_track).flat_map(entity_duration_hints));
                                }
                                _ => *songs_prefetch = SongsPrefetch::Attempted,
                            }
                        }
                        *releases = match &next {
                            ArtistProfile::Artist(detail) => Discography::for_artist(detail, releases.take()),
                            ArtistProfile::Channel(_) => None,
                        };
                        *profile = Some(next);
                        view.error = None;
                        true
                    }
                    (Target::List | Target::InheritedSongs(_), Data::List(list), ResponseData::Songs(next)) => {
                        if list.list == TrackList::AllSongs {
                            if let Some(Data::Artist { profile: Some(ArtistProfile::Artist(detail)), songs_prefetch, .. }) =
                                parents.last_mut().map(|view| &mut view.data)
                            {
                                fill_top_song_durations(&mut detail.top_songs, next.items.iter().filter_map(as_track)
                                    .flat_map(entity_duration_hints));
                                if !list.source.loaded {
                                    *songs_prefetch = SongsPrefetch::Ready(next.clone());
                                }
                            }
                        }
                        list.items.extend(next.items);
                        if matches!(list.list, TrackList::AllSongs | TrackList::ChannelVideos) {
                            list.source.continuation = next_unseen_continuation(
                                list.source.continuation.take(), next.continuation, &mut view.used_continuations,
                            );
                        } else {
                            list.source.continuation = next.continuation;
                        }
                        list.source.loaded = true;
                        view.error = None;
                        true
                    }
                    (Target::Releases(albums) | Target::InheritedReleases(albums, _), Data::Discography(discography), ResponseData::Songs(next)) => {
                        discography.finish_page(albums, next);
                        if let Some(Data::Artist { releases, .. }) = parents.last_mut().map(|view| &mut view.data) {
                            *releases = Some(discography.clone());
                        }
                        true
                    }
                    (Target::Root, Data::Playlist { title, page, .. }, ResponseData::Playlist(mut next)) => {
                        if next.title.trim().is_empty() && !title.trim().is_empty() {
                            next.title = title.clone();
                        }
                        *page = Some(next);
                        view.used_continuations.clear();
                        view.error = None;
                        true
                    }
                    (Target::MorePlaylist, Data::Playlist { page: Some(existing), .. }, ResponseData::Playlist(next)) => {
                        merge_paginated_page(existing, next, &mut view.used_continuations);
                        // MPLA сообщает размер страницы вместо общего числа треков.
                        existing.track_count = Some(existing.track_count.unwrap_or_default().max(existing.tracks.len()));
                        view.error = None;
                        true
                    }
                    (Target::Root, Data::LikedSongs { page, network_loaded, filter, sort, reversed, sources, order }, ResponseData::LikedSongs(next)) => {
                        let next = apply_confirmed_youtube_ratings(&self.confirmed_youtube_ratings,
                            liked_page_with_other_sources(next, page.as_deref()));
                        *order = compute_liked_order_with_dates(&next.tracks, filter, *sort, *reversed, *sources, &self.liked_dates);
                        *page = Some(next);
                        *network_loaded = true;
                        view.used_continuations.clear();
                        view.error = None;
                        true
                    }
                    (Target::Root, Data::LikedSongs { page, network_loaded, filter, sort, reversed, sources, order }, ResponseData::RecoveredLikedSongs(next)) => {
                        // Фоновая загрузка могла уже установить этот снимок вместе с локальными лайками.
                        let installed = !*network_loaded
                            && self.youtube_liked_recovery.as_ref().is_some_and(|raw| Arc::ptr_eq(raw, &next))
                            && page.as_ref().zip(self.liked_projection.as_ref()).is_some_and(|(current, (projected, online))|
                                !*online && Arc::ptr_eq(current, projected));
                        if !installed {
                            self.youtube_liked_recovery = Some(Arc::clone(&next));
                            let next = preserve_youtube_liked_rows(next, self.youtube_liked_fallback.as_deref());
                            let next = apply_confirmed_youtube_ratings(&self.confirmed_youtube_ratings,
                                liked_page_with_other_sources(next, page.as_deref()));
                            *order = compute_liked_order_with_dates(&next.tracks, filter, *sort, *reversed, *sources, &self.liked_dates);
                            *page = Some(next);
                            *network_loaded = false;
                        }
                        view.used_continuations.clear();
                        view.error = None;
                        true
                    }
                    (Target::MoreLiked, Data::LikedSongs { page: Some(existing), filter, sort, reversed, sources, order, .. }, ResponseData::LikedSongs(next)) => {
                        release_liked_projection(&mut self.liked_projection, existing);
                        merge_paginated_page(Arc::make_mut(existing), Arc::unwrap_or_clone(next), &mut view.used_continuations);
                        *order = compute_liked_order_with_dates(&existing.tracks, filter, *sort, *reversed, *sources, &self.liked_dates);
                        view.error = None;
                        true
                    }
                    _ => false,
                };
                if !valid {
                    view.error = Some("Invalid catalog response type".into());
                }
                self.cache_active_liked_projection();
                true
            }
        }
    }

    pub fn fill_current_artist_durations<'a>(&'a mut self, local: impl Iterator<Item = (&'a str, &'a str)>) {
        let Some(Data::Artist { profile: Some(ArtistProfile::Artist(detail)), .. }) =
            self.views.last_mut().map(|view| &mut view.data) else { return; };
        fill_top_song_durations(&mut detail.top_songs, local.chain(
            self.youtube_liked_fallback.iter().flat_map(|page| page.tracks.iter()).flat_map(entity_duration_hints),
        ));
    }

    pub fn track(&self, list: TrackList, index: usize) -> Option<&Track> {
        self.entity_track(list, index).map(|row| &row.track)
    }

    pub fn entity_track(&self, list: TrackList, index: usize) -> Option<&EntityTrack> {
        let track = match (list, &self.views.last()?.data) {
            (TrackList::Album, Data::Album { detail: Some(detail), .. }) => detail.tracks.get(index),
            (TrackList::TopSongs, Data::Artist { profile: Some(ArtistProfile::Artist(detail)), .. }) => {
                detail.top_songs.get(index)
            }
            (TrackList::ArtistVideos, Data::Artist { profile: Some(ArtistProfile::Artist(detail)), .. }) => {
                detail.videos_preview.get(index)
            }
            (TrackList::ChannelVideos, Data::Artist { profile: Some(ArtistProfile::Channel(detail)), .. }) => {
                detail.videos_preview.get(index)
            }
            (requested, Data::List(page)) if requested == page.list => {
                page.tracks().get(index)
            }
            (TrackList::Playlist, Data::Playlist { page: Some(page), .. }) => {
                page.tracks.get(index)
            }
            (TrackList::LikedSongs, Data::LikedSongs { page: Some(page), order, .. }) => {
                order.get(index).and_then(|&raw| page.tracks.get(raw))
            }
            _ => None,
        }?;
        (track.is_available != Some(false)).then_some(track)
    }

    pub fn finish_slide(&mut self) {
        self.outgoing = None;
    }

    pub(crate) fn update_artist_carousel(
        &mut self, route: u64, section: Carousel, input: CarouselInput, motion: bool,
    ) -> Option<f32> {
        let view = self.views.last_mut()?;
        if view.id != route { return None; }
        let Data::Artist { profile: Some(ArtistProfile::Artist(_)), carousels, .. } = &mut view.data
            else { return None; };
        carousels[section as usize].update(input, motion)
    }

    pub(crate) fn artist_carousel_moving(&self) -> bool {
        matches!(self.views.last().map(|view| &view.data),
            Some(Data::Artist { carousels, .. }) if carousels.iter().any(|state| state.moving()))
    }

    pub(crate) fn advance_artist_carousels(&mut self, dt: f32) -> [Option<(iced::widget::Id, f32)>; 4] {
        let Some(View { id, data: Data::Artist { carousels, .. }, .. }) = self.views.last_mut()
            else { return Default::default(); };
        Carousel::ALL.map(|section| {
            carousels[section as usize].advance(dt)
                .map(|offset| (section.id(*id), offset))
        })
    }

    pub fn model(&self) -> Option<Model<'_>> {
        self.model_at(self.route()?)
    }

    pub fn model_at(&self, route: u64) -> Option<Model<'_>> {
        let view = self.views.iter().rev().chain(self.outgoing.iter()).find(|view| view.id == route)?;
        let soundcloud_liked_page = matches!(&view.data, Data::LikedSongs { .. })
            && self.liked_source_availability.is_some_and(|available| available[LikedSource::SoundCloud.index()]);
        let status = PageStatus {
            loading: view.is_loading_visible(),
            error: if soundcloud_liked_page { None } else { view.error() },
            has_more: match &view.data {
                Data::List(list) => list.artist_songs.liked_order.is_none() && list.source.continuation.is_some(),
                Data::Discography(table) => if table.kind == ReleaseKind::Album {
                    table.albums.continuation.is_some()
                } else {
                    table.singles.continuation.is_some()
                },
                Data::Playlist { page: Some(page), .. } => page.continuation.is_some(),
                Data::LikedSongs { page: Some(page), .. } => page.continuation.is_some(),
                _ => false,
            },
        };
        let (kind, page) = match &view.data {
            Data::Album { detail, .. } => (
                PageKind::Album,
                detail.as_ref().map(Page::Album),
            ),
            Data::Artist { id, profile, about_expanded, carousels, releases, .. } => match profile {
                Some(ArtistProfile::Artist(detail)) => (
                    PageKind::Artist,
                    Some(Page::Artist(ArtistPage {
                        id, detail, about_expanded: *about_expanded, route: view.id, carousels: *carousels,
                        releases: releases.as_ref().map_or(&[], |releases| releases.items.as_slice()),
                    })),
                ),
                Some(ArtistProfile::Channel(detail)) => (PageKind::Channel, Some(Page::Channel(detail))),
                None => (PageKind::Artist, None),
            },
            Data::List(list) if list.kind == PageKind::Songs => (
                PageKind::Songs,
                Some(Page::Tracks(TrackPage {
                    title: &list.title,
                    subtitle: Some(list.subtitle),
                    tracks: list.tracks(),
                    list: list.list,
                    show_album: true,
                    likes_only: list.artist_songs.liked_order.is_some(),
                    artist_id: list.artist_songs.artist_id.as_deref(),
                })),
            ),
            Data::List(list) => (
                PageKind::Videos,
                Some(Page::Videos(VideoPage {
                    title: &list.title,
                    subtitle: Some(list.subtitle),
                    videos: TrackSource::Items(&list.items),
                    list: list.list,
                })),
            ),
            Data::Discography(discography) => (
                PageKind::Discography,
                Some(Page::Discography(ReleasePage {
                    title: &discography.title,
                    items: &discography.items,
                    kind: discography.kind,
                })),
            ),
            Data::Playlist { page, .. } => (
                PageKind::Playlist,
                page.as_ref().map(|page| Page::Playlist(PlaylistView { page })),
            ),
            Data::LikedSongs { page, filter, sort, reversed, sources, order, .. } => (
                PageKind::LikedSongs,
                page.as_ref().map(|page| {
                    let available_sources = self.liked_source_availability.unwrap_or([true; 3]);
                    Page::LikedSongs(LikedView {
                        page,
                        filter: filter.as_str(),
                        sort: *sort,
                        reversed: *reversed,
                        sources: *sources,
                        available_sources,
                        counts: self.liked_counts.borrow_mut().get(page, *sources, available_sources),
                        sc_import_visible: self.sc_import_visible,
                        order: order.as_slice(),
                    })
                }),
            ),
        };
        Some(Model { route: view.id, kind, page, status, viewport: view.viewport, auto_page: view.auto_continuation().map(|token| (view.id, token)) })
    }

    pub fn for_each_artwork(&self, mut visit: impl FnMut(Artwork<'_>) -> bool) {
        let Some((view, parents)) = self.views.split_last() else { return };
        match &view.data {
            Data::Album { detail: Some(detail), .. } => {
                if !visit(Artwork::new(&detail.id, &detail.title, "", detail.artwork.as_deref())) {
                    return;
                }
                let range = visible_range(view.viewport, detail.tracks.len(), TRACK_ROW);
                visit_tracks(detail.tracks.iter().skip(range.start).take(range.len()), &mut visit);
            }
            Data::Playlist { page: Some(page), .. } => {
                if let Some(url) = page.thumb_url.as_deref() {
                    if !visit(Artwork::new(&page.id, &page.title, page.author.as_deref().unwrap_or(""), Some(url))) {
                        return;
                    }
                }
                let range = visible_range(view.viewport, page.tracks.len(), TRACK_ROW);
                visit_tracks(page.tracks.iter().skip(range.start).take(range.len()), &mut visit);
            }
            Data::LikedSongs { page: Some(page), order, .. } => {
                if let Some(url) = page.thumb_url.as_deref() {
                    if !visit(Artwork::new(&page.id, &page.title, "", Some(url))) {
                        return;
                    }
                }
                let range = visible_range(view.viewport, order.len(), TRACK_ROW);
                visit_tracks(
                    order
                        .iter()
                        .skip(range.start)
                        .take(range.len())
                        .filter_map(|&raw| page.tracks.get(raw)),
                    &mut visit,
                );
            }
            Data::Artist { id, profile: Some(ArtistProfile::Artist(detail)), releases, carousels, .. } => {
                if !visit(Artwork::new(id, &detail.name, "", detail.artwork.as_deref())) {
                    return;
                }
                if !visit_tracks(detail.top_songs.iter().take(PREVIEW_ITEMS), &mut visit) {
                    return;
                }
                if let Some(releases) = releases {
                    let range = carousels[Carousel::Discography as usize].release_window(releases.items.len());
                    let albums = releases.items[range].iter().filter_map(|item| match item {
                        ArtistSongsItem::Album(release) => Some(&release.album),
                        _ => None,
                    });
                    if !visit_albums(albums, &mut visit) { return; }
                }
                if !visit_tracks(detail.videos_preview.iter().take(PREVIEW_ITEMS), &mut visit) {
                    return;
                }
                for pl in detail.playlists_preview.iter().take(PREVIEW_ITEMS) {
                    let url = pl.thumb_url.as_deref().or(pl.artwork.as_deref());
                    if !visit(Artwork::new(&pl.id, &pl.title, pl.author.as_deref().unwrap_or(""), url)) {
                        return;
                    }
                }
                for artist in detail.related.iter().take(PREVIEW_ITEMS) {
                    if !visit(Artwork::new(&artist.id, &artist.name, "", artist.artwork.as_deref())) {
                        return;
                    }
                }
            }
            Data::Artist { profile: Some(ArtistProfile::Channel(detail)), .. } => {
                if !visit(Artwork::new(
                    &detail.channel_id,
                    &detail.name,
                    "",
                    detail.artwork.as_deref(),
                )) {
                    return;
                }
                visit_tracks(detail.videos_preview.iter().take(PREVIEW_ITEMS), &mut visit);
            }
            Data::List(list) if list.kind == PageKind::Songs => {
                let portrait = parents.last().and_then(|parent| {
                    let Data::Artist { id, profile: Some(ArtistProfile::Artist(detail)), .. } = &parent.data else {
                        return None;
                    };
                    if list.artist_songs.artist_id.as_deref() != Some(id.as_str()) {
                        return None;
                    }
                    Some(Artwork::new(id, &detail.name, "", Some(detail.artwork.as_deref()?)))
                });
                if portrait.is_some_and(|art| !visit(art)) {
                    return;
                }
                let source = list.tracks();
                let range = visible_range(view.viewport, source.len(), track_row_height(list.list));
                visit_tracks(source.iter().skip(range.start).take(range.len()), &mut visit);
            }
            Data::List(list) => {
                let len = list.items.iter().filter(|item| matches!(item, ArtistSongsItem::Track(_))).count();
                let rows = len / 2 + usize::from(len % 2 != 0);
                let range = visible_range(view.viewport, rows, VIDEO_ROW);
                visit_tracks(
                    list.items
                        .iter()
                        .filter_map(as_track)
                        .skip(range.start * 2)
                        .take((range.end * 2).min(len).saturating_sub(range.start * 2)),
                    &mut visit,
                );
            }
            Data::Discography(discography) => {
                let len = discography.items.iter().filter(|item| {
                    matches!(item, ArtistSongsItem::Album(album) if release_matches(discography.kind, album.album_type.as_deref()))
                }).count();
                let range = crate::entity_view::discography_range(view.viewport, len, discography.grid_width);
                let albums = discography.items.iter().filter_map(|item| match item {
                    ArtistSongsItem::Album(album)
                        if release_matches(discography.kind, album.album_type.as_deref()) => Some(album),
                    _ => None,
                });
                for album in albums.skip(range.start).take(range.len()) {
                    if !visit(Artwork::new(
                        &album.album.id,
                        &album.album.title,
                        &album.album.artist,
                        album.album.artwork.as_deref(),
                    )) {
                        return;
                    }
                }
            }
            _ => {}
        }
    }
}

impl View {
    fn scroll_offset(&self) -> f32 {
        self.raw_scroll_offset.unwrap_or(self.viewport.offset)
    }

    fn restorable_root_rows(&self) -> Option<usize> {
        // Корневой запрос восстанавливает первую страницу, поэтому не удаляем уже собранные продолжения.
        if self.request.is_some() || self.error.is_some() || !self.used_continuations.is_empty() {
            return None;
        }
        match &self.data {
            Data::Album { detail: Some(detail), .. } => Some(detail.tracks.len()),
            Data::Playlist { page: Some(page), .. } => Some(page.tracks.len()),
            Data::Artist { profile: Some(profile), songs_prefetch, releases, .. } => {
                if releases.as_ref().is_some_and(|page| page.used_continuations.iter().any(|tokens| !tokens.is_empty())) {
                    return None;
                }
                let profile_rows = match profile {
                    ArtistProfile::Artist(detail) => detail.top_songs.len() + detail.albums_preview.len()
                        + detail.singles_preview.len() + detail.videos_preview.len()
                        + detail.playlists_preview.len() + detail.related.len(),
                    ArtistProfile::Channel(detail) => detail.videos_preview.len(),
                };
                let prefetched_rows = match songs_prefetch {
                    SongsPrefetch::Ready(page) => page.items.len(),
                    _ => 0,
                };
                Some(profile_rows + prefetched_rows + releases.as_ref().map_or(0, |page| page.items.len()))
            }
            _ => None,
        }
    }

    fn compact_root(&mut self) {
        match &mut self.data {
            Data::Album { detail, .. } => *detail = None,
            Data::Playlist { page, .. } => *page = None,
            Data::Artist { profile, songs_prefetch, releases, .. } => {
                *profile = None;
                *songs_prefetch = SongsPrefetch::Idle;
                *releases = None;
            }
            _ => return,
        }
        self.restore_compacted_scroll = true;
    }

    fn is_loading_visible(&self) -> bool {
        self.request.as_ref().is_some_and(|request|
            !matches!(request.target, Target::PrefetchSongs | Target::PrefetchReleases(..))
                && !matches!(&self.data, Data::List(list) if list.source.loaded && list.artist_songs.liked_order.is_some())
                && !(matches!(request.target, Target::Root)
                    && matches!(&self.data, Data::LikedSongs { page: Some(page), .. } if !page.tracks.is_empty()))
        )
    }

    fn auto_continuation(&self) -> Option<&str> {
        if self.request.is_some() || self.error.is_some() {
            return None;
        }
        let token = match &self.data {
            Data::List(list) if list.list == TrackList::AllSongs && list.artist_songs.liked_order.is_none() => list.source.continuation.as_deref(),
            Data::Playlist { page: Some(page), .. } => page.continuation.as_deref(),
            Data::LikedSongs { page: Some(page), network_loaded: true, sources, .. }
                if sources[LikedSource::YouTube.index()] => page.continuation.as_deref(),
            _ => None,
        }?;
        (!token.trim().is_empty() && !self.used_continuations.contains(token)).then_some(token)
    }

    fn error(&self) -> Option<&str> {
        match &self.data {
            Data::Discography(discography) => {
                if discography.kind == ReleaseKind::Album {
                    discography.albums.error.as_deref()
                } else {
                    discography.singles.error.as_deref()
                }
            }
            _ => self.error.as_deref(),
        }
    }
}

impl Drop for EntityState {
    fn drop(&mut self) {
        self.clear();
    }
}

#[derive(Clone, Copy)]
pub struct Artwork<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub artist: &'a str,
    pub url: Option<&'a str>,
    pub local: Option<&'a Path>,
}

impl<'a> Artwork<'a> {
    pub fn new(id: &'a str, title: &'a str, artist: &'a str, url: Option<&'a str>) -> Self {
        Self { id, title, artist, url, local: None }
    }

    pub fn track(track: &'a Track) -> Self {
        Self {
            id: &track.id,
            title: &track.title,
            artist: &track.artist,
            url: track.artwork.as_deref(),
            local: track.local.as_deref(),
        }
    }
}

fn clean(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.trim().is_empty())
}

fn as_track(item: &ArtistSongsItem) -> Option<&EntityTrack> {
    match item {
        ArtistSongsItem::Track(track) => Some(track),
        ArtistSongsItem::Album(_) => None,
    }
}

fn available_entity_tracks<'a>(tracks: impl IntoIterator<Item = &'a EntityTrack>) -> Vec<&'a EntityTrack> {
    tracks
        .into_iter()
        .filter(|track| track.is_available != Some(false))
        .collect()
}

fn select_artist_song_batch<'a>(
    source: impl Iterator<Item = &'a EntityTrack>,
    selected: usize,
    mut playable: impl FnMut(&Track) -> bool,
) -> Option<(Vec<&'a EntityTrack>, usize)> {
    let mut tracks = Vec::new();
    let mut start = None;
    for (index, row) in source.enumerate() {
        if row.is_available == Some(false) || !playable(&row.track) {
            continue;
        }
        if index == selected {
            start = Some(tracks.len());
        }
        tracks.push(row);
    }
    start.map(|index| (tracks, index))
}

fn merge_playlist_page(existing: &mut PlaylistPage, next: PlaylistPage) {
    existing.tracks.extend(next.tracks);
    existing.unavailable_count += next.unavailable_count;
    existing.continuation = next.continuation;
    if existing.track_count.is_none() {
        existing.track_count = next.track_count;
    }
    if existing.description.is_none() {
        existing.description = next.description;
    }
    if existing.author.is_none() {
        existing.author = next.author;
    }
    if existing.thumb_url.is_none() {
        existing.thumb_url = next.thumb_url;
    }
}

fn merge_paginated_page(existing: &mut PlaylistPage, next: PlaylistPage, used: &mut HashSet<String>) {
    let previous = existing.continuation.take();
    merge_playlist_page(existing, next);
    existing.continuation = next_unseen_continuation(previous, existing.continuation.take(), used);
}

pub(crate) fn next_unseen_continuation(previous: Option<String>, next: Option<String>, used: &mut HashSet<String>) -> Option<String> {
    if let Some(previous) = previous {
        used.insert(previous);
    }
    next.filter(|token| !token.trim().is_empty() && !used.contains(token))
}

fn entity_duration_hints(row: &EntityTrack) -> impl Iterator<Item = (&str, &str)> {
    [row.duration.as_deref(), row.track.duration.as_deref()].into_iter().flatten()
        .map(move |duration| (row.track.id.as_str(), duration))
}

fn fill_top_song_durations<'a>(rows: &mut [EntityTrack], hints: impl Iterator<Item = (&'a str, &'a str)>) {
    let missing = |value: &Option<String>| value.as_deref().is_none_or(|value| value.trim().is_empty());
    for row in rows.iter_mut() {
        if row.duration.is_none() && row.track.duration.is_none() { continue; }
        if missing(&row.duration) {
            row.duration = row.track.duration.as_deref().map(str::trim).filter(|value| !value.is_empty()).map(str::to_owned);
        }
        if missing(&row.track.duration) {
            row.track.duration = row.duration.clone();
        }
    }
    let mut wanted: HashSet<_> = rows.iter().filter(|row| missing(&row.duration) && !row.track.id.is_empty())
        .map(|row| row.track.id.as_str()).collect();
    if wanted.is_empty() { return; }
    let mut matches = HashMap::with_capacity(wanted.len());
    for (id, value) in hints {
        if wanted.contains(id) && crate::seek::display_duration(None, Some(value)).is_some() {
            wanted.remove(id);
            matches.insert(id, value.trim());
            if wanted.is_empty() { break; }
        }
    }
    drop(wanted);
    for row in rows.iter_mut() {
        if missing(&row.duration) {
            if let Some(value) = matches.get(row.track.id.as_str()) {
                row.duration = Some((*value).to_owned());
                row.track.duration = row.duration.clone();
            }
        }
    }
}

// Оба пути заново сохраняют активную проекцию после правки. Ее ссылка не должна вынуждать Arc копировать строки.
fn release_liked_projection(projection: &mut Option<(Arc<PlaylistPage>, bool)>, active: &Arc<PlaylistPage>) {
    if projection.as_ref().is_some_and(|(page, _)| Arc::ptr_eq(page, active)) {
        *projection = None;
    }
}

fn empty_liked_page() -> PlaylistPage {
    PlaylistPage {
        id: "LM".into(), title: "Liked Songs".into(), description: None, author: None, thumb_url: None,
        owned: false, track_count: None, unavailable_count: 0, year: None, duration: None, privacy: None,
        is_pinned: None, feedback: Default::default(),
        tracks: Vec::new(), continuation: None,
    }
}

pub fn preserve_youtube_liked_rows(mut next: Arc<PlaylistPage>, previous: Option<&PlaylistPage>) -> Arc<PlaylistPage> {
    let Some(previous) = previous else { return next; };
    let mut ids: HashSet<_> = next.tracks.iter().map(|row| row.track.id.as_str()).collect();
    let extras: Vec<_> = previous.tracks.iter().filter(|row|
        LikedSource::from_track_id(&row.track.id) == LikedSource::YouTube && ids.insert(row.track.id.as_str())
    ).cloned().collect();
    if !extras.is_empty() {
        Arc::make_mut(&mut next).tracks.extend(extras);
    }
    next
}

fn liked_page_with_other_sources(mut next: Arc<PlaylistPage>, previous: Option<&PlaylistPage>) -> Arc<PlaylistPage> {
    let Some(previous) = previous else { return next; };
    let mut ids: HashSet<_> = next.tracks.iter()
        .filter(|row| LikedSource::from_track_id(&row.track.id) != LikedSource::YouTube)
        .map(|row| row.track.id.as_str()).collect();
    let extras: Vec<_> = previous.tracks.iter().filter(|row|
        LikedSource::from_track_id(&row.track.id) != LikedSource::YouTube && ids.insert(row.track.id.as_str())
    ).cloned().collect();
    if !extras.is_empty() {
        Arc::make_mut(&mut next).tracks.extend(extras);
    }
    next
}

fn apply_confirmed_youtube_ratings(
    ratings: &[(String, ConfirmedYoutubeRating)],
    mut snapshot: Arc<PlaylistPage>,
) -> Arc<PlaylistPage> {
    if ratings.is_empty() { return snapshot; }
    let removes: HashSet<_> = ratings.iter().filter_map(|(id, rating)|
        matches!(rating, ConfirmedYoutubeRating::Remove).then_some(id.as_str())).collect();
    let additions: Vec<_> = if ratings.iter().any(|(_, rating)| matches!(rating, ConfirmedYoutubeRating::Like(Some(_)))) {
        let existing: HashSet<_> = snapshot.tracks.iter().map(|row| row.track.id.as_str()).collect();
        ratings.iter().rev().filter_map(|(id, rating)| match rating {
            ConfirmedYoutubeRating::Like(Some(row)) if !existing.contains(id.as_str()) => Some((**row).clone()),
            _ => None,
        }).collect()
    } else {
        Vec::new()
    };
    let removed = if removes.is_empty() { 0 } else {
        snapshot.tracks.iter().filter(|row| removes.contains(row.track.id.as_str())).count()
    };
    if removed == 0 && additions.is_empty() { return snapshot; }
    let page = Arc::make_mut(&mut snapshot);
    if removed > 0 {
        page.tracks.retain(|row| !removes.contains(row.track.id.as_str()));
    }
    page.track_count = page.track_count.map(|count| count.saturating_sub(removed).saturating_add(additions.len()));
    page.tracks.splice(..0, additions);
    snapshot
}

/// Строит отфильтрованный и отсортированный список индексов для Liked Songs.
/// В режиме `LikedSort::Album` треки группируются по альбому по алфавиту,
/// треки без альбома идут в конце; внутри одного альбома порядок обратен newest-first (1..N).
pub fn compute_liked_order(tracks: &[EntityTrack], filter: &str, sort: LikedSort) -> Vec<usize> {
    compute_liked_order_rev(tracks, filter, sort, false)
}

pub fn compute_liked_order_rev(
    tracks: &[EntityTrack],
    filter: &str,
    sort: LikedSort,
    reversed: bool,
) -> Vec<usize> {
    compute_liked_order_full(tracks, filter, sort, reversed, [true, true, true])
}

pub fn liked_collection_counts(page: &PlaylistPage, sources: [bool; 3], available: [bool; 3]) -> (usize, usize) {
    let active: [bool; 3] = std::array::from_fn(|index| sources[index] && available[index]);
    let youtube = LikedSource::YouTube.index();
    let mut total = 0_usize;
    let mut unavailable = 0_usize;
    let mut loaded_youtube = 0;
    for row in &page.tracks {
        let source = LikedSource::from_track_id(&row.track.id).index();
        if !active[source] {
            continue;
        }
        total += 1;
        if source == youtube {
            loaded_youtube += 1;
        } else if row.is_available == Some(false) {
            unavailable += 1;
        }
    }
    if active[youtube] {
        total = total.saturating_add(page.track_count.unwrap_or(0).saturating_sub(loaded_youtube));
        unavailable = unavailable.saturating_add(page.unavailable_count);
    }
    (total, unavailable)
}

pub fn compute_liked_order_full(
    tracks: &[EntityTrack],
    filter: &str,
    sort: LikedSort,
    reversed: bool,
    sources: [bool; 3],
) -> Vec<usize> {
    compute_liked_order_with_dates(tracks, filter, sort, reversed, sources, &LikedDates::default())
}

impl LikedDates {
    fn note_youtube_like(&mut self, id: String, date: u64) -> bool {
        if date == 0 || !catalog::youtube_video_id(&id) { return false; }
        if let std::collections::hash_map::Entry::Vacant(slot) = self.youtube.entry(id) {
            slot.insert(date);
            true
        } else {
            false
        }
    }

    fn chronological_order(&self, tracks: &[EntityTrack]) -> Option<Vec<usize>> {
        if self.soundcloud.is_empty() && self.yandex.is_empty() {
            return None;
        }
        let (mut other, youtube): (Vec<_>, Vec<_>) = (0..tracks.len()).partition(|&index| {
            matches!(
                LikedSource::from_track_id(&tracks[index].track.id),
                LikedSource::SoundCloud | LikedSource::Yandex
            )
        });
        if other.is_empty() {
            return Some(youtube);
        }
        let other_date = |index: usize| {
            let id = &tracks[index].track.id;
            match LikedSource::from_track_id(id) {
                LikedSource::SoundCloud => self.soundcloud.get(id).copied().unwrap_or(0),
                LikedSource::Yandex => self.yandex.get(id).copied().unwrap_or(0),
                LikedSource::YouTube => 0,
            }
        };
        other.sort_by(|&a, &b| other_date(b).cmp(&other_date(a)));
        let mut other = other.into_iter().peekable();
        let mut order = Vec::with_capacity(tracks.len());
        let mut first_unplaced = 0;
        let mut previous_date = u64::MAX;

        // Локальные даты YouTube задают границы вставки, но не меняют порядок строк YouTube.
        for (index, &row) in youtube.iter().enumerate() {
            let Some(&date) = self.youtube.get(&tracks[row].track.id).filter(|&&date| date < previous_date) else {
                continue;
            };
            order.extend_from_slice(&youtube[first_unplaced..index]);
            while let Some(row) = other.next_if(|&row| other_date(row) > date) {
                order.push(row);
            }
            order.push(row);
            first_unplaced = index + 1;
            previous_date = date;
        }
        while let Some(row) = other.next_if(|&row| other_date(row) > 0) {
            order.push(row);
        }
        order.extend_from_slice(&youtube[first_unplaced..]);
        order.extend(other);
        Some(order)
    }
}

fn compute_liked_order_with_dates(
    tracks: &[EntityTrack],
    filter: &str,
    sort: LikedSort,
    reversed: bool,
    sources: [bool; 3],
    dates: &LikedDates,
) -> Vec<usize> {
    let query = filter.trim().to_lowercase();
    let chronological = (sort == LikedSort::Default).then(|| dates.chronological_order(tracks)).flatten();
    let mut indices = chronological.unwrap_or_else(|| (0..tracks.len()).collect());
    let filter_sources = sources != [true; 3];
    if filter_sources || !query.is_empty() {
        indices.retain(|&i| {
            let t = &tracks[i];
            if filter_sources && !sources[LikedSource::from_track_id(&t.track.id).index()] {
                return false;
            }
            if query.is_empty() {
                return true;
            }
            if t.track.title.to_lowercase().contains(&query)
                || t.track.artist.to_lowercase().contains(&query)
            {
                return true;
            }
            if t.artists
                .iter()
                .filter_map(|a| a.as_deref())
                .any(|name| name.to_lowercase().contains(&query))
            {
                return true;
            }
            t.album
                .as_deref()
                .is_some_and(|album| album.to_lowercase().contains(&query))
        });
    }

    match sort {
        LikedSort::Default => {}
        LikedSort::Title => {
            indices.sort_by(|&a, &b| {
                let ta = tracks[a].track.title.trim().to_lowercase();
                let tb = tracks[b].track.title.trim().to_lowercase();
                ta.cmp(&tb).then_with(|| a.cmp(&b))
            });
        }
        LikedSort::Artist => {
            indices.sort_by(|&a, &b| {
                let aa = tracks[a].track.artist.trim().to_lowercase();
                let ab = tracks[b].track.artist.trim().to_lowercase();
                aa.cmp(&ab)
                    .then_with(|| {
                        let ta = tracks[a].track.title.trim().to_lowercase();
                        let tb = tracks[b].track.title.trim().to_lowercase();
                        ta.cmp(&tb)
                    })
                    .then_with(|| a.cmp(&b))
            });
        }
        LikedSort::Album => {
            indices.sort_by(|&a, &b| {
                let alb_a = tracks[a].album.as_deref().map(str::trim).unwrap_or("").to_lowercase();
                let alb_b = tracks[b].album.as_deref().map(str::trim).unwrap_or("").to_lowercase();
                alb_a
                    .is_empty()
                    .cmp(&alb_b.is_empty())
                    .then_with(|| alb_a.cmp(&alb_b))
                    // YouTube liked songs arrive newest-first; reverse index within an album for 1..N order.
                    .then_with(|| b.cmp(&a))
            });
        }
    }
    if reversed {
        indices.reverse();
    }
    indices
}

fn append_releases(items: &mut Vec<ArtistSongsItem>, albums: &[Album], category: &str) {
    items.extend(albums.iter().cloned().map(|album| {
        ArtistSongsItem::Album(EntityAlbum {
            album,
            album_type: Some(category.to_owned()),
            artists: Vec::new(),
            artist_ids: Vec::new(),
        })
    }));
}

fn release_matches(kind: ReleaseKind, value: Option<&str>) -> bool {
    kind.matches(value)
}

fn merge_releases(items: &mut Vec<ArtistSongsItem>, next: Vec<ArtistSongsItem>, kind: ReleaseKind, replace: bool) {
    let albums = next.into_iter().filter_map(|item| match item {
        ArtistSongsItem::Album(album) => Some(album),
        _ => None,
    }).collect::<Vec<_>>();
    if albums.is_empty() {
        return;
    }
    if replace {
        items.retain(|item| !matches!(item, ArtistSongsItem::Album(album) if kind.matches(album.album_type.as_deref())));
    }
    let category = if kind == ReleaseKind::Album { "album" } else { "single" };
    let mut ids = items.iter().filter_map(|item| match item {
        ArtistSongsItem::Album(album) if kind.matches(album.album_type.as_deref()) => Some(album.album.id.clone()),
        _ => None,
    }).collect::<HashSet<_>>();
    items.extend(albums.into_iter().filter_map(|mut album| {
        if !ids.insert(album.album.id.clone()) { return None; }
        if album.album.album_type.is_none() {
            album.album.album_type.clone_from(&album.album_type);
        }
        album.album_type = Some(category.to_owned());
        Some(ArtistSongsItem::Album(album))
    }));
    sort_releases(items);
}

fn sort_releases(items: &mut [ArtistSongsItem]) {
    items.sort_by_key(|item| match item {
        ArtistSongsItem::Album(album) => {
            let year = album.album.year.as_deref()
                .map(|year| year.chars().filter_map(|ch| ch.to_digit(10))
                    .fold(0_u32, |value, digit| value.saturating_mul(10).saturating_add(digit)))
                .unwrap_or(0);
            (std::cmp::Reverse(year), ReleaseKind::Single.matches(album.album_type.as_deref()))
        }
        _ => (std::cmp::Reverse(0), false),
    });
}

fn visible_range(viewport: Viewport, len: usize, row_height: f32) -> Range<usize> {
    let first = ((viewport.offset.max(0.0) / row_height).floor() as usize).min(len.saturating_sub(1));
    let visible = if viewport.height > 0.0 {
        (viewport.height / row_height).ceil() as usize
    } else {
        12
    }
    .min(MAX_VISIBLE);
    let start = first.saturating_sub(OVERSCAN);
    start..first.saturating_add(visible).saturating_add(OVERSCAN).min(len)
}

fn visit_tracks<'a>(
    tracks: impl IntoIterator<Item = &'a EntityTrack>,
    visit: &mut impl FnMut(Artwork<'a>) -> bool,
) -> bool {
    for track in tracks {
        if !visit(Artwork::new(
            &track.track.id,
            &track.track.title,
            &track.track.artist,
            track.track.artwork.as_deref(),
        )) {
            return false;
        }
    }
    true
}

fn visit_albums<'a>(
    albums: impl IntoIterator<Item = &'a Album>,
    visit: &mut impl FnMut(Artwork<'a>) -> bool,
) -> bool {
    for album in albums {
        if !visit(Artwork::new(&album.id, &album.title, &album.artist, album.artwork.as_deref())) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity_view::Message;

    #[test]
    fn discography_uses_the_requested_category_even_when_provider_defaults_to_album() {
        let album = |id: &str, year: &str| ArtistSongsItem::Album(EntityAlbum {
            album: Album {
                id: id.into(), title: id.into(), artist: "Artist".into(),
                year: Some(year.into()), artwork: None, album_type: Some("Album".into()),
            },
            album_type: Some("Album".into()),
            artists: Vec::new(),
            artist_ids: Vec::new(),
        });
        let mut items = vec![album("album", "2020")];
        merge_releases(&mut items, vec![album("single-old", "2021"), album("single-new", "2024"),
            album("single-old", "2021")], ReleaseKind::Single, true);
        merge_releases(&mut items, Vec::new(), ReleaseKind::Album, true);
        merge_releases(&mut items, vec![album("single-new", "2024"), album("ep", "2022")],
            ReleaseKind::Single, false);
        let categories = items.iter().filter_map(|item| match item {
            ArtistSongsItem::Album(album) => Some((album.album.id.as_str(), album.album_type.as_deref())),
            _ => None,
        }).collect::<Vec<_>>();
        assert_eq!(categories, [("single-new", Some("single")), ("ep", Some("single")),
            ("single-old", Some("single")), ("album", Some("Album"))]);
        assert!(ReleaseKind::Single.matches(Some("EP")));
    }

    fn track(id: &str) -> ArtistSongsItem {
        ArtistSongsItem::Track(entity_track(id, id, "Artist", None))
    }

    fn entity_track(id: &str, title: &str, artist: &str, album: Option<&str>) -> EntityTrack {
        EntityTrack::new(crate::catalog::EntityTrackData {
            track: Track::from_saved_catalog(id.into(), title.into(), artist.into()),
            artists: vec![Some(artist.into())],
            artist_ids: Vec::new(),
            album: album.map(str::to_owned),
            album_id: None,
            playlist_id: None,
            audio_playlist_id: None,
            duration: None,
            views: None,
            like_status: None,
            is_available: Some(true),
            is_popular: false,
        })
    }

    fn page(items: Vec<ArtistSongsItem>, continuation: Option<&str>) -> ResponseData {
        ResponseData::Songs(ArtistSongsPage {
            items,
            continuation: continuation.map(str::to_owned),
        })
    }

    #[test]
    fn six_local_artist_tracks_open_all_songs_beyond_the_five_song_preview() {
        let mut state = EntityState::default();
        let artist = state.open_artist("UC-art".into()).unwrap();
        let top_songs = (0..6).map(|i| entity_track(&i.to_string(), "Track", "Artist", None)).collect();
        assert!(state.finish(Response {
            identity: artist.identity(),
            result: Ok(ResponseData::Artist(ArtistProfile::Artist(ArtistDetail {
                name: "Artist".into(), description: String::new(), artwork: None, channel_id: None,
                subscribed: false, subscribers: None, monthly_listeners: None, views: None,
                artist_pro: false, verified: false, top_songs, albums_preview: Vec::new(), albums_id: None,
                albums_params: None, singles_preview: Vec::new(), singles_id: None, singles_params: None,
                videos_preview: Vec::new(), videos_id: None, playlists_preview: Vec::new(),
                playlists_id: None, related: Vec::new(), see_all_songs_id: None, see_all_songs_params: None,
            }))),
        }));
        let (preview, selected) = state.artist_song_batch(TrackList::TopSongs, 4, |_| true).unwrap();
        assert_eq!((preview.len(), selected), (5, 4));
        assert!(state.artist_song_batch(TrackList::TopSongs, 5, |_| true).is_none());
        assert!(state.handle(Message::Page(PageAction::AllSongs)).is_none());
        assert_eq!(state.current_kind(), Some(PageKind::Songs));
        let (full, selected) = state.artist_song_batch(TrackList::AllSongs, 5, |_| true).unwrap();
        assert_eq!((full.len(), selected), (6, 5));
    }

    #[test]
    fn top_songs_use_exact_duration_hints_and_all_songs_backfills_the_parent() {
        let mut state = EntityState::default();
        let mut top_songs = ["local", "remote", "keep", "missing"].map(|id| {
            entity_track(id, "Same title", "Artist", None)
        });
        top_songs[2].duration = Some("4:22".into());
        load_artist_with_songs(&mut state, "UC-art", top_songs.into());
        state.fill_current_artist_durations([("local", "invalid"), ("local", "1:23"), ("keep", "9:59")].into_iter());
        let songs = state.open_songs().unwrap();
        let mut matching = entity_track("remote", "Different title", "Artist", None);
        matching.track.duration = Some("2:34".into());
        let mut other = entity_track("other", "Same title", "Artist", None);
        other.duration = Some("3:45".into());
        assert!(state.finish(Response {
            identity: songs.identity(),
            result: Ok(page(vec![ArtistSongsItem::Track(matching), ArtistSongsItem::Track(other)], None)),
        }));
        assert!(state.back());
        let top_songs = &state.artist().unwrap().top_songs;
        for (row, want) in top_songs.iter().zip([Some("1:23"), Some("2:34"), Some("4:22"), None]) {
            assert_eq!(row.duration.as_deref(), want);
            assert_eq!(row.track.duration.as_deref(), want);
        }
    }

    fn load_artist_with_songs(state: &mut EntityState, id: &str, top_songs: Vec<EntityTrack>) {
        let artist = state.open_artist(id.into()).unwrap();
        assert!(state.finish(Response {
            identity: artist.identity(),
            result: Ok(ResponseData::Artist(ArtistProfile::Artist(ArtistDetail {
                name: "Artist".into(), description: String::new(), artwork: None, channel_id: Some(id.into()),
                subscribed: true, subscribers: None, monthly_listeners: None, views: None,
                artist_pro: false, verified: false, top_songs, albums_preview: Vec::new(), albums_id: None,
                albums_params: None, singles_preview: Vec::new(), singles_id: None, singles_params: None,
                videos_preview: Vec::new(), videos_id: None, playlists_preview: Vec::new(),
                playlists_id: None, related: Vec::new(), see_all_songs_id: Some("VL-songs".into()), see_all_songs_params: None,
            }))),
        }));
    }

    #[test]
    fn nested_roots_restore_old_routes_and_scroll_without_reloading_recent_parents() {
        let mut state = EntityState::default();
        load_artist_with_songs(&mut state, "UC-first", Vec::new());
        assert_eq!(state.views.len(), 1);
        state.views[0].viewport.offset = 640.0;
        let first_view = state.views[0].id;
        for index in 0..RETAINED_ROOT_MODELS + 2 {
            load_artist_with_songs(&mut state, &format!("UC-{index}"), Vec::new());
        }
        assert!(state.views[0].restore_compacted_scroll);
        assert_eq!(state.views[0].viewport.offset, 640.0);
        assert!(state.back());
        assert!(state.artist().is_some());
        for _ in 0..RETAINED_ROOT_MODELS + 1 {
            assert!(state.back());
        }
        assert!(state.scroll_target().is_none());
        let Request::Artist { identity, id, .. } = state.resume_request().unwrap() else { panic!("expected artist") };
        assert_eq!(id, "UC-first");
        assert_eq!(identity.view, first_view);
        assert!(state.resume_request().is_none());
        state.handle(crate::entity_view::Message::Scroll { route: state.route().unwrap(), offset: 0.0, height: 300.0 });
        let mut fixture = EntityState::default();
        load_artist_with_songs(&mut fixture, "UC-first", Vec::new());
        let Data::Artist { profile: Some(profile), .. } = fixture.views.pop().unwrap().data else { unreachable!() };
        assert!(state.finish(Response { identity, result: Ok(ResponseData::Artist(profile)) }));
        assert!(state.take_reloaded_scroll());
        assert_eq!(state.scroll_target().unwrap().1, 640.0);
        assert!(!state.take_reloaded_scroll());
    }

    #[test]
    fn parked_budget_drops_large_roots_and_retains_paginated_playlists() {
        let mut state = EntityState::default();
        let root = state.open_playlist("PL-paged".into(), "Paged".into()).unwrap();
        let tracks = vec![entity_track("one", "One", "Artist", None)];
        assert!(state.finish(Response { identity: root.identity(), result: Ok(ResponseData::Playlist(
            playlist_page("PL-paged", "Paged", tracks, Some("next"), 0),
        )) }));
        let more = state.begin_playlist_more().unwrap();
        assert!(state.finish(Response { identity: more.identity(), result: Ok(ResponseData::Playlist(
            playlist_page("PL-paged", "Paged", vec![entity_track("two", "Two", "Artist", None)], None, 0),
        )) }));
        state.park(1);
        load_artist_with_songs(&mut state, "UC-large", vec![entity_track("large", "Large", "Artist", None); RETAINED_ROOT_ROWS + 1]);
        state.park(2);
        state.resume(2);
        assert!(state.artist().is_none());
        assert!(matches!(state.resume_request(), Some(Request::Artist { id, .. }) if id == "UC-large"));
        state.park(2);
        state.resume(1);
        assert_eq!(state.current_playlist().unwrap().tracks.len(), 2);
        assert!(state.resume_request().is_none());
    }

    #[test]
    fn artist_prefetch_reuses_first_page_before_and_after_opening_all_songs() {
        for early in [false, true] {
            let mut state = EntityState::default();
            let mut song = entity_track("song", "Song", "Artist", None);
            load_artist_with_songs(&mut state, "UC-art", vec![song.clone()]);
            let first = state.prefetch_artist_songs().unwrap();
            assert!(!state.model().unwrap().status.loading);
            assert!(state.prefetch_artist_songs().is_none());
            if early {
                assert!(state.open_songs().is_none());
                assert!(state.model().unwrap().status.loading);
            }
            song.duration = Some("2:34".into());
            assert!(state.finish(Response {
                identity: first.identity(),
                result: Ok(page(vec![ArtistSongsItem::Track(song)], Some("more"))),
            }));
            if !early {
                assert_eq!(state.track(TrackList::TopSongs, 0).unwrap().duration.as_deref(), Some("2:34"));
                assert!(state.open_songs().is_none());
            }
            assert_eq!(state.track(TrackList::AllSongs, 0).unwrap().id, "song");
            assert!(matches!(state.begin_list(), Some(Request::Songs { continuation: Some(token), .. }) if token == "more"));
            assert!(state.back());
            assert_eq!(state.track(TrackList::TopSongs, 0).unwrap().duration.as_deref(), Some("2:34"));
        }
    }

    #[test]
    fn artist_prefetch_silences_background_errors_and_rejects_stale_results() {
        for cancel in [false, true] {
            let mut state = EntityState::default();
            load_artist_with_songs(&mut state, "UC-art", vec![entity_track("song", "Song", "Artist", None)]);
            let first = state.prefetch_artist_songs().unwrap();
            if cancel { state.set_artist_subscribed("UC-art", false); }
            assert_eq!(state.finish(Response::error(first.identity(), "offline".into())), !cancel);
            assert!(state.model().unwrap().status.error.is_none());
            assert!(state.prefetch_artist_songs().is_none());
            assert!(matches!(state.open_songs(), Some(Request::Songs { continuation: None, .. })));
        }
    }

    #[test]
    fn artist_prefetch_skips_complete_and_non_youtube_previews_and_cancels_when_parked() {
        let mut state = EntityState::default();
        let mut complete = entity_track("song", "Song", "Artist", None);
        complete.duration = Some("1:23".into());
        load_artist_with_songs(&mut state, "UC-complete", vec![complete]);
        assert!(state.prefetch_artist_songs().is_none());
        let missing = entity_track("song", "Song", "Artist", None);
        load_artist_with_songs(&mut state, "https://soundcloud.com/artist", vec![missing.clone()]);
        assert!(state.prefetch_artist_songs().is_none());
        load_artist_with_songs(&mut state, "UC-missing", vec![missing]);
        let first = state.prefetch_artist_songs().unwrap();
        state.park(42);
        assert!(!state.finish(Response { identity: first.identity(), result: Ok(page(vec![], None)) }));
        state.resume(42);
        assert!(state.resume_request().is_some());
    }

    fn release(id: &str, year: &str, wire_type: &str) -> ArtistSongsItem {
        ArtistSongsItem::Album(EntityAlbum {
            album: Album {
                id: id.into(), title: id.into(), artist: "Artist".into(), year: Some(year.into()),
                artwork: None, album_type: Some(wire_type.into()),
            },
            album_type: Some(wire_type.into()), artists: Vec::new(), artist_ids: vec![],
        })
    }

    fn artist_release_sources() -> EntityState {
        let mut state = EntityState::default();
        load_artist_with_songs(&mut state, "UC-releases", Vec::new());
        let Some(Data::Artist { profile: Some(ArtistProfile::Artist(detail)), releases, .. }) =
            state.views.last_mut().map(|view| &mut view.data) else { panic!("artist expected"); };
        detail.albums_id = Some("albums".into());
        detail.singles_id = Some("singles".into());
        let ArtistSongsItem::Album(preview) = release("preview", "2022", "album") else { unreachable!() };
        detail.albums_preview = vec![preview.album];
        *releases = Discography::for_artist(detail, None);
        state
    }

    #[test]
    fn failed_song_prefetch_does_not_block_independent_release_prefetch() {
        let mut state = artist_release_sources();
        let Data::Artist { profile: Some(ArtistProfile::Artist(detail)), .. } =
            &mut state.views.last_mut().unwrap().data else { panic!("artist expected"); };
        detail.top_songs.push(entity_track("song", "Song", "Artist", None));
        let songs = state.prefetch_artist_songs().unwrap();
        assert!(!state.is_loading_visible());
        assert!(state.finish(Response::error(songs.identity(), "offline".into())));
        assert!(state.prefetch_artist_songs().is_none());
        assert!(matches!(state.prefetch_artist_releases(), Some(Request::Songs { browse_id, .. }) if browse_id == "albums"));
    }

    #[test]
    fn explicit_artist_refresh_discards_cached_empty_results_and_continuations() {
        let mut state = artist_release_sources();
        let detail = state.artist().unwrap().clone();
        let albums = state.prefetch_artist_releases().unwrap();
        assert!(state.finish(Response {
            identity: albums.identity(),
            result: Ok(page(vec![], Some("old-cursor"))),
        }));
        let Data::Artist { songs_prefetch, .. } = &mut state.views.last_mut().unwrap().data
            else { panic!("artist expected"); };
        let ResponseData::Songs(empty) = page(vec![], None) else { panic!("songs expected"); };
        *songs_prefetch = SongsPrefetch::Ready(empty);
        assert!(matches!(state.resume_request(), Some(Request::Songs { browse_id, .. }) if browse_id == "singles"));
        let refresh = state.refresh().unwrap();
        assert!(state.finish(Response {
            identity: refresh.identity(),
            result: Ok(ResponseData::Artist(ArtistProfile::Artist(detail))),
        }));
        assert!(matches!(state.prefetch_artist_releases(),
            Some(Request::Songs { browse_id, continuation: None, .. }) if browse_id == "albums"));
        assert!(matches!(state.open_songs(), Some(Request::Songs { continuation: None, .. })));
    }

    #[test]
    fn active_release_request_keeps_other_tab_pagination_busy() {
        let mut state = artist_release_sources();
        for (id, kind, cursor) in [("album", "album", "more-albums"), ("single", "single", "more-singles")] {
            let request = state.prefetch_artist_releases().unwrap();
            assert!(state.finish(Response {
                identity: request.identity(),
                result: Ok(page(vec![release(id, "2024", kind)], Some(cursor))),
            }));
        }
        assert!(state.open_discography().is_none());
        let albums = state.begin_releases().unwrap();
        assert!(state.select_releases(ReleaseKind::Single).is_none());
        let status = state.model().unwrap().status;
        assert!(status.has_more && status.loading);
        assert!(state.begin_releases().is_none());
        assert!(state.finish(Response { identity: albums.identity(), result: Ok(page(vec![], None)) }));
        assert!(!state.model().unwrap().status.loading);
        assert!(matches!(state.begin_releases(),
            Some(Request::Songs { continuation: Some(token), .. }) if token == "more-singles"));
    }

    #[test]
    fn release_shelf_and_discography_share_pages_and_preserve_wire_type() {
        let mut state = artist_release_sources();
        let albums = state.prefetch_artist_releases().unwrap();
        assert!(!state.model().unwrap().status.loading);
        assert!(state.prefetch_artist_releases().is_none());
        assert!(state.open_discography().is_none());
        assert!(state.model().unwrap().status.loading);
        assert!(state.back());
        assert!(state.prefetch_artist_releases().is_none());
        assert!(state.finish(Response { identity: albums.identity(), result: Ok(page(vec![release("album", "2024", "album")], Some("more"))) }));

        let singles = state.prefetch_artist_releases().unwrap();
        assert!(matches!(&singles, Request::Songs { browse_id, continuation: None, .. } if browse_id == "singles"));
        assert!(state.finish(Response { identity: singles.identity(), result: Ok(page(vec![release("ep", "2025", "EP")], None)) }));
        let Some(Page::Artist(artist)) = state.model().unwrap().page else { panic!("artist expected"); };
        let [ArtistSongsItem::Album(ep), ArtistSongsItem::Album(album)] = artist.releases else { panic!("two sorted releases expected"); };
        assert_eq!((ep.album.id.as_str(), album.album.id.as_str()), ("ep", "album"));
        assert_eq!(ep.album.album_type.as_deref(), Some("EP"));
        assert!(ReleaseKind::Single.matches(ep.album_type.as_deref()));
        assert!(state.open_discography().is_none());
        let more = state.begin_releases().unwrap();
        assert!(matches!(&more, Request::Songs { continuation: Some(token), .. } if token == "more"));
        assert!(state.finish(Response { identity: more.identity(), result: Ok(page(vec![release("older", "2023", "album")], None)) }));
        assert!(state.back());
        assert!(state.open_discography().is_none());
        assert!(state.begin_releases().is_none());
        let Some(Page::Discography(discography)) = state.model().unwrap().page else { panic!("discography expected"); };
        assert_eq!(discography.items.len(), 3);
    }

    #[test]
    fn release_prefetch_keeps_preview_on_failure_and_foreground_can_retry() {
        let mut state = artist_release_sources();
        let albums = state.prefetch_artist_releases().unwrap();
        assert!(state.finish(Response::error(albums.identity(), "offline".into())));
        assert!(state.model().unwrap().status.error.is_none());
        let singles = state.prefetch_artist_releases().unwrap();
        assert!(state.finish(Response { identity: singles.identity(), result: Ok(page(vec![], None)) }));
        assert!(state.prefetch_artist_releases().is_none());
        let albums = state.open_discography().unwrap();
        assert!(matches!(&albums, Request::Songs { browse_id, continuation: None, .. } if browse_id == "albums"));
        assert!(state.finish(Response::error(albums.identity(), "offline".into())));
        assert_eq!(state.model().unwrap().status.error, Some("offline"));
        let Some(Page::Discography(discography)) = state.model().unwrap().page else { panic!("discography expected"); };
        assert_eq!(discography.items.len(), 1);
        assert!(state.retry().is_some());
    }

    #[test]
    fn changing_discography_tab_keeps_the_pending_first_page() {
        let mut state = artist_release_sources();
        let albums = state.prefetch_artist_releases().unwrap();
        assert!(state.open_discography().is_none());
        assert!(state.select_releases(ReleaseKind::Single).is_none());
        assert!(state.finish(Response { identity: albums.identity(), result: Ok(page(vec![release("album", "2024", "album")], None)) }));
        let singles = state.prefetch_artist_releases().unwrap();
        assert!(matches!(&singles, Request::Songs { browse_id, continuation: None, .. } if browse_id == "singles"));
        assert!(state.finish(Response { identity: singles.identity(), result: Ok(page(vec![release("single", "2024", "single")], None)) }));
        assert!(state.select_releases(ReleaseKind::Album).is_none());
        let Some(Page::Discography(discography)) = state.model().unwrap().page else { panic!("discography expected"); };
        let [ArtistSongsItem::Album(album), ArtistSongsItem::Album(single)] = discography.items else { panic!("two sorted releases expected"); };
        assert_eq!((album.album.id.as_str(), single.album.id.as_str()), ("album", "single"));
    }

    #[test]
    fn artist_likes_filter_uses_preview_then_projects_results_and_actions_in_visible_order() {
        let mut state = EntityState::default();
        let mut preview = entity_track("preview", "Preview", "Artist", None);
        preview.like_status = Some("LIKE".into());
        load_artist_with_songs(&mut state, "UC-likes", vec![preview]);
        let first = state.open_songs().unwrap();
        let mut liked = LikedIndex::new();
        liked.hydrate_ids(["indexed"]);
        assert!(state.toggle_artist_likes(&liked));
        assert_eq!(state.track(TrackList::AllSongs, 0).unwrap().id, "preview");

        let mut wire = entity_track("wire", "Wire", "Artist", None);
        wire.like_status = Some("LIKE".into());
        assert!(state.finish(Response {
            identity: first.identity(),
            result: Ok(page(vec![track("ignored"), release("album", "2025", "Album"),
                ArtistSongsItem::Track(wire), track("indexed"), track("indexed")], Some("next"))),
        }));
        assert!(state.sync_artist_likes(&liked));
        let model = state.model().unwrap();
        let Some(Page::Tracks(view)) = model.page else { panic!("tracks expected"); };
        assert!(view.likes_only);
        assert_eq!(view.artist_id, Some("UC-likes"));
        assert_eq!(view.tracks.len(), 3);
        assert!(!model.status.has_more);
        assert!(model.auto_page.is_none());
        assert!(state.begin_list().is_none());
        let tracks = state.current_tracks(TrackList::AllSongs);
        assert_eq!(tracks.iter().map(|track| track.id.as_str()).collect::<Vec<_>>(), ["wire", "indexed", "indexed"]);
        let (batch, selected) = state.artist_song_batch(TrackList::AllSongs, 2, |_| true).unwrap();
        assert_eq!(selected, 2);
        assert_eq!(batch[selected].track.id, "indexed");
        let mut art = Vec::new();
        state.for_each_artwork(|row| { art.push(row.id.to_owned()); true });
        assert_eq!(art, ["wire", "indexed", "indexed"]);

        let seq = liked.begin_rating("wire", LikeStatus::Indifferent).unwrap();
        assert!(state.sync_artist_likes(&liked));
        assert_eq!(state.track(TrackList::AllSongs, 0).unwrap().id, "indexed");
        assert!(liked.finish_rating("wire", seq, false));
        assert!(state.sync_artist_likes(&liked));
        assert_eq!(state.track(TrackList::AllSongs, 0).unwrap().id, "wire");

        assert!(state.back());
        assert!(state.open_songs().is_none());
        assert!(state.sync_artist_likes(&liked));
        assert_eq!(state.track(TrackList::AllSongs, 0).unwrap().id, "wire");
        assert!(state.toggle_artist_likes(&liked));
        assert_eq!(state.track(TrackList::AllSongs, 0).unwrap().id, "ignored");
        assert_eq!(state.model().unwrap().auto_page.map(|(_, token)| token), Some("next"));
    }

    #[test]
    fn all_songs_requests_its_artists_portrait_even_when_no_tracks_are_visible() {
        let mut state = EntityState::default();
        load_artist_with_songs(&mut state, "UC-portrait", Vec::new());
        let Data::Artist { profile: Some(ArtistProfile::Artist(detail)), .. } = &mut state.views.last_mut().unwrap().data else {
            panic!("artist expected");
        };
        detail.artwork = Some("https://example.test/artist.jpg".into());
        state.open_songs().unwrap();
        let mut artwork = Vec::new();
        state.for_each_artwork(|art| {
            artwork.push((art.id.to_owned(), art.url.map(str::to_owned)));
            true
        });
        assert_eq!(artwork, [("UC-portrait".to_owned(), Some("https://example.test/artist.jpg".to_owned()))]);
    }

    #[test]
    fn artist_batch_preserves_duplicate_occurrences_and_playable_start_index() {
        let mut tracks = [
            entity_track("blocked", "Provider disabled", "Artist", None),
            entity_track("same", "First", "Artist", None),
            entity_track("hidden", "Unavailable", "Artist", None),
            entity_track("same", "Selected duplicate", "Artist", None),
        ];
        tracks[2].is_available = Some(false);
        let playable = |track: &Track| track.id != "blocked";
        let (batch, start) = select_artist_song_batch(tracks.iter(), 3, playable).unwrap();
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[start].track.title, "Selected duplicate");
        assert!(select_artist_song_batch(tracks.iter(), 2, playable).is_none());
    }

    #[test]
    fn all_songs_autoloads_empty_pages_and_stops_a_token_cycle() {
        let mut state = EntityState::default();
        state.push_loaded(Data::List(ListData {
            title: "Artist".into(), subtitle: "All songs", kind: PageKind::Songs,
            list: TrackList::AllSongs, items: Vec::new(),
            source: Browse::remote(Some("VL-songs".into()), None),
            artist_songs: ArtistSongFilter::default(),
        }));
        let first = state.begin_list().unwrap();
        let route = first.identity().view;
        assert!(state.finish(Response { identity: first.identity(), result: Ok(page(vec![], Some("a"))) }));
        assert_eq!(state.model().unwrap().auto_page, Some((route, "a")));
        assert!(state.handle(Message::AutoLoadMore { route: route + 1, token: "a".into() }).is_none());
        let second = state.handle(Message::AutoLoadMore { route, token: "a".into() }).unwrap();
        assert!(state.finish(Response { identity: second.identity(), result: Ok(page(vec![], Some("b"))) }));
        let third = state.handle(Message::AutoLoadMore { route, token: "b".into() }).unwrap();
        assert!(state.finish(Response { identity: third.identity(), result: Ok(page(vec![track("eventual")], Some("a"))) }));
        assert_eq!(state.track(TrackList::AllSongs, 0).unwrap().id, "eventual");
        assert_eq!(state.model().unwrap().auto_page, None);
        assert!(state.begin_list().is_none());
    }

    fn playlist_page(
        id: &str,
        title: &str,
        tracks: Vec<EntityTrack>,
        continuation: Option<&str>,
        unavailable_count: usize,
    ) -> PlaylistPage {
        PlaylistPage {
            id: id.into(),
            title: title.into(),
            description: None,
            author: Some("Owner".into()),
            thumb_url: None,
            owned: true,
        is_pinned: None, feedback: Default::default(),
            track_count: None,
            year: None,
            duration: None,
            privacy: None,
            unavailable_count,
            tracks,
            continuation: continuation.map(str::to_owned),
        }
    }

    #[test]
    fn confirmed_collection_pin_updates_parked_playlist_without_resetting_rows() {
        let mut state = EntityState::default();
        let request = state.open_playlist("VLPLfixture".into(), "Fixture".into()).unwrap();
        let first = playlist_page("PLfixture", "Fixture", vec![entity_track("one", "One", "Artist", None)], Some("next"), 0);
        assert!(state.finish(Response { identity: request.identity(), result: Ok(ResponseData::Playlist(first)) }));
        state.park(42);
        state.update_collection_pin("PLfixture", None, false, true, Err(catalog::HomeFeedbackAction::Pin));
        state.resume(42);
        assert!(state.collection_pin_target().unwrap().pinned);
        let page = state.current_playlist().unwrap();
        assert_eq!(page.continuation.as_deref(), Some("next"));
        assert_eq!(page.tracks.len(), 1);
    }

    #[test]
    fn yandex_playlist_playback_preserves_order_and_skips_unavailable_rows() {
        let mut state = EntityState::default();
        let item = catalog::HomeItem {
            id: "17".into(), item_type: "playlist".into(), display_type: None, title: "Mix".into(),
            artists: Vec::new(), artist_ids: Vec::new(), thumb_url: None, album_id: None,
            playlist_id: Some("42".into()), year: None, description: None, is_pinned: false,
            duration: None, views: None, source: Some("yandex".into()),
        };
        let request = state.open_yandex_collection(item).unwrap();
        let mut unavailable = entity_track("yandex:3", "Unavailable", "Artist", None);
        unavailable.is_available = Some(false);
        let tracks = vec![
            entity_track("yandex:1", "First", "Artist", None),
            unavailable,
            entity_track("yandex:2", "Second", "Artist", None),
        ];
        let playlist = playlist_page("yandex:playlist:42:17", "Mix", tracks, None, 1);
        assert!(state.finish(Response { identity: request.identity(), result: Ok(ResponseData::Playlist(playlist)) }));
        assert_eq!(state.current_entity_tracks(TrackList::Playlist).len(), 2);
        assert!(state.entity_track(TrackList::Playlist, 1).is_none());
        assert_eq!(state.entity_track(TrackList::Playlist, 2).unwrap().track.id, "yandex:2");
        let (batch, start) = state.collection_song_batch(TrackList::Playlist, 2, |_| true).unwrap();
        assert_eq!(batch[0].track.id, "yandex:1");
        assert_eq!(start, 1);
    }

    #[test]
    fn playlist_batch_starts_at_selected_duplicate_after_unavailable_rows() {
        let mut state = EntityState::default();
        let request = state.open_playlist("PL-mix".into(), "Mix".into()).unwrap();
        assert!(state.is_loading_visible());
        let mut unavailable = entity_track("off", "Unavailable", "Artist", None);
        unavailable.is_available = Some(false);
        let tracks = vec![
            unavailable,
            entity_track("same", "First", "Artist", None),
            entity_track("same", "Second", "Artist", None),
        ];
        let playlist = playlist_page("PL-mix", "Mix", tracks, Some("later"), 0);
        assert!(state.finish(Response { identity: request.identity(), result: Ok(ResponseData::Playlist(playlist)) }));
        assert!(!state.is_loading_visible());
        assert!(state.collection_song_batch(TrackList::Playlist, 0, |_| true).is_none());
        let (batch, start) = state.collection_song_batch(TrackList::Playlist, 2, |_| true).unwrap();
        assert_eq!(batch.len(), 2);
        assert_eq!(start, 1);
        assert_eq!(batch[start].track.title, "Second");
        assert!(!state.pending_liked_continuation());
        assert_eq!(state.current_playlist().unwrap().id, "PL-mix");
    }

    #[test]
    fn liked_batch_uses_display_order_and_identifies_only_active_continuation() {
        let mut state = EntityState::default();
        let request = state.open_liked_songs().unwrap();
        let tracks = vec![entity_track("z", "Zulu", "Artist", None), entity_track("a", "Alpha", "Artist", None)];
        let liked = playlist_page("LM", "Liked", tracks, Some("later"), 0);
        assert!(!state.pending_liked_continuation());
        assert!(state.finish(Response::liked(request.identity(), Ok(Arc::new(liked)))));
        state.set_liked_sort(LikedSort::Title);
        let (batch, start) = state.collection_song_batch(TrackList::LikedSongs, 0, |_| true).unwrap();
        assert_eq!(start, 0);
        assert_eq!(batch[start].track.title, "Alpha");
        assert!(std::ptr::eq(batch[start], state.entity_track(TrackList::LikedSongs, 0).unwrap()));
        assert!(std::ptr::eq(state.current_liked_rows().next().unwrap(), batch[start]));
        let more = state.begin_liked_more().unwrap();
        assert!(state.pending_liked_continuation());
        let liked = playlist_page("LM", "Liked", Vec::new(), Some("later"), 0);
        assert!(state.finish(Response::liked(more.identity(), Ok(Arc::new(liked)))));
        assert!(!state.pending_liked_continuation());
        assert!(state.begin_liked_more().is_none());
    }

    #[test]
    fn repeating_a_detail_refreshes_in_place_and_deleted_playlists_do_not_reappear_on_back() {
        let mut state = EntityState::default();
        for kind in [PageKind::Artist, PageKind::Album, PageKind::Playlist] {
            let open = |state: &mut EntityState| match kind {
                PageKind::Artist => state.open_artist("UC1".into()),
                PageKind::Album => state.open_album("MPRE1".into()),
                _ => state.open_playlist("PL1".into(), "First".into()),
            };
            let first = open(&mut state).unwrap().identity();
            let next = open(&mut state).unwrap().identity();
            assert_eq!(first.view, next.view);
            assert_ne!(first.request, next.request);
        }
        state.park(42);
        state.open_playlist("PL1".into(), "First".into());
        state.park(51);
        state.open_playlist("PL2".into(), "Second".into());
        assert_eq!(state.forget_playlist("PL1"), vec![51]);
        assert_eq!(state.playlist_id(), Some("PL2"));
        assert!(state.back());
        state.resume(42);
        assert_eq!(state.current_kind(), Some(PageKind::Album));
        assert!(state.back());
        assert_eq!(state.current_kind(), Some(PageKind::Artist));
        assert!(state.back());
        assert!(!state.is_open());
    }

    #[test]
    fn sidebar_detour_restores_nested_entities_and_reissues_only_interrupted_requests() {
        let mut state = EntityState::default();
        let first = state.open_playlist("PL1".into(), "First".into()).unwrap();
        let playlist = state.route();
        let artist = state.open_artist("UC1".into()).unwrap();
        let previous = state.route();
        state.park(42);
        assert!(state.is_parked(42));
        assert!(!state.is_open());
        state.open_playlist("PL2".into(), "Second".into()).unwrap();
        assert!(state.back());
        state.resume(42);
        assert_eq!(state.route(), previous);
        assert!(!state.is_parked(42));
        let next = state.resume_request().unwrap();
        assert_ne!(artist.identity(), next.identity());
        assert!(!state.finish(Response::error(artist.identity(), "stale".into())));
        assert!(state.resume_request().is_none());
        assert!(state.back());
        assert_eq!(state.route(), playlist);
        assert_ne!(first.identity(), state.resume_request().unwrap().identity());
        state.park(43);
        state.discard(43);
        assert!(!state.is_parked(43));
    }

    #[test]
    fn retry_preserves_items_continuation_and_duplicate_positions() {
        let mut state = EntityState::default();
        state.views.push(View {
            id: 1,
            data: Data::List(ListData {
                title: "Artist".into(),
                subtitle: "All songs",
                kind: PageKind::Songs,
                list: TrackList::AllSongs,
                items: Vec::new(),
                source: Browse::remote(Some("songs".into()), None),
                artist_songs: ArtistSongFilter::default(),
            }),
            request: None,
            error: None,
            viewport: Viewport::default(),
            used_continuations: HashSet::new(),
            raw_scroll_offset: None,
            restore_compacted_scroll: false,
        });
        state.next_id = 1;

        let initial = state.begin_list().unwrap();
        assert!(state.finish(Response {
            identity: initial.identity(),
            result: Ok(page(vec![track("same"), track("other")], Some("next"))),
        }));
        let failed = state.begin_list().unwrap();
        assert!(state.finish(Response {
            identity: failed.identity(),
            result: Err("network".into()),
        }));

        let retry = state.retry().unwrap();
        assert!(matches!(&retry, Request::Songs { continuation: Some(token), .. } if token == "next"));
        assert!(!state.finish(Response {
            identity: failed.identity(),
            result: Ok(page(vec![track("late")], None)),
        }));
        assert!(state.finish(Response {
            identity: retry.identity(),
            result: Ok(page(vec![track("same")], None)),
        }));

        let Data::List(list) = &state.views[0].data else { panic!("list expected") };
        assert_eq!(list.items.len(), 3);
        assert_eq!(list.source.continuation, None);
        assert_eq!(state.track(TrackList::AllSongs, 0).unwrap().id, "same");
        assert_eq!(state.track(TrackList::AllSongs, 1).unwrap().id, "other");
        assert_eq!(state.track(TrackList::AllSongs, 2).unwrap().id, "same");
    }

    #[test]
    fn playlist_header_grows_with_loaded_rows_but_preserves_a_known_total() {
        for (total, expected) in [(1, 2), (25, 25)] {
            let mut state = EntityState::default();
            let req = state.open_playlist("MPLAUCtest".into(), "Saved".into()).unwrap();
            let mut first = playlist_page("MPLAUCtest", "Saved", vec![entity_track("a", "One", "A", None)], Some("more"), 0);
            first.track_count = Some(total);
            assert!(state.finish(Response { identity: req.identity(), result: Ok(ResponseData::Playlist(first)) }));
            let more = state.handle(crate::entity_view::Message::Page(PageAction::LoadMore)).unwrap();
            let next = playlist_page("MPLAUCtest", "", vec![entity_track("b", "Two", "B", None)], None, 0);
            assert!(state.finish(Response { identity: more.identity(), result: Ok(ResponseData::Playlist(next)) }));
            assert_eq!(state.current_playlist().unwrap().track_count, Some(expected));
        }
    }

    #[test]
    fn playlist_loads_initial_and_merges_continuation() {
        let mut state = EntityState::default();
        let req = state.open_playlist("PL123".into(), "Mix".into()).unwrap();
        assert_eq!(state.current_kind(), Some(PageKind::Playlist));
        assert!(state.finish(Response {
            identity: req.identity(),
            result: Ok(ResponseData::Playlist(playlist_page(
                "PL123",
                "",
                vec![entity_track("t1", "Alpha", "A", Some("Zed"))],
                Some("tok1"),
                1,
            ))),
        }));
        let pl = state.current_playlist().unwrap();
        assert_eq!(pl.title, "Mix");
        assert_eq!(pl.tracks.len(), 1);
        assert_eq!(pl.unavailable_count, 1);

        let more = state.handle(crate::entity_view::Message::Page(PageAction::LoadMore)).unwrap();
        assert!(matches!(&more, Request::Playlist { id, continuation: Some(t), .. } if id == "PL123" && t == "tok1"));
        assert!(state.finish(Response {
            identity: more.identity(),
            result: Ok(ResponseData::Playlist(playlist_page(
                "PL123",
                "Ignored",
                vec![entity_track("t2", "Beta", "B", Some("One"))],
                None,
                2,
            ))),
        }));
        let pl = state.current_playlist().unwrap();
        assert_eq!(pl.title, "Mix");
        assert_eq!(pl.tracks.len(), 2);
        assert_eq!(pl.unavailable_count, 3);
        assert_eq!(pl.continuation, None);
        assert_eq!(state.track(TrackList::Playlist, 1).unwrap().id, "t2");
    }

    #[test]
    fn auto_playlist_page_ignores_stale_requests_and_stops_on_errors_or_replayed_tokens() {
        use crate::entity_view::Message;

        let mut state = EntityState::default();
        let initial = state.open_playlist("PL123".into(), "Mix".into()).unwrap();
        let route = initial.identity().view;
        let result = |request: &Request, cursor| Response {
            identity: request.identity(),
            result: Ok(ResponseData::Playlist(playlist_page("PL123", "Mix", vec![], cursor, 0))),
        };
        let auto = |route, token: &str| Message::AutoLoadMore { route, token: token.into() };
        assert!(state.finish(result(&initial, Some("a"))));
        assert_eq!(state.model().unwrap().auto_page, Some((route, "a")));
        assert!(state.handle(auto(route + 1, "a")).is_none());
        assert!(state.handle(auto(route, "obsolete")).is_none());
        let first = state.handle(auto(route, "a")).unwrap();
        assert!(state.handle(auto(route, "a")).is_none());
        assert!(state.finish(Response::error(first.identity(), "offline".into())));
        assert_eq!(state.model().unwrap().auto_page, None);
        assert!(state.handle(auto(route, "a")).is_none());
        let retry = state.handle(Message::Page(PageAction::Retry)).unwrap();
        assert!(matches!(&retry, Request::Playlist { continuation: Some(token), .. } if token == "a"));
        assert!(state.finish(result(&retry, Some("b"))));
        let next = state.handle(auto(route, "b")).unwrap();
        assert!(state.finish(result(&next, Some("a"))));
        assert_eq!(state.current_playlist().unwrap().continuation, None);
        assert_eq!(state.model().unwrap().auto_page, None);
    }

    #[test]
    fn liked_header_counts_follow_source_filters_and_mutated_snapshots() {
        let mut page = Arc::new(playlist_page("LM", "Liked", vec![
            entity_track("yt", "YouTube", "A", None),
            entity_track("sc:1", "SoundCloud", "B", None),
        ], None, 0));
        let mut cache = LikedCountsCache::default();
        let all = [true; 3];
        let youtube = [true, false, false];
        assert_eq!(cache.get(&page, all, all), (2, 0));
        assert_eq!(cache.get(&page, all, youtube), (1, 0));
        assert_eq!(cache.get(&page, all, all), (2, 0));
        Arc::make_mut(&mut page).tracks[1].is_available = Some(false);
        assert_eq!(cache.get(&page, all, all), (2, 1));
        Arc::make_mut(&mut page).tracks.pop();
        assert_eq!(cache.get(&page, all, all), (1, 0));
    }

    #[test]
    fn liked_cache_is_visible_to_track_actions_until_successful_root_response() {
        use crate::entity_view::Message;

        let mut state = EntityState::default();
        state.set_youtube_liked_fallback(vec![entity_track("cached", "Cache", "A", None)]);
        let initial = state.open_liked_songs().unwrap();
        let short = playlist_page("LM", "Liked", vec![entity_track("short", "Short", "A", None)], Some("next"), 0);
        state.preview_liked_songs(initial.identity(), Arc::new(short), false);
        assert_eq!(state.track(TrackList::LikedSongs, 0).unwrap().id, "cached");
        assert_eq!(state.current_tracks(TrackList::LikedSongs)[0].id, "cached");
        assert!(state.current_network_liked_playlist().is_none());
        assert!(state.finish(Response::error(initial.identity(), "offline".into())));
        assert_eq!(state.track(TrackList::LikedSongs, 0).unwrap().id, "cached");
        assert_eq!(state.model().unwrap().auto_page, None);
        let retry = state.handle(Message::Page(PageAction::Retry)).unwrap();
        assert!(matches!(&retry, Request::LikedSongs { continuation: None, .. }));
        assert!(state.finish(Response {
            identity: retry.identity(),
            result: Ok(ResponseData::LikedSongs(Arc::new(playlist_page("LM", "Liked", vec![], Some("next"), 0)))),
        }));
        assert!(state.current_network_liked_playlist().is_some());
        assert_eq!(state.model().unwrap().auto_page, Some((retry.identity().view, "next")));
        state.set_youtube_liked_fallback(vec![entity_track("new-cache", "New Cache", "A", None)]);
        assert!(state.current_tracks(TrackList::LikedSongs).is_empty());
    }

    #[test]
    fn cold_liked_preview_has_no_scroll_trigger_and_rejects_old_view_responses() {
        let mut state = EntityState::default();
        let request = state.open_liked_songs().unwrap();
        let first = Arc::new(playlist_page("LM", "Liked", vec![entity_track("first", "First", "A", None)], Some("next"), 0));
        state.preview_liked_songs(request.identity(), Arc::clone(&first), false);
        assert_eq!(state.current_entity_tracks(TrackList::LikedSongs).len(), 1);
        assert!(state.model().unwrap().auto_page.is_none());
        assert!(!state.is_loading_visible());

        assert!(state.back());
        let fresh = state.open_liked_songs().unwrap();
        let stale = Arc::new(playlist_page("LM", "Old account", vec![entity_track("stale", "Stale", "A", None)], None, 0));
        state.preview_liked_songs(request.identity(), stale, true);
        assert_eq!(state.current_entity_tracks(TrackList::LikedSongs)[0].track.id, "first");
        let complete = playlist_page("LM", "Liked", vec![
            entity_track("first", "First", "A", None),
            entity_track("second", "Second", "A", None),
        ], None, 0);
        assert!(state.finish(Response::liked(fresh.identity(), Ok(Arc::new(complete)))));
        assert_eq!(state.current_entity_tracks(TrackList::LikedSongs).len(), 2);
        assert!(state.model().unwrap().auto_page.is_none());
    }

    #[test]
    fn recovered_likes_keep_server_order_late_import_and_confirmed_edits_in_one_list() {
        let mut state = EntityState::default();
        let make = |id| entity_track(id, id, "Artist", None);
        state.set_youtube_liked_fallback(vec![make("imported"), make("removed"), make("imported")]);
        let request = state.open_liked_songs().unwrap();
        state.record_confirmed_youtube_rating("removed".into(), catalog::LikeStatus::Indifferent, None, None);
        state.record_confirmed_youtube_rating("local".into(), catalog::LikeStatus::Like, Some(make("local")), None);
        let recovered = Arc::new(playlist_page("LM", "Liked", vec![make("first"), make("removed"), make("last")], None, 0));
        assert!(state.finish(Response::recovered_liked(request.identity(), recovered)));
        let ids = |state: &EntityState| state.current_tracks(TrackList::LikedSongs)
            .iter().map(|track| track.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&state), ["local", "first", "last", "imported"]);
        state.set_youtube_liked_fallback(vec![make("last"), make("imported"), make("new-import"), make("removed")]);
        assert_eq!(ids(&state), ["local", "first", "last", "imported", "new-import"]);
        assert!(state.model().unwrap().auto_page.is_none());
    }

    #[test]
    fn recovered_response_reuses_installed_rows_after_a_late_import() {
        let mut state = EntityState::default();
        let make = |id| entity_track(id, id, "Artist", None);
        let request = state.open_liked_songs().unwrap();
        let raw = Arc::new(playlist_page("LM", "Liked", vec![make("server")], None, 0));
        state.remember_youtube_liked_snapshot(Arc::clone(&raw), false);
        state.set_youtube_liked_fallback(vec![make("offline"), make("removed")]);
        state.record_confirmed_youtube_rating("removed".into(), catalog::LikeStatus::Indifferent, None, None);
        let before = state.liked_projection().0.unwrap();
        assert!(state.finish(Response::recovered_liked(request.identity(), raw)));
        assert!(Arc::ptr_eq(&before, &state.liked_projection().0.unwrap()));
        let rows = state.current_tracks(TrackList::LikedSongs);
        assert_eq!(rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["server", "offline"]);
        assert!(state.model().unwrap().auto_page.is_none());
    }

    #[test]
    fn background_recovery_replaces_the_first_preview_before_reopening() {
        let mut state = EntityState::default();
        let request = state.open_liked_songs().unwrap();
        let preview = Arc::new(playlist_page("LM", "Liked", vec![entity_track("first", "First", "A", None)], Some("next"), 0));
        state.preview_liked_songs(request.identity(), preview, false);
        assert!(state.back());
        let recovered = Arc::new(playlist_page("LM", "Liked", vec![
            entity_track("first", "First", "A", None), entity_track("tail", "Tail", "A", None),
        ], None, 0));
        state.remember_youtube_liked_snapshot(recovered, false);
        state.open_liked_songs().unwrap();
        assert_eq!(state.current_tracks(TrackList::LikedSongs).len(), 2);
        assert_eq!(state.track(TrackList::LikedSongs, 1).unwrap().id, "tail");
        assert!(!state.is_loading_visible());
    }

    #[test]
    fn liked_back_adopts_a_background_commit_without_resetting_controls_or_ratings() {
        let mut state = EntityState::default();
        let initial = state.open_liked_songs().unwrap();
        let first = Arc::new(playlist_page("LM", "Liked", vec![
            entity_track("old", "Match old", "Artist", None),
        ], None, 0));
        assert!(state.finish(Response::liked(initial.identity(), Ok(first))));
        state.set_liked_filter("Match".into());
        state.set_liked_sort(LikedSort::Album);
        state.toggle_liked_reverse();
        state.toggle_liked_source(LikedSource::SoundCloud);
        state.handle(crate::entity_view::Message::Scroll { route: initial.identity().view, offset: 320.0, height: 280.0 });
        let scroll = state.scroll_target().unwrap().1;
        assert!(scroll > 0.0);
        let refreshing = state.refresh().unwrap();
        state.open_artist("UC-child".into()).unwrap();

        let latest = Arc::new(playlist_page("LM", "Liked", vec![
            entity_track("new", "Match new", "Artist", None),
            entity_track("remove", "Match removed", "Artist", None),
            entity_track("filtered", "Different title", "Artist", None),
        ], None, 0));
        state.remember_youtube_liked_snapshot(Arc::clone(&latest), true);
        assert!(!state.finish(Response::liked(refreshing.identity(), Ok(latest))));
        state.record_confirmed_youtube_rating("remove".into(), catalog::LikeStatus::Indifferent, None, None);
        state.record_confirmed_youtube_rating("local".into(), catalog::LikeStatus::Like,
            Some(entity_track("local", "Match local", "Artist", None)), None);
        assert!(state.back());

        assert_eq!(state.scroll_target().unwrap().1, scroll);
        let Some(Page::LikedSongs(view)) = state.model().unwrap().page else { panic!("expected liked page") };
        assert_eq!(view.filter, "Match");
        assert_eq!(view.sort, LikedSort::Album);
        assert!(view.reversed);
        assert!(!view.sources[LikedSource::SoundCloud.index()]);
        let ids = state.current_tracks(TrackList::LikedSongs).into_iter().map(|track| track.id).collect::<HashSet<_>>();
        assert_eq!(ids, HashSet::from(["new".to_owned(), "local".to_owned()]));
        assert!(state.resume_request().is_none());
    }

    #[test]
    fn paused_liked_route_uses_background_authority_when_restored() {
        let mut state = EntityState::default();
        let initial = state.open_liked_songs().unwrap();
        let first = Arc::new(playlist_page("LM", "Liked", vec![entity_track("first", "First", "A", None)], None, 0));
        assert!(state.finish(Response::liked(initial.identity(), Ok(first))));
        state.park(42);
        let latest = Arc::new(playlist_page("LM", "Liked", vec![entity_track("second", "Second", "A", None)], None, 0));
        state.remember_youtube_liked_snapshot(latest, true);
        state.resume(42);
        assert_eq!(state.track(TrackList::LikedSongs, 0).unwrap().id, "second");
        assert!(state.resume_request().is_none());
    }

    #[test]
    fn parked_liked_routes_share_the_latest_snapshot_and_restore_filter() {
        let mut state = EntityState::default();
        let first = state.open_liked_songs().unwrap();
        let initial = Arc::new(playlist_page("LM", "Liked", vec![entity_track("one", "One", "A", None)], None, 0));
        assert!(state.finish(Response::liked(first.identity(), Ok(Arc::clone(&initial)))));
        state.set_liked_filter("Two".into());
        state.park(42);
        assert!(matches!(&state.parked[&42][0].data, Data::LikedSongs { page: None, order, .. } if order.is_empty()));
        drop(initial);
        let second = state.open_liked_songs().unwrap();
        let latest = Arc::new(playlist_page("LM", "Liked", vec![
            entity_track("one", "One", "A", None), entity_track("two", "Two", "A", None),
        ], None, 0));
        assert!(state.finish(Response::liked(second.identity(), Ok(Arc::clone(&latest)))));
        state.park(43);
        state.resume(42);
        assert!(matches!(&state.views[0].data,
            Data::LikedSongs { page: Some(page), .. } if Arc::ptr_eq(page, &latest)));
        assert_eq!(state.current_tracks(TrackList::LikedSongs).iter().map(|track| track.id.as_str()).collect::<Vec<_>>(), ["two"]);
    }

    #[test]
    fn incomplete_liked_refresh_preserves_local_confirmed_changes_until_account_reset() {
        let mut state = EntityState::default();
        state.set_youtube_liked_fallback(vec![
            entity_track("old", "Old", "A", None), entity_track("kept", "Kept", "A", None),
        ]);
        let request = state.open_liked_songs().unwrap();
        state.record_confirmed_youtube_rating("old".into(), catalog::LikeStatus::Indifferent, None, None);
        state.record_confirmed_youtube_rating("new".into(), catalog::LikeStatus::Like,
            Some(entity_track("new", "New", "A", None)), None);
        assert!(state.finish(Response::error(request.identity(), "Incomplete".into())));
        let visible = |state: &EntityState| state.current_tracks(TrackList::LikedSongs).into_iter()
            .map(|track| track.id).collect::<Vec<_>>();
        assert_eq!(visible(&state), ["new", "kept"]);
        state.set_youtube_liked_fallback(Vec::new());
        state.reset_youtube_liked_session();
        assert!(visible(&state).is_empty());
    }

    #[test]
    fn artist_songs_scroll_uses_the_rendered_row_height() {
        let mut state = EntityState::default();
        let view = View {
            id: 1,
            data: Data::List(ListData {
                title: "Artist".into(),
                subtitle: "All songs",
                kind: PageKind::Songs,
                list: TrackList::AllSongs,
                items: Vec::new(),
                source: Browse::remote(None, None),
                artist_songs: ArtistSongFilter::default(),
            }),
            viewport: Viewport::default(),
            request: None,
            error: None,
            used_continuations: HashSet::new(),
            raw_scroll_offset: None,
            restore_compacted_scroll: false,
        };
        state.views.push(view);
        for (offset, expected) in [(53.9, 0.0), (54.0, 54.0), (107.9, 54.0), (108.0, 108.0)] {
            state.handle(crate::entity_view::Message::Scroll { route: state.route().unwrap(), offset, height: 600.0 });
            assert_eq!(state.views[0].viewport.offset, expected);
        }
    }

    #[test]
    fn playlist_rename_updates_a_previous_page_without_touching_the_current_playlist() {
        let mut state = EntityState::default();
        for (id, title) in [("PL_first", "Old title"), ("PL_second", "Other title")] {
            let request = state.open_playlist(id.into(), title.into()).unwrap();
            assert!(state.finish(Response {
                identity: request.identity(),
                result: Ok(ResponseData::Playlist(playlist_page(
                    id, title, vec![entity_track("track1", "Track", "Artist", None)], Some("next"), 0,
                ))),
            }));
        }
        state.rename_playlist("PL_first", "New title");
        assert_eq!(state.current_playlist().unwrap().title, "Other title");
        assert!(state.back());
        let playlist = state.current_playlist().unwrap();
        assert_eq!(playlist.title, "New title");
        assert_eq!(playlist.tracks.len(), 1);
        assert_eq!(playlist.continuation.as_deref(), Some("next"));
    }

    #[test]
    fn open_playlist_routes_lm_to_liked_songs() {
        let mut state = EntityState::default();
        let req = state.open_playlist("LM".into(), "Liked".into()).unwrap();
        assert!(matches!(req, Request::LikedSongs { .. }));
        assert_eq!(state.current_kind(), Some(PageKind::LikedSongs));
    }

    #[test]
    fn soundcloud_entity_routing_canonicalizes_and_rejects_mismatched_paths() {
        let account = "https://soundcloud.com/artist";
        assert_eq!(
            soundcloud_entity_request("https://m.soundcloud.com/artist/?ref=share", SoundCloudEntityKind::Artist).unwrap().as_deref(),
            Some(account),
        );
        assert!(soundcloud_entity_request(account, SoundCloudEntityKind::Playlist).is_err());
        assert!(soundcloud_entity_request("https://soundcloud.com/artist/song", SoundCloudEntityKind::Album).is_err());
        assert_eq!(soundcloud_entity_request("UC-youtube-fixture", SoundCloudEntityKind::Artist).unwrap(), None);
        let mut state = EntityState::default();
        let req = state.open_playlist("https://m.soundcloud.com/artist/sets/saved/?ref=share".into(), "Collection".into()).unwrap();
        assert!(matches!(req, Request::Playlist { id, .. } if id == "https://soundcloud.com/artist/sets/saved"));
    }

    #[test]
    fn late_soundcloud_profile_response_cannot_replace_the_current_collection() {
        let mut state = EntityState::default();
        let artist = state.open_artist("https://soundcloud.com/creator".into()).unwrap();
        let album = state.open_album("https://soundcloud.com/creator/sets/album".into()).unwrap();
        let stale = || Response::error(artist.identity(), "Late response".into());
        assert!(!state.finish(stale()));
        assert_eq!(state.current_kind(), Some(PageKind::Album));
        assert_eq!(state.current_album_id(), Some("https://soundcloud.com/creator/sets/album"));
        assert!(state.finish(Response::error(album.identity(), "Expected album result".into())));
        state.back();
        assert!(!state.finish(stale()));
        assert_eq!(state.current_artist_id(), Some("https://soundcloud.com/creator"));
    }

    #[test]
    fn liked_songs_source_toggle_filters_and_keeps_one_active() {
        let mut state = EntityState::default();
        let req = state.open_liked_songs().unwrap();
        let tracks = vec![
            entity_track("yt1", "YT Track", "A", None),
            entity_track("sc:42", "SC Track", "B", None),
            entity_track("ya:99", "YA Track", "C", None),
        ];
        state.finish(Response {
            identity: req.identity(),
            result: Ok(ResponseData::LikedSongs(Arc::new(playlist_page("LM", "Liked", tracks, None, 0)))),
        });

        state.toggle_liked_source(LikedSource::SoundCloud);
        assert_eq!(state.model().unwrap().page.map(|p| match p {
            Page::LikedSongs(v) => v.order.len(),
            _ => 0,
        }), Some(2));

        state.toggle_liked_source(LikedSource::Yandex);
        assert_eq!(state.model().unwrap().page.map(|p| match p {
            Page::LikedSongs(v) => v.order.len(),
            _ => 0,
        }), Some(1));

        // Disabling the last remaining active source is ignored.
        state.toggle_liked_source(LikedSource::YouTube);
        assert_eq!(state.model().unwrap().page.map(|p| match p {
            Page::LikedSongs(v) => v.order.len(),
            _ => 0,
        }), Some(1));
    }

    #[test]
    fn liked_songs_filter_and_album_sort_order_and_reverse() {
        let mut state = EntityState::default();
        let req = state.open_liked_songs().unwrap();
        let tracks = vec![
            entity_track("t1", "Song 1", "A", Some("Beta")),
            entity_track("t2", "Solo", "B", None),
            entity_track("t3", "Song 2", "C", Some("alpha")),
            entity_track("t4", "Song 3", "A", Some("Beta")),
            entity_track("t5", "Song 4", "C", Some("Alpha")),
        ];
        assert!(state.finish(Response {
            identity: req.identity(),
            result: Ok(ResponseData::LikedSongs(Arc::new(playlist_page("LM", "Liked", tracks, None, 0)))),
        }));

        state.set_liked_sort(LikedSort::Album);
        let ids: Vec<&str> = (0..5)
            .map(|i| state.track(TrackList::LikedSongs, i).unwrap().id.as_str())
            .collect();
        // Alpha (t5, t3 reversed newest-first), then Beta (t4, t1), then no album (t2).
        assert_eq!(ids, vec!["t5", "t3", "t4", "t1", "t2"]);

        state.toggle_liked_reverse();
        let rev_ids: Vec<&str> = (0..5)
            .map(|i| state.track(TrackList::LikedSongs, i).unwrap().id.as_str())
            .collect();
        assert_eq!(rev_ids, vec!["t2", "t1", "t4", "t3", "t5"]);

        state.toggle_liked_reverse();
        state.set_liked_filter("beta".into());
        assert_eq!(state.current_tracks(TrackList::LikedSongs).len(), 2);
        assert_eq!(state.track(TrackList::LikedSongs, 0).unwrap().id, "t4");
        assert_eq!(state.track(TrackList::LikedSongs, 1).unwrap().id, "t1");

        state.set_liked_filter(String::new());
        state.set_liked_sort(LikedSort::Title);
        assert_eq!(state.track(TrackList::LikedSongs, 0).unwrap().id, "t2"); // "Solo"
    }

    #[test]
    fn date_order_uses_descending_youtube_anchors_without_reordering_youtube() {
        let tracks = ["yt0", "yt1", "yt2", "yt3", "yt4", "yt5", "sc:1", "sc:2", "sc:3", "sc:4", "sc:5"]
            .map(|id| entity_track(id, id, "Artist", None));
        let dates = LikedDates {
            youtube: [("yt1".into(), 300), ("yt2".into(), 300), ("yt3".into(), 400), ("yt4".into(), 150)].into(),
            soundcloud: [("sc:1".into(), 100), ("sc:2".into(), 200), ("sc:3".into(), 300), ("sc:4".into(), 350)].into(),
            yandex: HashMap::new(),
        };
        let order = |filter, reversed, sources| {
            compute_liked_order_with_dates(&tracks, filter, LikedSort::Default, reversed, sources, &dates)
                .into_iter().map(|index| tracks[index].track.id.as_str()).collect::<Vec<_>>()
        };
        let expected = ["yt0", "sc:4", "yt1", "yt2", "yt3", "sc:3", "sc:2", "yt4", "sc:1", "yt5", "sc:5"];
        assert_eq!(order("", false, [true; 3]), expected);
        assert_eq!(order("", true, [true; 3]), expected.into_iter().rev().collect::<Vec<_>>());
        assert_eq!(order("sc:", false, [true; 3]), ["sc:4", "sc:3", "sc:2", "sc:1", "sc:5"]);
        assert_eq!(order("", false, [true, false, false]), ["yt0", "yt1", "yt2", "yt3", "yt4", "yt5"]);
    }

    #[test]
    fn chronological_order_interleaves_youtube_soundcloud_and_yandex_by_date() {
        let tracks = ["yt0", "yt1", "yt2", "sc:1", "yandex:10", "yandex:20", "yandex:30"]
            .map(|id| entity_track(id, id, "Artist", None));
        let dates = LikedDates {
            youtube: [("yt0".into(), 300), ("yt1".into(), 150)].into(),
            soundcloud: [("sc:1".into(), 200)].into(),
            yandex: [("yandex:10".into(), 350), ("yandex:20".into(), 180)].into(),
        };
        let order: Vec<_> = compute_liked_order_with_dates(&tracks, "", LikedSort::Default, false, [true; 3], &dates)
            .into_iter().map(|i| tracks[i].track.id.as_str()).collect();
        assert_eq!(order, ["yandex:10", "yt0", "sc:1", "yandex:20", "yt1", "yt2", "yandex:30"]);

        let yt_ya_only = LikedDates {
            youtube: [("yt0".into(), 300), ("yt1".into(), 150)].into(),
            soundcloud: HashMap::new(),
            yandex: [("yandex:10".into(), 350), ("yandex:20".into(), 180)].into(),
        };
        let order2: Vec<_> = compute_liked_order_with_dates(&tracks, "", LikedSort::Default, false, [true; 3], &yt_ya_only)
            .into_iter().map(|i| tracks[i].track.id.as_str()).collect();
        assert_eq!(order2, ["yandex:10", "yt0", "yandex:20", "yt1", "yt2", "sc:1", "yandex:30"]);
    }

    #[test]
    fn electron_dates_apply_to_an_already_loaded_youtube_snapshot() {
        let mut state = EntityState::default();
        state.set_liked_source_availability(true, false);
        let request = state.open_liked_songs().unwrap();
        let yt = ["ytliked0001", "ytliked0002"];
        let tracks = yt.map(|id| entity_track(id, "Online metadata", "Artist", None)).to_vec();
        let snapshot = Arc::new(playlist_page("LM", "Liked", tracks, None, 2));
        assert!(state.finish(Response::liked(request.identity(), Ok(Arc::clone(&snapshot)))));
        let mut soundcloud = crate::sc_likes::LikedTrack {
            urn: "soundcloud:tracks:1".into(), row: entity_track("sc:1", "Dated", "Artist", None),
            liked_at_ms: Some(200), aliases: Vec::new(),
        };
        state.set_soundcloud_likes(Some(std::slice::from_ref(&soundcloud)));
        assert_eq!(state.current_liked_rows().next().unwrap().track.id, "sc:1");

        state.set_electron_youtube_likes(yt.into_iter().zip([300, 100]).map(|(id, date)| catalog::ElectronSyncLikedTrack {
            id: id.into(), youtube_liked: true, liked_at_ms: Some(date), title: "Imported metadata".into(), ..Default::default()
        }).collect());
        let ids = |state: &EntityState| state.current_liked_rows().map(|row| row.track.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&state), [yt[0], "sc:1", yt[1]]);
        assert_eq!(state.current_liked_rows().next().unwrap().track.title, "Online metadata");

        state.remember_youtube_liked_snapshot(snapshot, true);
        assert_eq!(ids(&state), [yt[0], "sc:1", yt[1]]);
        soundcloud.liked_at_ms = Some(350);
        state.set_soundcloud_likes(Some(&[soundcloud]));
        assert_eq!(ids(&state), ["sc:1", yt[0], yt[1]]);
    }

    #[test]
    fn new_youtube_likes_keep_dates_during_electron_import_and_lose_them_on_unlike() {
        let mut state = EntityState::default();
        let old = "ytliked0001";
        let new = "ytliked0002";
        let imported = |id: &str, liked_at_ms| catalog::ElectronSyncLikedTrack {
            id: id.into(), youtube_liked: true, liked_at_ms, title: id.into(), ..Default::default()
        };
        state.set_electron_youtube_likes(vec![imported(old, None)]);
        assert!(state.youtube_liked_dates().is_empty());

        state.open_liked_songs().unwrap();
        state.set_liked_source_availability(true, false);
        state.set_soundcloud_likes(Some(&[crate::sc_likes::LikedTrack {
            urn: "soundcloud:tracks:1".into(), row: entity_track("sc:1", "Dated", "Artist", None),
            liked_at_ms: Some(200), aliases: Vec::new(),
        }]));
        let ids = |state: &EntityState| state.current_liked_rows().map(|row| row.track.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&state), ["sc:1", old]);
        state.record_confirmed_youtube_rating(new.into(), catalog::LikeStatus::Like,
            Some(entity_track(new, "New", "Artist", None)), Some(300));
        assert_eq!(ids(&state), [new, "sc:1", old]);

        state.set_electron_youtube_likes(vec![imported(new, None), imported(old, None)]);
        assert_eq!(state.youtube_liked_dates().get(new), Some(&300));
        assert_eq!(ids(&state), [new, "sc:1", old]);
        state.merge_youtube_liked_dates([(old.into(), 250)]);
        assert_eq!(ids(&state), [new, old, "sc:1"]);

        state.record_confirmed_youtube_rating(new.into(), catalog::LikeStatus::Indifferent, None, None);
        state.merge_youtube_liked_dates([(new.into(), 300)]);
        assert_eq!(state.youtube_liked_dates().get(new), None);
        assert_eq!(ids(&state), [old, "sc:1"]);
    }

    #[test]
    fn dated_soundcloud_likes_go_before_undated_youtube_and_hide_when_disabled() {
        let mut state = EntityState::default();
        let req = state.open_liked_songs().unwrap();
        let tracks = vec![entity_track("yt1", "YT Track", "A", None)];
        assert!(state.finish(Response {
            identity: req.identity(),
            result: Ok(ResponseData::LikedSongs(Arc::new(playlist_page("LM", "Liked", tracks, None, 0)))),
        }));
        let dated = crate::sc_likes::LikedTrack {
            urn: "soundcloud:tracks:1".into(),
            row: entity_track("sc:1", "Dated", "B", None),
            liked_at_ms: Some(50),
            aliases: Vec::new(),
        };
        let undated = crate::sc_likes::LikedTrack {
            urn: "soundcloud:tracks:2".into(),
            row: entity_track("sc:2", "Undated", "B", None),
            liked_at_ms: None,
            aliases: Vec::new(),
        };
        state.set_liked_source_availability(true, false);
        state.set_soundcloud_likes(Some(&[undated, dated]));
        let listed = (0..3).map(|i| state.track(TrackList::LikedSongs, i).unwrap().id.as_str()).collect::<Vec<_>>();
        assert_eq!(listed, ["sc:1", "yt1", "sc:2"]);

        state.toggle_liked_source(LikedSource::YouTube);
        state.set_liked_source_availability(false, false);
        state.set_soundcloud_likes(None);
        assert_eq!(state.track(TrackList::LikedSongs, 0).unwrap().id, "yt1");
    }

    #[test]
    fn reconnecting_youtube_clears_only_the_offline_error_on_open_likes() {
        let mut state = EntityState::default();
        let request = state.open_liked_songs().unwrap();
        let offline = crate::YOUTUBE_LIKES_DISCONNECTED;
        assert!(state.finish(Response::liked(request.identity(), Err(offline.into()))));
        assert_eq!(state.views[0].error.as_deref(), Some(offline));
        let tracks = vec![entity_track("yt1", "YT Track", "Artist", None)];
        let snapshot = Arc::new(playlist_page("LM", "Liked", tracks, None, 0));
        state.remember_youtube_liked_snapshot(Arc::clone(&snapshot), false);
        assert_eq!(state.views[0].error.as_deref(), Some(offline));
        state.remember_youtube_liked_snapshot(Arc::clone(&snapshot), true);
        assert!(state.views[0].error.is_none());
        assert_eq!(state.track(TrackList::LikedSongs, 0).unwrap().id, "yt1");
        state.views[0].error = Some("Other error".into());
        state.remember_youtube_liked_snapshot(snapshot, true);
        assert_eq!(state.views[0].error.as_deref(), Some("Other error"));
    }

    #[test]
    fn soundcloud_liked_page_survives_youtube_authentication_error() {
        let mut state = EntityState::default();
        let request = state.open_liked_songs().unwrap();
        state.set_liked_source_availability(true, false);
        state.set_soundcloud_likes(None);
        assert!(state.finish(Response::error(request.identity(), "YouTube authorization required".into())));
        let model = state.model().unwrap();
        assert!(matches!(model.page, Some(Page::LikedSongs(_))));
        assert!(model.status.error.is_none());

        let cached = crate::sc_likes::LikedTrack {
            urn: "soundcloud:tracks:1".into(),
            row: entity_track("sc:1", "Cached SoundCloud track", "Artist", None),
            liked_at_ms: Some(50),
            aliases: Vec::new(),
        };
        state.set_soundcloud_likes(Some(&[cached]));
        assert_eq!(state.track(TrackList::LikedSongs, 0).unwrap().id, "sc:1");
    }

    #[test]
    fn liked_collection_counts_only_enabled_sources() {
        let mut tracks = vec![entity_track("yt1", "YT Track", "Artist", None)];
        tracks.extend((1..=61).map(|id| entity_track(&format!("sc:{id}"), "SC Track", "Artist", None)));
        let mut page = playlist_page("LM", "Liked", tracks, None, 12);
        page.track_count = Some(4522);
        assert_eq!(liked_collection_counts(&page, [false, true, false], [true; 3]), (61, 0));
        assert_eq!(liked_collection_counts(&page, [true, true, false], [true; 3]), (4583, 12));
        assert_eq!(liked_collection_counts(&page, [true, true, false], [true, false, false]), (4522, 12));
        page.track_count = None;
        assert_eq!(liked_collection_counts(&page, [true, true, false], [true; 3]), (62, 12));
    }

    #[test]
    fn scroll_quantizes_to_track_row_and_skips_unchanged() {
        let mut state = EntityState::default();
        let _ = state.open_playlist("PLfixture".into(), "fixture".into()).unwrap();

        state.handle(crate::entity_view::Message::Scroll { route: state.route().unwrap(), offset: 12.5, height: 600.0 });
        assert_eq!(state.views[0].viewport.offset, 0.0);
        assert_eq!(state.views[0].viewport.height, 600.0);

        state.handle(crate::entity_view::Message::Scroll { route: state.route().unwrap(), offset: 49.9, height: 600.4 });
        assert_eq!(state.views[0].viewport.offset, 0.0);
        assert_eq!(state.views[0].viewport.height, 600.0);

        state.handle(crate::entity_view::Message::Scroll { route: state.route().unwrap(), offset: 50.0, height: 600.0 });
        assert_eq!(state.views[0].viewport.offset, TRACK_ROW);

        state.handle(crate::entity_view::Message::Scroll { route: state.route().unwrap(), offset: 137.0, height: 640.0 });
        assert_eq!(state.views[0].viewport.offset, TRACK_ROW * 2.0);
        assert_eq!(state.views[0].viewport.height, 640.0);
    }

    #[test]
    fn back_restores_artist_sub_row_offset_and_ignores_outgoing_route() {
        let mut state = EntityState::default();
        load_artist_with_songs(&mut state, "UC-first", Vec::new());
        let first = state.route().unwrap();
        state.handle(crate::entity_view::Message::Scroll { route: first, offset: 34.0, height: 600.0 });
        assert_eq!(state.views[0].viewport.offset, 0.0);
        assert_eq!(state.scroll_target().unwrap().1, 34.0);
        load_artist_with_songs(&mut state, "UC-second", Vec::new());
        let second = state.route().unwrap();
        let second_scroll_id = state.scroll_target().unwrap().0;
        assert!(state.back());
        state.handle(crate::entity_view::Message::Scroll { route: second, offset: 0.0, height: 600.0 });
        let (scroll_id, offset) = state.scroll_target().unwrap();
        assert_ne!(scroll_id, second_scroll_id);
        assert_eq!(offset, 34.0);
        assert!(state.protects_scroll_on_back());
        state.handle(crate::entity_view::Message::Scroll { route: first, offset: 0.0, height: 600.0 });
        assert_eq!(state.scroll_target().unwrap().1, 0.0);
        assert!(!state.protects_scroll_on_back());
    }

    #[test]
    fn liked_hero_preserves_smooth_sub_row_offsets() {
        let mut state = EntityState::default();
        state.open_liked_songs().unwrap();
        for offset in [12.5, 49.9, 185.75, 186.0, 0.0] {
            state.handle(crate::entity_view::Message::Scroll { route: state.route().unwrap(), offset, height: 600.0 });
            assert_eq!(state.views[0].viewport.offset, offset);
        }
    }

    #[test]
    fn liked_scroll_restores_the_exact_offset_and_filter_clears_it() {
        let mut state = EntityState::default();
        let _ = state.open_liked_songs();
        let route = state.route().unwrap();
        state.handle(crate::entity_view::Message::Scroll { route, offset: 437.5, height: 600.0 });
        assert_eq!(state.scroll_target().unwrap().1, 437.5);
        state.set_liked_filter("fixture".to_owned());
        assert_eq!(state.scroll_target().unwrap().1, 0.0);
    }

    #[test]
    fn album_scroll_keeps_sub_row_offsets_and_returns_to_zero() {
        let mut state = EntityState::default();
        let _ = state.open_album("fixture".to_owned());
        for offset in [12.5, 49.9, 0.0] {
            state.handle(crate::entity_view::Message::Scroll { route: state.route().unwrap(), offset, height: 600.0 });
            assert_eq!(state.views[0].viewport.offset, offset);
        }
    }
}

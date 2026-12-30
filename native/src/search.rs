use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use crate::catalog::{Album, Artist, CatalogCall, Playlist, SearchFilter, SearchPage, SearchResult, SearchResults, SoundCloudSearchEntity, SoundCloudSearchExtra, SoundCloudSearchTrack, Track, CANCELLED};

pub const PAGE_SIZE: usize = 20;
const SOUNDCLOUD_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const SOUNDCLOUD_CACHE_SIZE: usize = 64;

struct CachedSoundCloud<T> {
    query: String,
    value: T,
    fetched_at: Instant,
}

fn cached_soundcloud<T: Clone>(cache: &mut VecDeque<CachedSoundCloud<T>>, query: &str, now: Instant) -> Option<T> {
    cache.retain(|entry| now.saturating_duration_since(entry.fetched_at) < SOUNDCLOUD_CACHE_TTL);
    cache.iter().find(|entry| entry.query == query).map(|entry| entry.value.clone())
}

fn cache_soundcloud<T>(cache: &mut VecDeque<CachedSoundCloud<T>>, query: &str, value: T, now: Instant) {
    if cache.len() == SOUNDCLOUD_CACHE_SIZE { cache.pop_front(); }
    cache.push_back(CachedSoundCloud { query: query.to_owned(), value, fetched_at: now });
}

pub enum SearchTrack<'a> {
    YouTube(&'a Track),
    SoundCloud(&'a SoundCloudSearchTrack),
}

fn mixed_track<'a>(youtube: &'a [Track], soundcloud: &'a [SoundCloudSearchTrack], index: usize) -> Option<SearchTrack<'a>> {
    // После полных троек оставшиеся результаты идут в порядке каждого источника.
    let pairs = (youtube.len() / 2).min(soundcloud.len());
    if index < pairs * 3 {
        return match index % 3 {
            2 => soundcloud.get(index / 3).map(SearchTrack::SoundCloud),
            offset => youtube.get(index / 3 * 2 + offset).map(SearchTrack::YouTube),
        };
    }
    let tail = index - pairs * 3;
    let remaining_youtube = youtube.len() - pairs * 2;
    if tail < remaining_youtube {
        youtube.get(pairs * 2 + tail).map(SearchTrack::YouTube)
    } else {
        soundcloud.get(pairs + tail - remaining_youtube).map(SearchTrack::SoundCloud)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tab { All, Songs, Videos, Artists, Albums, Playlists }

impl Tab {
    pub const TABS: [Self; 6] = [Self::All, Self::Songs, Self::Videos, Self::Artists, Self::Albums, Self::Playlists];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All", Self::Songs => "Songs", Self::Videos => "Videos",
            Self::Artists => "Artists", Self::Albums => "Albums", Self::Playlists => "Playlists",
        }
    }

    pub fn filter(self) -> Option<SearchFilter> {
        match self {
            Self::All => None,
            Self::Songs => Some(SearchFilter::Songs),
            Self::Videos => Some(SearchFilter::Videos),
            Self::Artists => Some(SearchFilter::Artists),
            Self::Albums => Some(SearchFilter::Albums),
            Self::Playlists => Some(SearchFilter::Playlists),
        }
    }

    fn index(self) -> usize {
        match self { Self::Songs => 0, Self::Videos => 1, Self::Artists => 2, Self::Albums => 3, Self::Playlists => 4, Self::All => 0 }
    }
}

pub struct PageState {
    pub data: Option<SearchPage>,
    pub offset: usize,
    pub has_more: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub cancelled: bool,
    request: Option<u64>,
    call: Option<CatalogCall>,
}

impl Default for PageState {
    fn default() -> Self {
        Self { data: None, offset: 0, has_more: true, loading: false, error: None, cancelled: false, request: None, call: None }
    }
}

impl PageState {
    pub fn len(&self) -> usize {
        match &self.data {
            Some(SearchPage::Songs(items) | SearchPage::Videos(items)) => items.len(),
            Some(SearchPage::Artists(items)) => items.len(),
            Some(SearchPage::Albums(items)) => items.len(),
            Some(SearchPage::Playlists(items)) => items.len(),
            None => 0,
        }
    }

    pub fn is_empty(&self) -> bool { self.len() == 0 }

    fn tracks(&self) -> &[Track] {
        match &self.data { Some(SearchPage::Songs(items) | SearchPage::Videos(items)) => items, _ => &[] }
    }

    fn artists(&self) -> &[Artist] {
        match &self.data { Some(SearchPage::Artists(items)) => items, _ => &[] }
    }

    fn albums(&self) -> &[Album] {
        match &self.data { Some(SearchPage::Albums(items)) => items, _ => &[] }
    }

    fn playlists(&self) -> &[Playlist] {
        match &self.data { Some(SearchPage::Playlists(items)) => items, _ => &[] }
    }
}

pub struct SearchState {
    pub query: String,
    pub submitted: String,
    pub results: SearchResults,
    pub tab: Tab,
    pub searched: bool,
    pub searching: bool,
    pub search_error: Option<String>,
    pub cancelled: bool,
    pub soundcloud_loading: bool,
    pub soundcloud_only: bool,
    pub soundcloud_error: bool,
    pub soundcloud_extra: SoundCloudSearchExtra,
    pub suggestions: Vec<String>,
    pub suggestions_loading: bool,
    pub suggestions_error: Option<String>,
    pub scroll: f32,
    pages: [PageState; 5],
    archive: HashMap<u64, SearchSnapshot>,
    paused: PausedSearch,
    next_id: u64,
    search_request: Option<u64>,
    search_call: Option<CatalogCall>,
    soundcloud_request: Option<(u64, CatalogCall)>,
    soundcloud_cache: VecDeque<CachedSoundCloud<Vec<SoundCloudSearchTrack>>>,
    soundcloud_extra_request: Option<(u64, CatalogCall)>,
    soundcloud_extra_cache: VecDeque<CachedSoundCloud<SoundCloudSearchExtra>>,
    suggestion_request: Option<u64>,
    suggestion_call: Option<CatalogCall>,
}

struct SearchSnapshot {
    searched: bool,
    submitted: String,
    results: SearchResults,
    tab: Tab,
    search_error: Option<String>,
    cancelled: bool,
    soundcloud_only: bool,
    soundcloud_error: bool,
    soundcloud_extra: SoundCloudSearchExtra,
    scroll: f32,
    pages: [PageState; 5],
    paused: PausedSearch,
}

#[derive(Default)]
pub struct PausedSearch {
    pub youtube: bool,
    pub soundcloud: bool,
    pub extra: bool,
    pub pages: Vec<Tab>,
}

impl Default for SearchState {
    fn default() -> Self {
        Self {
            query: String::new(), submitted: String::new(), results: SearchResults::default(), tab: Tab::All,
            searched: false, searching: false, search_error: None, cancelled: false,
            soundcloud_loading: false, soundcloud_only: false, soundcloud_error: false,
            soundcloud_extra: SoundCloudSearchExtra::default(),
            suggestions: Vec::new(), suggestions_loading: false, suggestions_error: None, scroll: 0.0,
            pages: std::array::from_fn(|_| PageState::default()), next_id: 1,
            archive: HashMap::new(),
            paused: PausedSearch::default(),
            search_request: None, search_call: None, soundcloud_request: None, suggestion_request: None, suggestion_call: None,
            soundcloud_cache: VecDeque::new(),
            soundcloud_extra_request: None, soundcloud_extra_cache: VecDeque::new(),
        }
    }
}

impl SearchState {
    pub fn link_provider(&self) -> Option<&'static str> {
        if self.soundcloud_only { return Some("SoundCloud"); }
        crate::catalog::youtube_video_link(&self.submitted).map(|_| "YouTube")
    }

    pub fn needs_new_instance(&self) -> bool {
        let query = self.query.trim();
        !query.is_empty() && query != self.submitted
    }

    pub fn archive(&mut self, instance: u64) {
        if !self.searched {
            return;
        }
        let snapshot = self.take_snapshot();
        self.archive.insert(instance, snapshot);
    }

    fn take_snapshot(&mut self) -> SearchSnapshot {
        let soundcloud_error = self.soundcloud_error;
        self.pause();
        self.suggestions.clear();
        self.suggestions_error = None;
        SearchSnapshot {
            searched: std::mem::take(&mut self.searched),
            submitted: std::mem::take(&mut self.submitted),
            results: std::mem::take(&mut self.results),
            tab: std::mem::replace(&mut self.tab, Tab::All),
            search_error: self.search_error.take(),
            cancelled: std::mem::take(&mut self.cancelled),
            soundcloud_only: std::mem::take(&mut self.soundcloud_only),
            soundcloud_error,
            soundcloud_extra: std::mem::take(&mut self.soundcloud_extra),
            scroll: std::mem::take(&mut self.scroll),
            pages: std::mem::take(&mut self.pages),
            paused: std::mem::take(&mut self.paused),
        }
    }

    pub fn restore(&mut self, instance: u64) -> bool {
        let Some(snapshot) = self.archive.remove(&instance) else {
            return false;
        };
        self.cancel_requests();
        self.apply_snapshot(snapshot);
        true
    }

    pub fn take_outgoing(&mut self, restore_instance: u64) -> Option<Box<Self>> {
        if !self.archive.contains_key(&restore_instance) {
            return None;
        }
        Some(self.take_visible())
    }

    pub fn take_visible(&mut self) -> Box<Self> {
        let snapshot = self.take_snapshot();
        let mut outgoing = Box::new(Self::default());
        outgoing.apply_snapshot(snapshot);
        outgoing
    }

    fn apply_snapshot(&mut self, snapshot: SearchSnapshot) {
        self.query.clone_from(&snapshot.submitted);
        self.submitted = snapshot.submitted;
        self.results = snapshot.results;
        self.tab = snapshot.tab;
        self.searched = snapshot.searched;
        self.search_error = snapshot.search_error;
        self.cancelled = snapshot.cancelled;
        self.soundcloud_only = snapshot.soundcloud_only;
        self.soundcloud_error = snapshot.soundcloud_error;
        self.soundcloud_extra = snapshot.soundcloud_extra;
        self.scroll = snapshot.scroll;
        self.pages = snapshot.pages;
        self.paused = snapshot.paused;
        self.suggestions.clear();
        self.suggestions_error = None;
    }

    pub fn prune(&mut self, instances: &[u64]) {
        let retained: HashSet<_> = instances.iter().copied().collect();
        self.archive.retain(|instance, _| retained.contains(instance));
    }

    pub fn reset_account(&mut self) {
        let next_id = self.next_id;
        *self = Self::default();
        self.next_id = next_id;
    }

    fn id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn page(&self, tab: Tab) -> &PageState { &self.pages[tab.index()] }
    fn page_mut(&mut self, tab: Tab) -> &mut PageState { &mut self.pages[tab.index()] }

    fn youtube_tracks(&self) -> &[Track] {
        match self.tab {
            Tab::All => &self.results.tracks[..self.results.tracks.len().min(5)],
            Tab::Songs | Tab::Videos => self.page(self.tab).tracks(),
            _ => &[],
        }
    }

    fn soundcloud_tracks(&self) -> &[SoundCloudSearchTrack] {
        match self.tab {
            Tab::All | Tab::Songs => &self.results.soundcloud,
            _ => &[],
        }
    }

    pub fn visible_track_count(&self) -> usize {
        self.youtube_tracks().len() + self.soundcloud_tracks().len()
    }

    pub fn visible_track(&self, index: usize) -> Option<SearchTrack<'_>> {
        mixed_track(self.youtube_tracks(), self.soundcloud_tracks(), index)
    }

    pub fn playback_list(
        &self, selected: usize, id: &str, playable: impl Fn(&Track) -> bool,
    ) -> Option<(Vec<Track>, usize)> {
        let mut tracks = Vec::with_capacity(self.visible_track_count());
        let mut start = None;
        for i in 0..self.visible_track_count() {
            let track = match self.visible_track(i)? {
                SearchTrack::YouTube(track) => track.clone(),
                SearchTrack::SoundCloud(track) => track.to_track(),
            };
            if !playable(&track) { continue; }
            // Ответ второго источника мог сдвинуть выбранную строку между нажатием и отпусканием.
            if track.id == id && (start.is_none() || i == selected) {
                start = Some(tracks.len());
            }
            tracks.push(track);
        }
        Some((tracks, start?))
    }

    pub fn visible_artists(&self) -> &[Artist] { self.page(self.tab).artists() }
    pub fn visible_albums(&self) -> &[Album] { self.page(self.tab).albums() }
    pub fn visible_playlists(&self) -> &[Playlist] { self.page(self.tab).playlists() }
    pub fn visible_soundcloud_entities(&self) -> &[SoundCloudSearchEntity] {
        match self.tab {
            Tab::Artists => &self.soundcloud_extra.artists,
            Tab::Albums => &self.soundcloud_extra.albums,
            _ => &[],
        }
    }

    pub fn soundcloud_entities_loading(&self) -> bool {
        self.soundcloud_extra_request.is_some()
            && matches!(self.tab, Tab::All | Tab::Artists | Tab::Albums)
    }

    pub fn top_track(&self) -> Option<&Track> {
        match self.results.top.as_ref() { Some(SearchResult::Song(track) | SearchResult::Video(track)) => Some(track), _ => None }
    }

    pub fn has_results(&self) -> bool {
        self.results.top.is_some() || !self.results.tracks.is_empty() || !self.results.artists.is_empty()
            || !self.results.albums.is_empty() || !self.results.playlists.is_empty()
            || !self.results.soundcloud.is_empty()
            || !self.soundcloud_extra.artists.is_empty() || !self.soundcloud_extra.albums.is_empty()
    }

    pub fn is_loading(&self) -> bool {
        self.searching || self.soundcloud_loading || self.soundcloud_entities_loading() || self.pages.iter().any(|page| page.loading)
    }

    pub fn cancel_soundcloud(&mut self) {
        if let Some((_, call)) = self.soundcloud_request.take() { call.cancel(); }
        if let Some((_, call)) = self.soundcloud_extra_request.take() { call.cancel(); }
        self.soundcloud_loading = false;
        self.soundcloud_error = false;
    }

    pub fn clear_response_cache(&mut self) {
        self.soundcloud_cache = VecDeque::new();
        self.soundcloud_extra_cache = VecDeque::new();
    }

    pub fn clear_soundcloud(&mut self) {
        self.cancel_soundcloud();
        self.results.soundcloud.clear();
        self.soundcloud_extra = SoundCloudSearchExtra::default();
        self.clear_response_cache();
        self.paused.soundcloud = false;
        self.paused.extra = false;
        self.archive.retain(|_, snapshot| {
            snapshot.results.soundcloud.clear();
            snapshot.soundcloud_extra = SoundCloudSearchExtra::default();
            snapshot.soundcloud_error = false;
            snapshot.paused.soundcloud = false;
            snapshot.paused.extra = false;
            !snapshot.soundcloud_only
        });
    }

    fn cancel_suggestions(&mut self) {
        if let Some(call) = self.suggestion_call.take() { call.cancel(); }
        self.suggestion_request = None;
        self.suggestions_loading = false;
    }

    fn cancel_requests(&mut self) {
        if let Some(call) = self.search_call.take() { call.cancel(); }
        self.search_request = None;
        self.searching = false;
        self.cancel_soundcloud();
        for page in &mut self.pages {
            if let Some(call) = page.call.take() { call.cancel(); }
            page.request = None;
            page.loading = false;
        }
        self.cancel_suggestions();
    }

    pub fn cancel(&mut self) {
        self.paused = PausedSearch::default();
        self.cancelled |= self.searching || self.soundcloud_loading;
        for page in &mut self.pages { page.cancelled |= page.loading; }
        self.cancel_requests();
    }

    pub fn pause(&mut self) {
        self.paused.youtube |= self.search_request.is_some();
        self.paused.soundcloud |= self.soundcloud_request.is_some();
        self.paused.extra |= self.soundcloud_extra_request.is_some();
        for tab in Tab::TABS.into_iter().skip(1) {
            if self.page(tab).loading && !self.paused.pages.contains(&tab) {
                self.paused.pages.push(tab);
            }
        }
        let soundcloud_error = self.soundcloud_error;
        self.cancel_requests();
        self.soundcloud_error = soundcloud_error;
    }

    pub fn take_paused(&mut self) -> PausedSearch {
        std::mem::take(&mut self.paused)
    }

    pub fn resume_root(&mut self, youtube: bool) -> (u64, Option<CatalogCall>) {
        let id = self.id();
        let call = youtube.then(|| {
            let call = CatalogCall::new();
            self.search_request = Some(id);
            self.search_call = Some(call.clone());
            self.searching = true;
            call
        });
        (id, call)
    }

    pub fn begin_search(&mut self) -> Option<(u64, String, CatalogCall)> {
        let query = self.query.trim().to_owned();
        if query.is_empty() { return None; }
        self.paused = PausedSearch::default();
        self.cancel_requests();
        let id = self.id();
        let call = CatalogCall::new();
        self.submitted = query.clone();
        self.results = SearchResults::default();
        self.soundcloud_extra = SoundCloudSearchExtra::default();
        self.pages = std::array::from_fn(|_| PageState::default());
        self.tab = Tab::All;
        self.searched = true;
        self.searching = true;
        self.search_error = None;
        self.soundcloud_only = false;
        self.soundcloud_error = false;
        self.cancelled = false;
        self.suggestions.clear();
        self.suggestions_error = None;
        self.scroll = 0.0;
        self.search_request = Some(id);
        self.search_call = Some(call.clone());
        Some((id, query, call))
    }

    pub fn finish_search(&mut self, id: u64, result: Result<SearchResults, String>) -> bool {
        if self.search_request != Some(id) { return false; }
        self.search_request = None;
        self.search_call = None;
        self.searching = false;
        match result {
            Ok(mut results) => {
                results.soundcloud = std::mem::take(&mut self.results.soundcloud);
                self.results = results;
                self.cancelled = false;
            }
            Err(error) if error == CANCELLED => self.cancelled = true,
            Err(error) => { self.search_error = Some(error); self.cancelled = false; }
        }
        true
    }

    pub fn begin_soundcloud(&mut self, id: u64, direct_url: Option<&str>, enabled: bool, now: Instant) -> Option<CatalogCall> {
        self.cancel_soundcloud();
        if let Some(url) = direct_url {
            self.search_request = None;
            self.search_call = None;
            self.searching = false;
            self.soundcloud_only = true;
            if self.results.soundcloud.is_empty() {
                self.results.soundcloud.push(SoundCloudSearchTrack {
                    url: url.to_owned(),
                    title: "SoundCloud".to_owned(),
                    artist: String::new(),
                    duration: None,
                    artwork: None,
                });
            }
        }
        if !enabled { return None; }
        if direct_url.is_none() {
            if let Some(tracks) = cached_soundcloud(&mut self.soundcloud_cache, &self.submitted, now) {
                self.results.soundcloud = tracks;
                return None;
            }
        }
        let call = CatalogCall::new();
        self.soundcloud_request = Some((id, call.clone()));
        self.soundcloud_loading = true;
        Some(call)
    }

    pub fn finish_soundcloud(&mut self, id: u64, result: Result<Vec<SoundCloudSearchTrack>, String>, now: Instant) -> bool {
        if !self.soundcloud_request.as_ref().is_some_and(|(active, _)| *active == id) { return false; }
        self.soundcloud_request = None;
        self.soundcloud_loading = false;
        match result {
            Ok(tracks) => {
                if !self.soundcloud_only {
                    cache_soundcloud(&mut self.soundcloud_cache, &self.submitted, tracks.clone(), now);
                }
                self.results.soundcloud = tracks;
            }
            Err(error) if error == CANCELLED => {}
            Err(_) => self.soundcloud_error = true,
        }
        true
    }

    pub fn begin_soundcloud_extra(&mut self, id: u64, now: Instant) -> Option<CatalogCall> {
        if self.soundcloud_only { return None; }
        if let Some(extra) = cached_soundcloud(&mut self.soundcloud_extra_cache, &self.submitted, now) {
            self.soundcloud_extra = extra;
            return None;
        }
        let call = CatalogCall::new();
        self.soundcloud_extra_request = Some((id, call.clone()));
        Some(call)
    }

    pub fn finish_soundcloud_extra(&mut self, id: u64, result: Result<SoundCloudSearchExtra, String>, now: Instant) -> bool {
        if !self.soundcloud_extra_request.as_ref().is_some_and(|(active, _)| *active == id) { return false; }
        self.soundcloud_extra_request = None;
        if let Ok(extra) = result {
            cache_soundcloud(&mut self.soundcloud_extra_cache, &self.submitted, extra.clone(), now);
            self.soundcloud_extra = extra;
        }
        true
    }

    pub fn clear_suggestions(&mut self) {
        self.cancel_suggestions();
        self.suggestions.clear();
        self.suggestions_error = None;
    }

    pub fn begin_suggestions(&mut self) -> Option<(u64, String, CatalogCall)> {
        let query = self.query.trim().to_owned();
        if query.chars().count() < 2 {
            self.clear_suggestions();
            return None;
        }
        // Как в TitleBar, оставляем прошлые варианты на месте, пока ждем следующий ответ.
        self.cancel_suggestions();
        self.suggestions_error = None;
        let id = self.id();
        let call = CatalogCall::new();
        self.suggestions_loading = true;
        self.suggestion_request = Some(id);
        self.suggestion_call = Some(call.clone());
        Some((id, query, call))
    }

    pub fn finish_suggestions(&mut self, id: u64, result: Result<Vec<String>, String>) -> bool {
        if self.suggestion_request != Some(id) { return false; }
        self.suggestion_request = None;
        self.suggestion_call = None;
        self.suggestions_loading = false;
        match result {
            Ok(suggestions) => self.suggestions = suggestions,
            Err(error) if error == CANCELLED => {}
            Err(error) => {
                self.suggestions.clear();
                self.suggestions_error = Some(error);
            }
        }
        true
    }

    pub fn select_tab(&mut self, tab: Tab) {
        if self.link_provider().is_some() { return; }
        self.tab = tab;
        self.scroll = 0.0;
    }

    pub fn begin_page(&mut self, tab: Tab) -> Option<(u64, String, usize, SearchFilter, CatalogCall)> {
        if self.link_provider().is_some() { return None; }
        let filter = tab.filter()?;
        if self.submitted.is_empty() { return None; }
        if self.page(tab).loading || (!self.page(tab).has_more && self.page(tab).data.is_some()) { return None; }
        let id = self.id();
        let query = self.submitted.clone();
        let page = self.page_mut(tab);
        let offset = page.offset;
        let call = CatalogCall::new();
        page.loading = true;
        page.error = None;
        page.cancelled = false;
        page.request = Some(id);
        page.call = Some(call.clone());
        Some((id, query, offset, filter, call))
    }

    pub fn finish_page(&mut self, id: u64, tab: Tab, result: Result<SearchPage, String>) -> bool {
        if tab == Tab::All || self.page(tab).request != Some(id) { return false; }
        let page = self.page_mut(tab);
        page.request = None;
        page.call = None;
        page.loading = false;
        match result {
            Ok(next) => {
                let count = next.len();
                if let Some(current) = &mut page.data { append(current, next); } else { page.data = Some(next); }
                page.offset += PAGE_SIZE;
                page.has_more = count >= PAGE_SIZE;
                page.cancelled = false;
            }
            Err(error) if error == CANCELLED => page.cancelled = true,
            Err(error) => { page.error = Some(error); page.cancelled = false; }
        }
        true
    }
}

impl Drop for SearchState {
    fn drop(&mut self) { self.cancel_requests(); }
}

fn append(current: &mut SearchPage, next: SearchPage) {
    macro_rules! extend {
        ($current:expr, $next:expr) => {
            for item in $next {
                if !$current.iter().any(|existing| existing.id == item.id) { $current.push(item); }
            }
        };
    }
    match (current, next) {
        (SearchPage::Songs(current), SearchPage::Songs(next)) => extend!(current, next),
        (SearchPage::Videos(current), SearchPage::Videos(next)) => extend!(current, next),
        (SearchPage::Artists(current), SearchPage::Artists(next)) => extend!(current, next),
        (SearchPage::Albums(current), SearchPage::Albums(next)) => extend!(current, next),
        (SearchPage::Playlists(current), SearchPage::Playlists(next)) => extend!(current, next),
        _ => {}
    }
}

trait PageLen { fn len(&self) -> usize; }
impl PageLen for SearchPage {
    fn len(&self) -> usize {
        match self {
            Self::Songs(items) | Self::Videos(items) => items.len(),
            Self::Artists(items) => items.len(),
            Self::Albums(items) => items.len(),
            Self::Playlists(items) => items.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn exact_video_keeps_one_result_view_during_lookup_and_retry() {
        let mut state = SearchState::default();
        state.query = "https://www.youtube.com/watch?v=454y-rYBkHM".to_owned();
        let (id, _, _) = state.begin_search().unwrap();
        assert_eq!(state.link_provider(), Some("YouTube"));
        state.select_tab(Tab::Videos);
        assert_eq!(state.tab, Tab::All);
        assert!(state.begin_page(Tab::Videos).is_none());
        assert!(state.finish_search(id, Err("offline".to_owned())));
        assert_eq!(state.search_error.as_deref(), Some("offline"));
        state.query = " обычный поиск ".to_owned();
        state.begin_search().unwrap();
        assert_eq!(state.link_provider(), None);
        state.select_tab(Tab::Songs);
        assert!(state.begin_page(Tab::Songs).is_some());
    }

    use super::{mixed_track, SearchState, SearchTrack, Tab, SOUNDCLOUD_CACHE_TTL};
    use crate::catalog::{SoundCloudSearchEntity, SoundCloudSearchExtra, SoundCloudSearchTrack, Track};
    use std::time::{Duration, Instant};

    #[test]
    fn suggestions_stay_visible_during_debounce_and_ignore_late_replies() {
        let mut state = SearchState::default();
        state.query = "ja".into();
        let (first, _, _) = state.begin_suggestions().unwrap();
        state.finish_suggestions(first, Ok(vec!["jazz".into()]));
        state.query.push('z');
        let (second, _, _) = state.begin_suggestions().unwrap();
        state.query.push('z');
        let (last, _, _) = state.begin_suggestions().unwrap();
        assert!(!state.finish_suggestions(second, Ok(vec!["stale".into()])));
        assert_eq!(state.suggestions, ["jazz"]);
        assert!(state.suggestions_loading);
        assert!(state.finish_suggestions(last, Ok(vec!["jazz radio".into()])));
        assert_eq!(state.suggestions, ["jazz radio"]);
        state.query = "j".into();
        assert!(state.begin_suggestions().is_none());
        assert!(state.suggestions.is_empty());
    }

    #[test]
    fn replacement_and_cancel_reject_late_search_replies() {
        let mut search = SearchState::default();
        search.query = "first".into();
        let (first, _, _) = search.begin_search().unwrap();
        search.query = "second".into();
        let (second, _, _) = search.begin_search().unwrap();
        assert!(!search.finish_search(first, Ok(Default::default())));
        assert!(search.searching);
        search.cancel();
        assert!(!search.finish_search(second, Ok(Default::default())));
        assert!(search.cancelled);
    }

    fn soundcloud_track() -> SoundCloudSearchTrack {
        SoundCloudSearchTrack {
            url: "https://soundcloud.com/fixture/track".into(),
            title: "Fixture".into(),
            artist: String::new(),
            duration: None,
            artwork: None,
        }
    }

    #[test]
    fn archive_moves_results_and_restores_the_selected_search_route() {
        let mut search = SearchState::default();
        search.query = "first".into();
        assert!(search.needs_new_instance());
        let (first, _, _) = search.begin_search().unwrap();
        search.results.soundcloud.push(soundcloud_track());
        let address = search.results.soundcloud.as_ptr();
        search.tab = Tab::Songs;
        search.scroll = 0.6;
        search.pages[Tab::Songs.index()].offset = 20;
        search.query = " first ".into();
        assert!(!search.needs_new_instance());
        search.query = "second".into();
        assert!(search.needs_new_instance());
        search.archive(10);
        assert_eq!(search.query, "second");
        let (second, _, _) = search.begin_search().unwrap();
        assert!(!search.finish_search(first, Ok(Default::default())));

        assert!(search.restore(10));
        assert!(!search.restore(10));
        assert!(!search.finish_search(second, Ok(Default::default())));
        assert_eq!(search.query, "first");
        assert_eq!(search.tab, Tab::Songs);
        assert_eq!(search.scroll, 0.6);
        assert_eq!(search.page(Tab::Songs).offset, 20);
        assert_eq!(search.results.soundcloud.as_ptr(), address);
    }

    #[test]
    fn pruning_and_account_reset_discard_saved_routes_and_reject_pending_responses() {
        let mut search = SearchState::default();
        search.query = "first".into();
        search.begin_search().unwrap();
        search.archive(1);
        search.query = "second".into();
        search.begin_search().unwrap();
        search.archive(2);
        search.prune(&[2]);
        assert!(!search.restore(1));
        assert!(search.restore(2));
        search.archive(2);

        search.query = "pending".into();
        let (pending, _, _) = search.begin_search().unwrap();
        search.reset_account();
        assert!(!search.restore(2));
        search.query = "new account".into();
        let (current, _, _) = search.begin_search().unwrap();
        assert!(current > pending);
        assert!(!search.finish_search(pending, Ok(Default::default())));
    }

    #[test]
    fn outgoing_snapshot_preserves_visible_results_without_taking_route_history() {
        let mut search = SearchState::default();
        search.query = "first".into();
        search.begin_search().unwrap();
        search.archive(1);
        search.query = "second".into();
        let (second, _, _) = search.begin_search().unwrap();
        let now = Instant::now();
        search.begin_soundcloud(second, None, true, now).unwrap();
        search.finish_soundcloud(second, Ok(vec![soundcloud_track()]), now);
        let address = search.results.soundcloud.as_ptr();

        assert!(search.take_outgoing(2).is_none());
        let outgoing = search.take_outgoing(1).unwrap();
        assert_eq!(outgoing.submitted, "second");
        assert_eq!(outgoing.results.soundcloud.as_ptr(), address);
        assert!(search.restore(1));
        assert_eq!(search.submitted, "first");
        assert!(!search.finish_search(second, Ok(Default::default())));
        search.query = "second".into();
        let (third, _, _) = search.begin_search().unwrap();
        assert!(third > second);
        assert!(search.begin_soundcloud(third, None, true, now).is_none());
    }

    #[test]
    fn archived_search_resumes_only_incomplete_requests_at_their_original_offset() {
        let mut search = SearchState::default();
        search.query = "fixture".into();
        let (old_root, _, _) = search.begin_search().unwrap();
        let now = Instant::now();
        search.begin_soundcloud(old_root, None, true, now).unwrap();
        search.begin_soundcloud_extra(old_root, now).unwrap();
        search.finish_soundcloud(old_root, Ok(vec![soundcloud_track()]), now);
        search.select_tab(Tab::Songs);
        search.scroll = 0.4;
        search.pages[Tab::Songs.index()].offset = 20;
        let (old_page, ..) = search.begin_page(Tab::Songs).unwrap();

        search.pause();
        search.archive(12);
        assert!(search.restore(12));
        let paused = search.take_paused();
        assert!(paused.youtube && paused.extra);
        assert!(!paused.soundcloud);
        assert_eq!(paused.pages, vec![Tab::Songs]);
        let (new_root, youtube) = search.resume_root(paused.youtube);
        assert!(youtube.is_some());
        assert!(search.begin_soundcloud_extra(new_root, now).is_some());
        let (new_page, _, offset, ..) = search.begin_page(Tab::Songs).unwrap();
        assert_eq!(offset, 20);
        assert!(new_root > old_root && new_page > old_page);
        assert_eq!(search.scroll, 0.4);
        assert!(!search.finish_search(old_root, Ok(Default::default())));
        assert!(!search.finish_page(old_page, Tab::Songs, Err("late".into())));
        assert_eq!(search.results.soundcloud.len(), 1);
    }

    #[test]
    fn missing_history_entry_can_keep_outgoing_search_without_leaking_it_into_target() {
        let mut search = SearchState::default();
        search.query = "live".into();
        search.begin_search().unwrap();
        search.tab = Tab::Artists;
        assert!(search.take_outgoing(99).is_none());
        let outgoing = search.take_visible();
        assert_eq!(outgoing.submitted, "live");
        assert_eq!(outgoing.tab, Tab::Artists);
        assert!(!search.restore(99));
        assert!(!search.searched);
        assert!(search.submitted.is_empty());
        assert!(!search.take_paused().youtube);
    }

    #[test]
    fn disabling_soundcloud_scrubs_mixed_archives_and_discards_direct_searches() {
        let mut search = SearchState::default();
        let now = Instant::now();
        search.query = "mixed".into();
        let (mixed, _, _) = search.begin_search().unwrap();
        search.begin_soundcloud(mixed, None, true, now).unwrap();
        assert!(search.finish_soundcloud(mixed, Ok(vec![soundcloud_track()]), now));
        search.archive(1);

        search.query = soundcloud_track().url;
        let (direct, url, _) = search.begin_search().unwrap();
        search.begin_soundcloud(direct, Some(&url), true, now).unwrap();
        search.archive(2);
        search.clear_soundcloud();
        assert!(!search.restore(2));
        assert!(search.restore(1));
        assert!(search.results.soundcloud.is_empty());
        assert!(search.soundcloud_cache.is_empty());
        assert!(!search.finish_soundcloud(direct, Ok(vec![soundcloud_track()]), now));
    }

    #[test]
    fn either_provider_can_finish_first_without_discarding_the_other() {
        let now = Instant::now();
        for soundcloud_first in [true, false] {
            let mut search = SearchState::default();
            search.query = "fixture".into();
            let (id, _, _) = search.begin_search().unwrap();
            assert!(search.begin_soundcloud(id, None, true, now).is_some());
            if soundcloud_first {
                assert!(search.finish_soundcloud(id, Ok(vec![soundcloud_track()]), now));
                assert!(search.searching);
                assert!(search.finish_search(id, Ok(Default::default())));
            } else {
                assert!(search.finish_search(id, Ok(Default::default())));
                assert!(search.soundcloud_loading);
                assert!(search.finish_soundcloud(id, Ok(vec![soundcloud_track()]), now));
            }
            assert!(!search.is_loading());
            assert_eq!(search.results.soundcloud.len(), 1);
        }
    }

    #[test]
    fn soundcloud_cancellation_and_timeout_keep_direct_fallback_scoped() {
        let now = Instant::now();
        let mut search = SearchState::default();
        search.query = "fixture".into();
        let (first, _, _) = search.begin_search().unwrap();
        assert!(search.begin_soundcloud(first, None, true, now).is_some());
        search.cancel_soundcloud();
        assert!(!search.finish_soundcloud(first, Ok(vec![soundcloud_track()]), now));
        assert!(search.finish_search(first, Ok(Default::default())));

        search.query = soundcloud_track().url;
        let (second, url, _) = search.begin_search().unwrap();
        assert!(search.begin_soundcloud(second, Some(&url), true, now).is_some());
        assert!(search.soundcloud_only);
        assert!(!search.searching);
        assert!(!search.finish_search(second, Ok(Default::default())));
        assert!(search.finish_soundcloud(second, Err("fixture timeout".into()), now));
        assert!(search.soundcloud_error);
        assert_eq!(search.results.soundcloud[0].url, url);

        search.query = "replacement".into();
        search.begin_search().unwrap();
        assert!(!search.soundcloud_only);
        assert!(search.results.soundcloud.is_empty());
        assert!(!search.finish_soundcloud(second, Ok(vec![soundcloud_track()]), now));
    }

    #[test]
    fn search_playback_preserves_the_visible_mix_and_exact_selection() {
        let mut search = SearchState::default();
        for id in ["one", "two", "three", "two", "five", "hidden"] {
            search.results.tracks.push(Track::from_saved_catalog(id.into(), String::new(), String::new()));
        }
        search.results.soundcloud.push(soundcloud_track());
        let (mixed, at) = search.playback_list(2, "three", |_| true).unwrap();
        assert_eq!(mixed.len(), 6);
        assert_eq!(mixed[2].id, soundcloud_track().url);
        assert_eq!(at, 3);
        let (without_sc, at) = search.playback_list(4, "two", |track| !track.id.starts_with("https://")).unwrap();
        assert_eq!(without_sc.len(), 5);
        assert_eq!(at, 3);
        assert!(search.playback_list(5, "hidden", |_| true).is_none());
        assert!(search.playback_list(2, &soundcloud_track().url, |_| false).is_none());
    }

    #[test]
    fn mixing_keeps_two_youtube_rows_to_one_soundcloud_and_handles_tails() {
        let youtube: Vec<_> = (0..5).map(|id| Track::from_saved_catalog(format!("yt{id}"), String::new(), String::new())).collect();
        let soundcloud: Vec<_> = (0..3).map(|id| SoundCloudSearchTrack {
            url: format!("sc{id}"), ..soundcloud_track()
        }).collect();
        let ids = |youtube: &[Track], soundcloud: &[SoundCloudSearchTrack]| {
            (0..youtube.len() + soundcloud.len()).map(|index| match mixed_track(youtube, soundcloud, index).unwrap() {
                SearchTrack::YouTube(track) => track.id.clone(),
                SearchTrack::SoundCloud(track) => track.url.clone(),
            }).collect::<Vec<_>>()
        };
        assert_eq!(ids(&youtube, &soundcloud), ["yt0", "yt1", "sc0", "yt2", "yt3", "sc1", "yt4", "sc2"]);
        assert_eq!(ids(&youtube, &soundcloud[..1]), ["yt0", "yt1", "sc0", "yt2", "yt3", "yt4"]);
        assert_eq!(ids(&[], &soundcloud), ["sc0", "sc1", "sc2"]);
        assert!(mixed_track(&youtube, &soundcloud, 8).is_none());
    }

    #[test]
    fn enabled_search_reuses_metadata_for_five_minutes_and_never_uses_cache_when_disabled() {
        let now = Instant::now();
        let mut search = SearchState::default();
        search.query = " fixture ".into();
        let (first, _, _) = search.begin_search().unwrap();
        assert!(search.begin_soundcloud(first, None, true, now).is_some());
        assert!(search.finish_soundcloud(first, Ok(vec![soundcloud_track()]), now));

        let (second, _, _) = search.begin_search().unwrap();
        assert!(search.begin_soundcloud(second, None, false, now).is_none());
        assert_eq!(search.visible_track_count(), 0);
        let (third, _, _) = search.begin_search().unwrap();
        assert!(search.begin_soundcloud(third, None, true, now + Duration::from_secs(299)).is_none());
        assert!(matches!(search.visible_track(0), Some(SearchTrack::SoundCloud(_))));
        search.select_tab(Tab::Videos);
        assert_eq!(search.visible_track_count(), 0);
        search.select_tab(Tab::Songs);
        assert_eq!(search.visible_track_count(), 1);
        let (fourth, _, _) = search.begin_search().unwrap();
        assert!(search.begin_soundcloud(fourth, None, true, now + SOUNDCLOUD_CACHE_TTL).is_some());
        assert_eq!(search.visible_track_count(), 0);
    }

    #[test]
    fn clearing_response_cache_preserves_current_search_and_archived_results() {
        let now = Instant::now();
        let mut search = SearchState::default();
        search.query = "fixture".into();
        let (first, _, _) = search.begin_search().unwrap();
        assert!(search.begin_soundcloud(first, None, true, now).is_some());
        assert!(search.begin_soundcloud_extra(first, now).is_some());
        assert!(search.finish_soundcloud(first, Ok(vec![soundcloud_track()]), now));
        assert!(search.finish_soundcloud_extra(first, Ok(SoundCloudSearchExtra::default()), now));
        search.select_tab(Tab::Songs);
        search.scroll = 64.0;
        search.archive(42);
        search.query = "draft".into();

        search.clear_response_cache();

        assert_eq!(search.query, "draft");
        assert!(search.restore(42));
        assert_eq!(search.submitted, "fixture");
        assert_eq!(search.tab, Tab::Songs);
        assert_eq!(search.scroll, 64.0);
        assert_eq!(search.visible_track_count(), 1);
        let (fresh, _, _) = search.begin_search().unwrap();
        assert!(search.begin_soundcloud(fresh, None, true, now).is_some());
        assert!(search.begin_soundcloud_extra(fresh, now).is_some());
    }

    #[test]
    fn soundcloud_extra_has_independent_request_tabs_cache_and_cancel() {
        let now = Instant::now();
        let mut search = SearchState::default();
        search.query = "fixture".into();
        let (id, _, _) = search.begin_search().unwrap();
        assert!(search.begin_soundcloud(id, None, true, now).is_some());
        assert!(search.begin_soundcloud_extra(id, now).is_some());
        let extra = SoundCloudSearchExtra {
            artists: vec![SoundCloudSearchEntity {
                url: "https://soundcloud.com/fixture".into(), title: "Fixture".into(), artist: None, artwork: None,
            }],
            albums: vec![],
        };
        assert!(search.finish_soundcloud_extra(id, Ok(extra.clone()), now));
        assert!(search.soundcloud_loading);
        search.select_tab(Tab::Artists);
        assert_eq!(search.visible_soundcloud_entities().len(), 1);
        search.select_tab(Tab::Albums);
        assert!(search.visible_soundcloud_entities().is_empty());
        search.cancel_soundcloud();
        assert!(!search.finish_soundcloud(id, Ok(vec![soundcloud_track()]), now));
        let (next, _, _) = search.begin_search().unwrap();
        assert!(search.begin_soundcloud_extra(next, now).is_none());
        assert_eq!(search.soundcloud_extra.artists.len(), 1);
        assert!(!search.finish_soundcloud_extra(id, Ok(extra), now));
    }
}

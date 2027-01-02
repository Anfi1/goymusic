#![cfg_attr(windows, windows_subsystem = "windows")]

mod album_blur;
mod anim;
mod appearance;
mod audio;
mod catalog;
mod direct_network;
mod deck_tooltip;
mod diag_log;
mod discovery_view;
mod entity_state;
mod entity_view;
mod electron_handoff;
mod electron_import;
mod release_check;
mod equalizer;
mod equalizer_view;
mod focus_button;
mod glyph;
mod history_store;
mod profile_writer;
mod home_view;
mod keyed;
mod pagination;
mod i18n;
mod liked_index;
mod liked_mirror;
mod library_db;
mod links;
mod browser;
mod cdp_login;
mod sc_auth;
mod sc_oauth;
mod sc_refresh;
mod sc_likes;
mod local_library;
mod sync_local_library;
mod lyrics_view;
#[cfg(windows)] mod media;
mod overrides;
mod pictures;
mod preferences;
mod playlist_changes;
mod progressive;
mod native_stream_store;
mod offline_start;
#[cfg(windows)]
mod protected_data;
mod stream_disk;
mod stream_expiry;
mod stream_scope;
mod qa_driver;
mod queue;
mod queue_gesture;
mod wheel_scroll;
mod runtime_deps;
mod sc_radio;
mod yandex_radio;
mod yandex_likes;
mod search;
mod seek;
mod stream_cache;
mod stream_resolve;
mod transport;
mod tray;
mod ui;
mod wave_curate;
mod yandex_collection;
#[cfg(windows)] mod windows;

use std::{
    collections::{hash_map::RandomState, HashMap, HashSet, VecDeque},
    hash::BuildHasher,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use iced::{
    event, keyboard, mouse,
    widget::{image::Handle, operation},
    window, Event, Point, Size, Subscription, Task, Theme,
};
use serde::{Deserialize, Serialize};
use appearance::{
    DeckDimming, InterfaceScale, Language, PlaybackTimeMode, SidebarStyle, TransitionSpeed,
    WindowMaterial,
};
use audio::dsp::BandType;
use catalog::{
    CatalogCall, EntityTrack, HomeItem, HomePage, LibraryTab, LikeStatus, LyricsData, Playlist,
    Track, UserInfo, WaveStation,
};
use discovery_view::{DiscoveryState, WaveSource};
use entity_state::EntityState;
use equalizer::{builtin_presets, flat_preset, EqualizerState};
use equalizer_view::Message as EqualizerMessage;
use history_store::{now_secs, HistoryEntry as StoredHistoryEntry, HistoryKey, HistoryRecord, HistoryStore};
use home_view::{HomeSource, HomeState};
use i18n::tr;
use liked_index::LikedIndex;
use overrides::{Availability as OverrideAvailability, LocalOverrides};
use preferences::{Preferences, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH};
use queue::{PlaybackQueue, QueueEntryId, Repeat};
use search::{SearchState, Tab};
use stream_cache::{ResolvedStream, StreamCache};
use transport::{Command, Event as Audio, Transport};
use tray::{TrayAction, TrayController, TrayLabels};

const ROW: f32 = 54.0;
// Рабочий набор помещается в LRU на 128 обложек, включая аватар, плейлисты и видимые полки.
const PICTURE_WORKING_SET: usize = 96;
const EQUALIZER_SAVE_DELAY: Duration = Duration::from_millis(250);
const ICON: &[u8] = include_bytes!("../../public/icon.png");
const USER_AVATAR_KEY: &str = "user-avatar";
const SECONDS_PER_DAY: u64 = 86_400;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SavedTrack {
    id: String,
    title: String,
    artist: String,
    local: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    artwork: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    album: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    artist_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    album_id: Option<String>,
}

#[derive(Default)]
struct QueueLinks {
    artists: HashMap<String, String>,
    albums: HashMap<String, String>,
}

struct TrackArtistCredits {
    names: Vec<Option<String>>,
    ids: Vec<Option<String>>,
}

const QUEUE_LINK_PRUNE_THRESHOLD: usize = 256;

fn prune_discarded_track_links<T>(links: &mut HashMap<String, T>, discarded: &HashSet<&str>) {
    if discarded.is_empty() || links.is_empty() { return; }
    let before = links.len();
    links.retain(|id, _| !discarded.contains(id.as_str()));
    if links.len() < before && links.capacity() >= QUEUE_LINK_PRUNE_THRESHOLD
        && links.len() < links.capacity() / 2
    {
        links.shrink_to_fit();
    }
}

fn protect_search_track_links(discarded: &mut HashSet<&str>, search: &SearchState) {
    let top = search.results.top.iter().filter_map(|row| match row {
        catalog::SearchResult::Song(track) | catalog::SearchResult::Video(track) => Some(track),
        _ => None,
    });
    let pages = [Tab::Songs, Tab::Videos].into_iter().filter_map(|tab| match &search.page(tab).data {
        Some(catalog::SearchPage::Songs(tracks) | catalog::SearchPage::Videos(tracks)) => Some(tracks),
        _ => None,
    }).flatten();
    for track in search.results.tracks.iter().chain(top).chain(pages) {
        discarded.remove(track.id.as_str());
    }
    for track in &search.results.soundcloud {
        discarded.remove(track.url.as_str());
    }
}

fn track_credit_names_match(names: &[Option<String>], display: &str) -> bool {
    let mut names = names.iter().flatten().filter(|name| !name.trim().is_empty());
    let Some(first) = names.next() else { return false };
    let Some(mut tail) = display.strip_prefix(first.as_str()) else { return false };
    for name in names {
        let Some(next) = tail.strip_prefix(", ").and_then(|part| part.strip_prefix(name.as_str())) else {
            return false;
        };
        tail = next;
    }
    tail.is_empty()
}

fn current_credit_list(entity: &entity_state::EntityState) -> Option<entity_view::TrackList> {
    use entity_view::{Page, TrackList};
    match entity.model()?.page? {
        Page::Album(_) => Some(TrackList::Album),
        Page::Artist(_) => Some(TrackList::TopSongs),
        Page::Channel(_) => Some(TrackList::ChannelVideos),
        Page::Tracks(page) => Some(page.list),
        Page::Videos(page) => Some(page.list),
        Page::Playlist(_) => Some(TrackList::Playlist),
        Page::LikedSongs(_) => Some(TrackList::LikedSongs),
        Page::Discography(_) => None,
    }
}

#[test]
fn discarded_queue_links_release_the_map_capacity_and_keep_unrelated_links() {
    let old_ids: Vec<_> = (0..512).map(|index| format!("old-{index}")).collect();
    let mut links: HashMap<_, _> = old_ids.iter().cloned().map(|id| (id, "album")).collect();
    links.insert("unrelated".to_owned(), "other-album");
    let before = links.capacity();
    let discarded: HashSet<_> = old_ids[1..].iter().map(String::as_str).collect();

    prune_discarded_track_links(&mut links, &discarded);

    assert_eq!(links.len(), 2);
    assert_eq!(links.get(&old_ids[0]), Some(&"album"));
    assert_eq!(links.get("unrelated"), Some(&"other-album"));
    assert!(links.capacity() < before);
}

#[test]
fn queue_link_pruning_keeps_tracks_in_search_results_across_tabs() {
    let track = |id: &str| Track::from_saved_catalog(id.to_owned(), "Track".to_owned(), "Artist".to_owned());
    let mut search = SearchState::default();
    search.tab = Tab::Artists;
    search.results.top = Some(catalog::SearchResult::Song(track("top")));
    search.results.tracks.push(track("song"));
    search.results.soundcloud.push(catalog::SoundCloudSearchTrack {
        url: "https://soundcloud.com/artist/track".to_owned(), title: "Track".to_owned(),
        artist: "Artist".to_owned(), duration: None, artwork: None,
    });
    let mut discarded = HashSet::from(["old", "top", "song", "https://soundcloud.com/artist/track"]);

    protect_search_track_links(&mut discarded, &search);

    assert_eq!(discarded, HashSet::from(["old"]));
}

#[test]
fn cached_credits_match_only_the_full_artist_caption() {
    let names = [Some("Artist, Jr.".into()), None, Some("Guest".into())];
    assert!(track_credit_names_match(&names, "Artist, Jr., Guest"));
    assert!(!track_credit_names_match(&names, "Artist, Jr."));
    assert!(!track_credit_names_match(&names, "Artist, Jr., Other"));
    assert!(!track_credit_names_match(&names, "Guest, Artist, Jr."));
}

#[test]
fn remembers_only_paired_credits_and_keeps_a_single_id_without_names() {
    let track = Track::from_saved_catalog("fixture".to_owned(), "Track".to_owned(), "First, Second".to_owned());
    let mut entries = HashMap::new();
    let mut legacy = HashMap::new();
    Deck::store_track_credits(&mut entries, &mut legacy, &track, &[], &[Some("UC-first".into())]);
    assert_eq!(legacy.get(&track.id).map(String::as_str), Some("UC-first"));
    assert!(entries.is_empty());

    let names = [Some("First".into()), Some("Second".into())];
    let ids = [Some("UC-first".into()), Some("UC-second".into())];
    Deck::store_track_credits(&mut entries, &mut legacy, &track, &names, &ids);
    assert_eq!(entries[&track.id].ids, ids);
    assert!(!legacy.contains_key(&track.id));
    Deck::store_track_credits(&mut entries, &mut legacy, &track, &names, &[Some("UC-first".into())]);
    assert_eq!(entries[&track.id].ids, ids);

    let mismatched = [Some("Unrelated".into()), Some("Second".into())];
    Deck::store_track_credits(&mut entries, &mut legacy, &track, &mismatched, &ids);
    assert_eq!(entries[&track.id].names, names);
}

fn queue_artwork(raw: &str) -> Option<String> {
    if raw.len() > 2048 || raw.chars().any(|ch| ch.is_control() || ch == '\\') {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some()
        || url.port().is_some() || url.query().is_some() || url.fragment().is_some()
    {
        return None;
    }
    let path = url.path();
    let host = url.host_str()?;
    let public_art = match host {
        "i.ytimg.com" | "i9.ytimg.com" => path.starts_with("/vi/") || path.starts_with("/vi_webp/"),
        "lh3.googleusercontent.com" | "lh4.googleusercontent.com" | "lh5.googleusercontent.com"
        | "lh6.googleusercontent.com" | "yt3.googleusercontent.com" | "yt3.ggpht.com" => path.len() > 1,
        "avatars.yandex.net" | "avatars.mds.yandex.net" => path.starts_with("/get-"),
        "i1.sndcdn.com" | "i2.sndcdn.com" | "i3.sndcdn.com" | "i4.sndcdn.com" => {
            path.starts_with("/artworks-") || path.starts_with("/avatars-")
        }
        _ => false,
    };
    public_art.then(|| url.into())
}

fn queue_duration(raw: &str) -> Option<String> {
    let seconds = seek::display_duration(None, Some(raw))?;
    (raw.len() <= 20 && seconds <= f64::from(u32::MAX)).then(|| format_duration_clock(seconds))
}

fn append_library_rows<T>(current: &mut Vec<T>, page: Vec<T>, key: impl Fn(&T) -> &str) {
    // Собираем только маску новых строк, не копируем строки и идентификаторы.
    let mut seen: HashSet<_> = current.iter().map(&key).collect();
    let include: Vec<_> = page.iter().map(|row| seen.insert(key(row))).collect();
    drop(seen);
    current.extend(
        page.into_iter()
            .zip(include)
            .filter_map(|(row, new)| new.then_some(row)),
    );
}

#[test]
fn library_preserves_page_order_with_overlapping_rows() {
    let mut rows = vec!["one", "two"];
    append_library_rows(
        &mut rows,
        vec!["two", "three", "three", "one", "four"],
        |s| *s,
    );
    assert_eq!(rows, ["one", "two", "three", "four"]);
}

fn playable_rows<'a>(
    rows: impl IntoIterator<Item = &'a EntityTrack>,
    selected: Option<usize>,
    playable: impl Fn(&Track) -> bool,
) -> Option<(Vec<&'a EntityTrack>, usize)> {
    let mut start = selected.is_none().then_some(0);
    let mut tracks = Vec::new();
    for (index, row) in rows.into_iter().enumerate() {
        if row.is_available == Some(false) || !playable(&row.track) { continue; }
        if selected == Some(index) { start = Some(tracks.len()); }
        tracks.push(row);
    }
    if tracks.is_empty() { return None; }
    Some((tracks, start?))
}

fn shuffle_index() -> impl FnMut(usize) -> usize {
    let mut random = RandomState::new().hash_one(()) | 1;
    move |upper| {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        (random % (upper as u64 + 1)) as usize
    }
}

fn same_collection_track(current: &Track, next: &Track) -> bool {
    ((current.needs_catalog() && next.needs_catalog()) || (current.local.is_some() && current.local == next.local))
        && current.id == next.id
        && current.title == next.title
        && current.artist == next.artist
        && current.album == next.album
        && current.artwork == next.artwork
}

#[test]
fn discovery_playback_preserves_duplicate_occurrences_and_ignores_stale_selections() {
    let mut rows = liked_response_fixture(&["missing", "same", "offline", "same", "last"], None, 5).page.tracks;
    rows[0].is_available = Some(false);
    let allowed = |track: &Track| track.id != "offline";
    for index in [0, 2, 5] {
        assert!(playable_rows(&rows, Some(index), allowed).is_none());
    }
    let (filtered, start) = playable_rows(&rows, Some(3), allowed).unwrap();
    assert_eq!(start, 1);
    assert!(std::ptr::eq(filtered[1], &rows[3]));
    assert_eq!(filtered.iter().map(|row| row.track.id.as_str()).collect::<Vec<_>>(), ["same", "same", "last"]);
    assert_eq!(playable_rows(&rows, None, allowed).unwrap().1, 0);
    assert!(playable_rows(&[], None, allowed).is_none());
}

#[test]
fn same_collection_track_checks_current_metadata_for_duplicate_ids() {
    let first = Track::from_saved_catalog("repeated".into(), "First".into(), "Artist".into());
    let mut second = first.clone();
    assert!(same_collection_track(&first, &second));
    second.duration = Some("3:42".into());
    assert!(same_collection_track(&first, &second));
    second.artwork = Some("https://i.ytimg.com/vi/repeated/hqdefault.jpg".into());
    assert!(!same_collection_track(&first, &second));
    second.artwork = None;
    second.title = "Second occurrence".into();
    assert!(!same_collection_track(&first, &second));

    second.title = first.title.clone();
    second.local = Some(PathBuf::from("fixture-audio.wav"));
    assert!(!same_collection_track(&first, &second));
    assert!(same_collection_track(&second, &second.clone()));
    let mut moved = second.clone();
    moved.local = Some(PathBuf::from("moved.wav"));
    assert!(!same_collection_track(&second, &moved));
}

fn queue_entity_id(raw: &str, kind: catalog::SoundCloudEntityKind) -> Option<String> {
    if raw.len() > 2048 {
        return None;
    }
    if !raw.is_empty() && raw.len() <= 128
        && raw.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Some(raw.to_owned());
    }
    catalog::soundcloud_entity_url(raw, kind)
}

impl SavedTrack {
    fn project(track: &Track, artist_id: Option<&str>, album_id: Option<&str>) -> Option<Self> {
        // Временные direct-ссылки и их метаданные не попадают в профиль.
        if track.local.is_none() && !track.needs_catalog() {
            return None;
        }
        let id = if catalog::is_soundcloud_url(&track.id) {
            catalog::soundcloud_track_url(&track.id)?
        } else if track.local.is_some() || !track.id.is_empty() && track.id.len() <= 128
            && track.id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':'))
        {
            track.id.clone()
        } else {
            return None;
        };
        Some(Self {
            id,
            title: track.title.clone(),
            artist: track.artist.clone(),
            local: track.local.clone(),
            duration: track.duration.as_deref().and_then(queue_duration),
            artwork: track.artwork.as_deref().and_then(queue_artwork),
            album: track.album.clone(),
            artist_id: artist_id.and_then(|id| queue_entity_id(id, catalog::SoundCloudEntityKind::Artist)),
            album_id: album_id.and_then(|id| queue_entity_id(id, catalog::SoundCloudEntityKind::Album)),
        })
    }

    fn restore(self, links: &mut QueueLinks) -> Track {
        use catalog::SoundCloudEntityKind;
        let mut track = match self.local {
            Some(path) => {
                let mut track = Track::local_path(path);
                if !self.title.trim().is_empty() {
                    track.title = self.title;
                }
                if !self.artist.trim().is_empty() {
                    track.artist = self.artist;
                }
                track
            }
            None => Track::from_saved_catalog(self.id, self.title, self.artist),
        };
        track.duration = self.duration.as_deref().and_then(queue_duration);
        track.artwork = self.artwork.as_deref().and_then(queue_artwork);
        track.album = self.album;
        if let Some(id) = self.artist_id.as_deref().and_then(|id| queue_entity_id(id, SoundCloudEntityKind::Artist)) {
            links.artists.insert(track.id.clone(), id);
        }
        if let Some(id) = self.album_id.as_deref().and_then(|id| queue_entity_id(id, SoundCloudEntityKind::Album)) {
            links.albums.insert(track.id.clone(), id);
        }
        track
    }
}

fn queue_root() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    base.map(|path| path.join("GoyMusic-Native"))
}

fn restore_queue() -> (PlaybackQueue<Track>, QueueLinks, Option<String>) {
    let mut queue = PlaybackQueue::new();
    let mut links = QueueLinks::default();
    let mut error = None;
    if let Some(path) = queue_root() {
        match PlaybackQueue::load_sql(&path, |track: SavedTrack| track.restore(&mut links)) {
            Ok(saved) => queue = saved,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                links = QueueLinks::default();
                error = Some(format!("Could not restore queue: {e}"));
            }
        }
    }
    (queue, links, error)
}

fn tray_labels(lang: Language) -> TrayLabels {
    TrayLabels {
        open: tr(lang, "tray.show").to_owned(),
        play_pause: tr(lang, "tray.play_pause").to_owned(),
        next: tr(lang, "tray.next").to_owned(),
        quit: tr(lang, "tray.quit").to_owned(),
    }
}

fn boot(prefs: Preferences) -> (Deck, Task<Message>) {
    let qa = match qa_driver::from_env_or_args() {
        Ok(runner) => runner,
        Err(err) => {
            eprintln!("QA script error: {err}");
            None
        }
    };
    let mut file_args = Vec::new();
    let mut soundcloud_arg = None;
    let mut shared_link = None;
    let mut skip_next = false;
    for arg in std::env::args_os().skip(1) {
        if skip_next {
            skip_next = false;
            continue;
        }
        if let Some(s) = arg.to_str() {
            if s == "--quit-on-close" || s == "--from-electron" || s == "--updated" || s.starts_with("--qa-script=") {
                continue;
            }
            if s == "--qa-script" {
                skip_next = true;
                continue;
            }
            if s.starts_with("goymusic://") {
                if qa.is_none() && shared_link.is_none() {
                    shared_link = links::parse_deep_link(s);
                }
                continue;
            }
            if catalog::is_soundcloud_url(s) {
                soundcloud_arg.get_or_insert_with(|| s.to_owned());
                continue;
            }
        }
        let item = if let Some(link) = arg.to_str().filter(|value| is_link(value)) {
            Track::from_https_audio(link)
        } else {
            Ok(Track::local_path(PathBuf::from(arg)))
        };
        match item {
            Ok(track) => file_args.push(track),
            Err(err) => return Deck::new(Err(err), prefs, qa),
        }
    }
    let (mut deck, task) = Deck::new(Ok(file_args), prefs, qa);
    if let Some(link) = shared_link {
        (deck, Task::batch([task, Task::done(Message::SharedLink(Arc::new(link)))]))
    } else if let Some(url) = soundcloud_arg {
        deck.search.query = url;
        let open = deck.update(Message::Search);
        (deck, Task::batch([task, open]))
    } else {
        (deck, task)
    }
}

fn main() -> iced::Result {
    #[cfg(feature = "standalone")]
    release_check::after_update();
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--migrate-library")) {
        let Some(profile) = liked_cache_path() else { std::process::exit(2) };
        let Some(root) = profile.parent() else { std::process::exit(2) };
        std::process::exit(if library_db::migrate(root).is_ok() { 0 } else { 3 });
    }
    // Два запуска из разных окон Electron не должны писать в одну очередь одновременно.
    let from_electron = std::env::args_os().any(|a| a == "--from-electron");
    let _handoff_lock = if from_electron || release_check::restarted() {
        let Some(root) = queue_root() else { std::process::exit(2) };
        let lock = std::fs::create_dir_all(&root).and_then(|_| std::fs::OpenOptions::new()
            .read(true).write(true).create(true).truncate(false).open(root.join("electron-handoff.lock")));
        let Ok(file) = lock else { std::process::exit(2) };
        #[cfg(windows)]
        let link = std::env::args_os().skip(1).find_map(|arg| {
            let arg = arg.into_string().ok()?;
            links::parse_deep_link(&arg).map(|_| arg)
        });
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) => {
                    #[cfg(windows)]
                    if windows::activate_handoff_window(&root, link.as_deref()) {
                        use std::io::Write;
                        let _ = writeln!(std::io::stdout().lock(), "GOYMUSIC_NATIVE_RUNNING");
                        std::process::exit(4);
                    }
                    if Instant::now() >= deadline { std::process::exit(4); }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(_) => std::process::exit(4),
            }
        }
        #[cfg(windows)]
        electron_handoff::reset_link_mailbox(&root);
        if from_electron && std::env::var_os("GOYMUSIC_NATIVE_HANDOFF").as_deref() == Some(std::ffi::OsStr::new("1"))
            && electron_handoff::receive(&root).is_err() {
            // До READY остается открытым Electron, частичная очередь не попадет в профиль.
            std::process::exit(5);
        }
        Some(file)
    } else { None };
    if let Some(code) = sync_local_library::maybe_run() { std::process::exit(code); }
    // Expose auto-detected runtime binaries (including downloaded ones) before spawning threads.
    let status = runtime_deps::inspect();
    diag_log::info(
        "startup",
        &format!(
            "goymusic-native version={} mode={} ffmpeg={} ca_bundle={}",
            release_check::VERSION,
            if cfg!(feature = "standalone") { "standalone" } else { "default" },
            status.ffmpeg.is_some(),
            status.ca_bundle.is_some(),
        ),
    );
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let current = std::thread::current();
        let thread = current.name().unwrap_or("unnamed");
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_owned());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_owned()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_owned()
        };
        diag_log::error(
            "panic",
            &format!("thread={thread} loc={loc} msg={payload}"),
        );
        let bt = std::backtrace::Backtrace::force_capture().to_string();
        let compact = bt
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .skip_while(|line| {
                line.contains("backtrace")
                    || line.contains("core::panicking")
                    || line.contains("std::panicking")
                    || line.contains("rust_begin_unwind")
            })
            .take(18)
            .collect::<Vec<_>>()
            .join(" | ");
        let frames = if compact.is_empty() {
            bt.lines().map(str::trim).take(12).collect::<Vec<_>>().join(" | ")
        } else {
            compact
        };
        diag_log::error("panic_bt", &frames);
        prev_hook(info);
    }));
    if std::env::var_os("GOYMUSIC_FFMPEG").is_none() {
        if let Some(ff) = status.ffmpeg {
            std::env::set_var("GOYMUSIC_FFMPEG", ff);
        }
    }
    if std::env::var_os("GOYMUSIC_CA_BUNDLE").is_none() {
        if let Some(ca) = status.ca_bundle {
            std::env::set_var("GOYMUSIC_CA_BUNDLE", ca);
        }
    }
    let mut prefs = if qa_driver::live_soundcloud() {
        let mut prefs = Preferences::new_profile();
        prefs.volume = 0.0;
        prefs.window.maximized = false;
        prefs
    } else {
        Preferences::read()
    };
    if let Some(position) = qa_window_position() {
        prefs.window.x = Some(position.x);
        prefs.window.y = Some(position.y);
        prefs.window.maximized = false;
    }
    let startup = prefs.window.sanitized();
    let viewport = startup.viewport(prefs.appearance.interface_scale.factor());
    let position = if cfg!(windows) { window::Position::Default } else {
        startup.x.zip(startup.y).map_or(window::Position::Default, |(x, y)| {
        window::Position::Specific(Point::new(x, y))
        })
    };
    let icon = image::load_from_memory(ICON).ok().and_then(|source| {
        let pixels = source.into_rgba8();
        let (w, h) = pixels.dimensions();
        window::icon::from_rgba(pixels.into_raw(), w, h).ok()
    });
    let result = iced::application(move || boot(prefs.clone()), Deck::update, Deck::view_timed)
        .title(Deck::title)
        .window(window::Settings {
            size: Size::new(viewport.0, viewport.1),
            min_size: Some(Size::new(MIN_WINDOW_WIDTH, MIN_WINDOW_HEIGHT)),
            maximized: !cfg!(windows) && startup.maximized,
            position,
            visible: !cfg!(windows),
            decorations: false,
            exit_on_close_request: false,
            // Win32 softbuffer presents with BitBlt/SRCCOPY, not an alpha-composited
            // surface. Keep the fallback readable; DWM is requested after HWND creation.
            transparent: false,
            icon,
            #[cfg(windows)]
            platform_specific: window::settings::platform::PlatformSpecific {
                corner_preference: window::settings::platform::CornerPreference::Round,
                ..Default::default()
            },
            ..Default::default()
        })
        .settings(iced::Settings {
            default_font: ui::BODY,
            default_text_size: iced::Pixels(14.0),
            antialiasing: true,
            ..Default::default()
        })
        .scale_factor(|state: &Deck| state.prefs.appearance.interface_scale.factor())
        .theme(|state: &Deck| state.theme.clone())
        .subscription(Deck::subscription)
        .run();
    match &result {
        Ok(()) => diag_log::info("shutdown", "iced exited normally"),
        Err(err) => diag_log::error("shutdown", &format!("iced exited with error: {err:?}")),
    }
    catalog::shutdown();
    result
}

// Route explicit URIs to the direct-audio validator, never to catalog search.
// A Windows drive prefix (C:\Music\...) is not a URI.
fn is_link(value: &str) -> bool {
    let Some((scheme, rest)) = value.trim().split_once(':') else { return false };
    scheme.eq_ignore_ascii_case("https")
        || scheme.eq_ignore_ascii_case("http")
        || (rest.starts_with("//")
            && scheme.len() > 1
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme.bytes().all(|c| c.is_ascii_alphanumeric() || b"+.-".contains(&c)))
}

#[test]
fn distinguish_direct_audio_intent_from_search_text_and_windows_paths() {
    for value in [
        "https://media.example/live",
        " HTTPS://media.example/a.wav ",
        "http://invalid.example",
        "ftp://invalid.example",
        "https:/broken",
    ] {
        assert!(is_link(value));
    }
    for value in ["High Hopes", "Artist: title", r"C:\Audio\song.wav", "C://Audio/song.wav"] {
        assert!(!is_link(value));
    }
}

#[test]
fn queue_profile_omits_direct_links_and_artwork_signatures() {
    let direct = Track::from_https_audio("https://media.example/private.wav?signature=secret").unwrap();
    assert!(SavedTrack::project(&direct, None, None).is_none());

    let mut catalog = Track::from_saved_catalog("catalog-id".into(), "Title".into(), "Artist".into());
    catalog.artwork = Some("https://images.example/cover.jpg?signature=secret".into());
    let saved = SavedTrack::project(&catalog, None, None).unwrap();
    let json = serde_json::to_string(&saved).unwrap();
    assert!(!json.contains("signature"));
    assert!(!json.contains("artwork"));
    let restored = saved.restore(&mut QueueLinks::default());
    assert_eq!(restored.id, "catalog-id");
    assert!(restored.artwork.is_none());
    assert!(restored.needs_catalog());
}

#[test]
fn old_queue_snapshot_restores_without_optional_track_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.json");
    std::fs::write(&path, br#"{
        "entries":[
            {"id":1,"track":{"id":"fixture","title":"Old title","artist":"Old artist","local":null}},
            {"id":2,"track":{"id":"old-local","title":"Local title","artist":"Local artist","local":"silence.wav"}}
        ],
        "current":1,"original_order":null,"next_id":3,"repeat":"off","autoplay":false
    }"#).unwrap();
    let mut links = QueueLinks::default();
    let queue = PlaybackQueue::load(&path, |track: SavedTrack| track.restore(&mut links)).unwrap();
    let (_, current) = queue.current().unwrap();
    assert_eq!(current.title, "Old title");
    assert_eq!(current.artist, "Old artist");
    assert!(current.duration.is_none());
    assert!(current.artwork.is_none());
    let (_, local) = queue.get_at(1).unwrap();
    assert_eq!(local.title, "Local title");
    assert_eq!(local.artist, "Local artist");
    assert_eq!(local.local.as_deref(), Some(std::path::Path::new("silence.wav")));
    assert!(links.artists.is_empty());
    assert!(links.albums.is_empty());
}

#[test]
fn queue_snapshot_keeps_public_metadata_and_restores_entity_links() {
    const COVER: &str = "https://i.ytimg.com/vi/silence/hqdefault.jpg";
    let mut track = Track::from_saved_catalog("silence".into(), "Silence".into(), "Artist".into());
    track.duration = Some("2:36".into());
    track.artwork = Some(COVER.into());
    track.album = Some("Album".into());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.json");
    let mut queue = PlaybackQueue::new();
    let id = queue.append(track);
    assert!(queue.select(id));
    queue.save_filtered(&path, |track| SavedTrack::project(track, Some("UCfixture"), Some("MPREfixture"))).unwrap();

    let mut links = QueueLinks::default();
    let restored = PlaybackQueue::load(&path, |track: SavedTrack| track.restore(&mut links)).unwrap();
    let (_, track) = restored.current().unwrap();
    assert_eq!(track.duration.as_deref(), Some("2:36"));
    assert_eq!(track.artwork.as_deref(), Some(COVER));
    assert_eq!(track.album.as_deref(), Some("Album"));
    assert_eq!(links.artists.get("silence").map(String::as_str), Some("UCfixture"));
    assert_eq!(links.albums.get("silence").map(String::as_str), Some("MPREfixture"));
}

#[test]
fn queue_metadata_rejects_signed_and_non_artwork_urls_at_read_boundary() {
    for unsafe_url in [
        "https://i.ytimg.com/vi/test/hqdefault.jpg?signature=test",
        "https://user@yt3.ggpht.com/cover.jpg",
        "https://i1.sndcdn.com/audio-file.mp3",
        "https://rr1.googlevideo.com/videoplayback",
        "http://i.ytimg.com/vi/test/hqdefault.jpg",
        "https://i.ytimg.com.evil.invalid/vi/test/hqdefault.jpg",
    ] {
        let saved: SavedTrack = serde_json::from_value(serde_json::json!({
            "id": "test", "title": "Title", "artist": "Artist", "local": null,
            "artwork": unsafe_url, "duration": "invalid",
            "artist_id": "https://unexpected.invalid/profile?private=test",
        })).unwrap();
        let mut links = QueueLinks::default();
        let track = saved.restore(&mut links);
        assert!(track.artwork.is_none());
        assert!(track.duration.is_none());
        assert!(links.artists.is_empty());
    }
    assert!(queue_artwork("https://i1.sndcdn.com/artworks-fixture-large.jpg").is_some());
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
enum Page {
    Home,
    NewReleases,
    MyWave,
    History,
    Library,
    Local,
    Catalog,
    Playlist,
    LikedSongs,
    Entity,
    Settings,
    Equalizer,
}

#[derive(Clone, Copy)]
struct NavigationEntry {
    page: Page,
    instance: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CenterPage {
    page: Page,
    instance: u64,
    entity: Option<u64>,
}

#[derive(Clone, Copy)]
struct RouteSlide {
    outgoing: CenterPage,
    back: bool,
    artist_sheet: Option<entity_view::PageKind>,
    edge_from: f32,
    started: Instant,
    progress: f32,
}

impl RouteSlide {
    fn begins(back: bool, detail: Option<entity_view::PageKind>, motion: bool) -> bool {
        use entity_view::PageKind::{Album, Artist, Channel};
        motion && (back || matches!(detail, Some(Album | Artist | Channel)))
    }

    fn artist_sheet_between(previous: Option<entity_view::PageKind>, next: Option<entity_view::PageKind>, back: bool)
        -> Option<entity_view::PageKind>
    {
        use entity_view::PageKind::{Artist, Channel, Discography, Songs, Videos};
        let (overview, sheet) = if back { (next, previous) } else { (previous, next) };
        match (overview, sheet) {
            (Some(Artist), Some(sheet @ (Songs | Discography | Videos))) | (Some(Channel), Some(sheet @ Videos)) => Some(sheet),
            _ => None,
        }
    }

    fn edge_fraction(self) -> f32 {
        let target = f32::from(self.back);
        self.edge_from + (target - self.edge_from) * anim::route_ease(self.progress)
    }

    fn closing_artist_sheet(self) -> bool { self.back && self.artist_sheet.is_some() }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
enum SettingsAction {
    ClearLikes,
    ClearHistory,
    RestoreOverrides,
    ResetOverrides,
    SyncSoundCloudLocal(u64),
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
enum RightPanel {
    Queue,
    Lyrics,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum Phase {
    Empty,
    Loading,
    Playing,
    Paused,
    Ended,
    Failed,
}

#[derive(Clone, Copy, Default)]
struct FailureStreak(u8);

impl FailureStreak {
    fn allow_skip(&mut self) -> bool {
        self.0 += 1;
        if self.0 < 3 { return true; }
        self.0 = 0;
        false
    }
}

#[test]
fn third_consecutive_failure_stops_until_a_new_start() {
    let mut failures = FailureStreak::default();
    assert!(failures.allow_skip());
    assert!(failures.allow_skip());
    assert!(!failures.allow_skip());
    assert!(failures.allow_skip());
}

// У Яндекса из 45 секунд жизни адреса 10 остаются в запасе для запуска.
fn yandex_prefetch_due(index: usize, remaining: Option<f64>) -> bool {
    index == 0 && remaining.is_some_and(|left| (0.0..=20.0).contains(&left))
}

#[test]
fn short_lived_links_are_prepared_only_for_the_immediate_transition() {
    assert!(!yandex_prefetch_due(0, None));
    assert!(!yandex_prefetch_due(0, Some(40.0)));
    assert!(yandex_prefetch_due(0, Some(20.0)));
    assert!(yandex_prefetch_due(0, Some(1.0)));
    assert!(!yandex_prefetch_due(1, Some(3.0)));
    assert!(!yandex_prefetch_due(2, Some(3.0)));
}

fn prefetch_wait(elapsed: Duration) -> Duration {
    Duration::from_millis(900).saturating_sub(elapsed)
}

#[test]
fn old_prefetch_does_not_add_a_second_full_wait_on_click() {
    assert_eq!(prefetch_wait(Duration::from_millis(800)), Duration::from_millis(100));
    assert_eq!(prefetch_wait(Duration::from_secs(2)), Duration::ZERO);
}

struct NextStreamPrefetch {
    started_at: Instant,
    generation: u64,
    requested_by: Option<u64>,
    cache_epoch: u64,
    auth_epoch: u64,
    target: String,
    kind: StreamPrefetchKind,
    call: CatalogCall,
    cancelled: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StreamPrefetchKind { Nearby, Hover, TwoAhead }

fn forward_prefetch_kind(
    target: &str, next: Option<&str>, second: Option<&str>,
) -> Option<StreamPrefetchKind> {
    match next {
        Some(id) => (id == target).then_some(StreamPrefetchKind::Nearby),
        None => (second == Some(target)).then_some(StreamPrefetchKind::TwoAhead),
    }
}

#[test]
fn forward_prefetch_yields_to_a_missing_immediate_track() {
    use StreamPrefetchKind::{Nearby, TwoAhead};
    assert!(forward_prefetch_kind("C", Some("C"), Some("D")) == Some(Nearby));
    assert!(forward_prefetch_kind("C", None, Some("C")) == Some(TwoAhead));
    assert!(forward_prefetch_kind("C", Some("B"), Some("C")).is_none());
    assert!(forward_prefetch_kind("C", None, None).is_none());
}

#[derive(PartialEq, Eq)]
enum StreamHoverKey { Entity(String), Queue(String), Home(home_view::HomeSlot) }

struct StreamHover {
    key: StreamHoverKey,
    page: CenterPage,
    cache_epoch: u64,
    auth_epoch: u64,
    sc_epoch: u64,
    deadline: Instant,
    started: bool,
}

fn entity_stream_hover_key(key: &str) -> Option<(entity_view::TrackList, usize, &str)> {
    let mut parts = key.strip_prefix("entity:")?.splitn(3, ':');
    let list = match parts.next()? {
        "Album" => entity_view::TrackList::Album,
        "LikedSongs" => entity_view::TrackList::LikedSongs,
        "Playlist" => entity_view::TrackList::Playlist,
        _ => return None,
    };
    Some((list, parts.next()?.parse().ok()?, parts.next()?))
}

fn collection_card_toggle(item: &HomeItem, source: Option<&str>, phase: Phase) -> Option<bool> {
    let playing = match phase {
        Phase::Playing => false,
        Phase::Paused => true,
        _ => return None,
    };
    home_view::collection_card_matches_source(item, source).then_some(playing)
}

#[test]
fn collection_card_toggles_the_loaded_album_or_playlist_alias_only() {
    let mut card = HomeItem {
        id: "shelf-card".into(), item_type: "album".into(), display_type: None, title: "Album".into(),
        artists: Vec::new(), artist_ids: Vec::new(), thumb_url: None, album_id: Some("MPREbAlbum".into()),
        playlist_id: Some("OLAKAlbumAudio".into()), year: None, description: None, is_pinned: false,
        duration: None, views: None, source: None,
    };
    for source in ["shelf-card", "MPREbAlbum", "OLAKAlbumAudio", "VLOLAKAlbumAudio"] {
        assert_eq!(collection_card_toggle(&card, Some(source), Phase::Playing), Some(false));
        assert_eq!(collection_card_toggle(&card, Some(source), Phase::Paused), Some(true));
    }
    for phase in [Phase::Empty, Phase::Loading, Phase::Ended, Phase::Failed] {
        assert_eq!(collection_card_toggle(&card, Some("MPREbAlbum"), phase), None);
    }
    for source in [None, Some("MPREbOther"), Some("OLAKOtherAudio"), Some("PLuserPlaylist"), Some("VLshelf-card")] {
        assert_eq!(collection_card_toggle(&card, source, Phase::Playing), None);
    }

    card.item_type = "playlist".into();
    card.album_id = None;
    card.playlist_id = Some("VLPLmix".into());
    assert_eq!(collection_card_toggle(&card, Some("PLmix"), Phase::Paused), Some(true));
    assert_eq!(collection_card_toggle(&card, Some("MPREbAlbum"), Phase::Paused), None);

    card.item_type = "song".into();
    assert_eq!(collection_card_toggle(&card, Some("PLmix"), Phase::Playing), None);
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
enum List {
    Queue,
    Results,
}

const TOAST_LIFETIME: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Eq)]
enum OverridePlayback {
    Checking,
    Unavailable,
    Loaded,
}

#[derive(Debug, Clone)]
enum Message {
    ReturnToElectron,
    SharedLink(Arc<links::ParsedDeepLink>),
    CheckHandoffLink,
    ReleaseChecked(Option<String>),
    ManualReleaseChecked(Result<Option<String>, ()>),
    CheckRelease,
    InstallRelease,
    UpdateProgress,
    Page(Page),
    GoBack,
    RefreshPage,
    HardReload,
    CacheCleared(bool),
    ToggleEqualizer,
    FocusSearch,
    Input(String),
    Search,
    CancelSearch,
    UseSuggestion(String),
    Searched(u64, Result<catalog::SearchResults, String>),
    SoundCloudSearched(u64, Result<catalog::SoundCloudResolution, String>),
    SoundCloudExtraSearched(u64, Result<catalog::SoundCloudSearchExtra, String>),
    OpenSoundCloudTrack(String),
    OpenSoundCloudEntity(String, catalog::SoundCloudEntityKind),
    Suggested(u64, Result<Vec<String>, String>),
    SearchTab(Tab),
    LoadSearchPage(Tab),
    Paged(u64, Tab, Result<catalog::SearchPage, String>),
    Entity(entity_view::Message),
    ArtistCreditResolved { route: u64, instance: u64, sequence: u64, auth_epoch: u64, id: Option<String> },
    EntityLoaded(entity_state::Response),
    CollectionLoaded(u64, u64, String, Result<Vec<EntityTrack>, String>),
    Home(home_view::Message),
    HomeLoaded(u64, u64, HomeSource, bool, Result<HomePage, String>),
    HomeFeedbackDone {
        menu: u64,
        scope: home_view::MenuScope,
        action: catalog::HomeFeedbackAction,
        title: String,
        success: bool,
    },
    CollectionPinDone(CollectionPinRequest, bool),
    CollectionPinFeedback(CollectionPinRequest, Option<catalog::HomeFeedback>),
    Discovery(discovery_view::Message),
    ChartArtistPortraitLoaded(String, Option<String>),
    ReleasesLoaded(u64, Result<HomePage, String>),
    DiscoveryPage {
        seq: u64, mixed: bool, first: bool, epoch: u64, generation: u64,
        result: Result<Box<catalog::DiscoveryBatch>, String>,
    },
    SoundCloudStationLoaded(u64, u64, Result<Vec<EntityTrack>, String>),
    YandexStationLoaded(u64, u64, u64, Result<catalog::YandexWaveBatch, String>),
    YandexStationMore(u64, Result<catalog::YandexWaveBatch, String>),
    WaveLoaded(u64, &'static str, Result<Vec<WaveStation>, String>),
    CuratedMixLoaded(u64, u64, u64, Vec<discovery_view::WaveFilter>, wave_curate::Build),
    LibraryLoaded {
        seq: u64,
        epoch: u64,
        append: bool,
        result: Result<Box<catalog::LibraryBatch>, String>,
    },
    LocalFolderPicked(Option<PathBuf>),
    LocalScanned(u64, Option<PathBuf>, Vec<Track>),
    OverridePicked(String, Option<PathBuf>),
    Lyrics(lyrics_view::Message),
    LyricsLoaded(u64, String, Result<LyricsData, String>),
    CommentsLoaded(u64, String, bool, Result<catalog::CommentsPage, String>),
    HoverQueueItem(String, bool),
    HoverTrackItem(String, bool),
    QueueScrollViewport { start: usize, offset: f32, maximum: f32, height: f32 },
    CancelQueueFocus,
    QueueRowActivate(QueueEntryId),
    QueueDrop(QueueEntryId, QueueEntryId),
    QueueDragScroll(f32),
    RateTrack(String, LikeStatus),
    DownloadMissingDeps,
    DepsDownloaded(Result<runtime_deps::RuntimeStatus, String>),
    DismissRuntimeBanner,
    QaTick,
    QaScreenshot(PathBuf, window::Screenshot),
    QaScreenshotSaved(Result<(), String>),
    AuthChecked(u64, Result<bool, String>),
    SignedOut(u64, Result<(), String>),
    UserLoaded(u64, Result<(UserInfo, Result<Option<Box<liked_mirror::Saved>>, String>, Option<Box<liked_mirror::Saved>>), String>),
    PlaylistsLoaded(u64, u64, Result<Vec<Playlist>, String>),
    LikedHydrated(u64, Result<catalog::LikedPageRead, String>),
    LibraryLikesChecked(u64, std::sync::Weak<catalog::PlaylistPage>, Vec<catalog::ConfirmedLike>),
    YandexAccountUpdated(u64, Result<catalog::ServiceAuthStatus, String>),
    YandexLikesLoaded(u64, Result<catalog::YandexLikes, String>),
    YandexLikesCacheLoaded(u64, Option<yandex_likes::CachedLikes>),
    YandexLikesCacheWritten,
    YandexTrackRated(u64, String, bool, Option<EntityTrack>, Result<(), String>),
    ToggleCreatePlaylist,
    OpenRenamePlaylist(String),
    PlaylistRenamed(String, String, Result<(), String>),
    PlaylistDialogSurface,
    CloseUserMenu,
    NewPlaylistName(String),
    CreatePlaylist,
    YouTubeWriteDone(u64, Box<Message>),
    PlaylistCreated(String, Result<catalog::CreatedPlaylist, String>),
    PlaylistDeleted(String, Result<(), String>),
    OpenPlaylist(String),
    ToggleUserMenu,
    OpenProfileFromKeyboard,
    RefreshAuth,
    Logout,
    Rated(LikedRatingResult),
    SoundCloudLikesLoaded(u64, Result<Option<sc_likes::Snapshot>, String>),
    SoundCloudLocalLikes(bool),
    SoundCloudLocalSyncFinished(
        u64,
        Arc<AtomicBool>,
        usize,
        Vec<(String, sc_likes::LikedTrack)>,
        Vec<String>,
    ),
    SoundCloudCacheRead(u64, Result<sc_likes::CacheSnapshot, String>),
    RetrySoundCloudLocalCache,
    SoundCloudCacheWritten(bool),
    SoundCloudTrackRated(u64, sc_likes::RatingRequest, Result<sc_likes::LikedTrack, String>),
    RecommendationsLoaded(u64, sc_radio::Source, Result<sc_radio::RadioResults, String>),
    RefreshRecommendations,
    ToggleAutoplay,
    ToggleLyrics,
    CloseRightPanel,
    ToggleQueueSourceYouTube,
    ToggleQueueSourceSoundCloud,
    ToggleQueueSourceYandex,
    ToggleLike,
    ToggleDislike,
    Pick,
    Files(Vec<PathBuf>),
    Add(Track, bool),
    PlaySingle(Track),
    PlaySearchRow(usize, String),
    PlaySuggested(usize, String),
    PlayNext(Track),
    QueuePlayNext(QueueEntryId),
    RestartTrack(QueueEntryId),
    Select(QueueEntryId),
    Remove(QueueEntryId),
    Move(QueueEntryId, usize),
    CycleRepeat,
    ToggleShuffle,
    Resolved(u64, bool, u64, u64, u64, Result<ResolvedStream, String>),
    NextStreamPrefetched(Option<ResolvedStream>),
    StreamHoverDue,
    PrefetchWaitExpired(u64),
    QueueSaveDue(u64),
    ResolveRemoteWake,
    OverrideBadgeChecked(overrides::Probe, Option<bool>, Instant, bool),
    OverrideStreamChecked {
        generation: u64,
        id: String,
        path: PathBuf,
        checked_at: Instant,
        exists: Option<bool>,
        skip_fast: bool,
    },
    Picture(pictures::ArtworkBatch, String, Option<pictures::Picture>, bool),
    RetryTrackPictures(Instant),
    AlbumBlurReady(u64, String, Option<album_blur::AlbumBlur>),
    AmbientReady(u64, pictures::AmbientBlur, Option<Handle>),
    AmbientWaitExpired(u64),
    Audio(Audio),
    ProfileWriteCompleted(profile_writer::Completion),
    Toggle,
    SetPlaying(bool),
    Previous,
    Next,
    Stop,
    Seek(f64),
    SeekBy(f64),
    Preview(Option<f64>),
    SeekHover(u64, Option<u64>),
    Equalizer(equalizer_view::Message),
    SaveEqualizer,
    SpectrumTick,
    Volume(f32),
    Normalization(bool),
    VolumeBy(f32),
    Save,
    Mute,
    Nyan(bool),
    Ambient(bool),
    NyanFrame(u64, Option<usize>),
    SidebarButtons(SidebarStyle),
    SidebarWidth(SidebarStyle),
    Scale(InterfaceScale),
    DeckDimming(DeckDimming),
    TransitionSpeed(TransitionSpeed),
    PlaybackTimeMode(PlaybackTimeMode),
    Language(Language),
    HistoryEnabled(bool),
    MirrorLikes(bool),
    Retention(history_store::Retention),
    HistoryCleanup,
    ConfirmSettings(Option<SettingsAction>),
    AcceptSettings,
    CloseToTray(bool),
    SoundCloudEnabled(bool),
    YandexEnabled(bool),
    StartYouTubeAuth,
    CancelYouTubeAuth,
    YouTubeAuthFinished(Result<(), String>),
    SoundCloudTokenInput(sc_auth::Edit),
    SaveSoundCloudToken,
    ConnectSoundCloud,
    ConnectSoundCloudAlternate,
    CancelSoundCloudLogin,
    SoundCloudDefaultBrowser((browser::DefaultChoice, Option<PathBuf>)),
    ChooseSoundCloudBrowser,
    SoundCloudBrowsers(Instant, Vec<browser::Browser>),
    CloseBrowserPicker,
    SoundCloudSiteOpened,
    SoundCloudBrowserPicked(Option<PathBuf>),
    ToggleSoundCloudOptions,
    ClearSoundCloudToken,
    SoundCloudVerifying,
    SoundCloudTokenChecked(Result<catalog::ServiceAuthStatus, sc_auth::SignInIssue>, bool),
    CheckSoundCloudSession(bool),
    SoundCloudRenewed(u64, bool, Result<(), String>),
    YandexTokenInput(String),
    SaveYandexToken,
    ClearYandexToken,
    YandexAuthStatusLoaded(u64, Result<catalog::ServiceAuthStatus, String>),
    SyncFromElectron,
    ElectronSyncLoaded(u64, u64, u64, bool, Result<catalog::ElectronSyncData, String>),
    ChooseLocalFolder,
    ClearLocalFolder,
    PickLocalOverride(String),
    RestoreOverrides,
    ResetOverrides,
    OverridesScanned(PathBuf, Result<overrides::OverrideRecovery, String>),
    Material(WindowMaterial),
    ToggleQueue,
    ToggleSidebar,
    Minimize,
    ToggleMaximize,
    Maximized(bool),
    CloseWindow,
    TrayAction(TrayAction),
    AnimTick(Instant),
    ExpireToast(Instant),
    LogoClick,
    OpenContextMenu(ui::ContextMenuTarget),
    ContextMenuSearchWasFocused(u64, bool),
    CloseContextMenu,
    OpenVolumeInput,
    VolumeInputChanged(String),
    CloseVolumeInput,
    SubmitVolumeInput,
    StartRadio(Track),
    CopyText(String),
    ContextMenuInside,
    QueueRatingBusy,
    ContextMenuScrolled { generation: u64, offset: f32, playlist_visible: bool },
    ContextMenuPlaylistHover { panel: bool, hovered: bool },
    ContextMenuPlaylistSibling,
    ContextMenuPlaylistLeave(Instant),
    EscapeOverlay { captured: bool },
    TitleSearchArrow { down: bool, captured: bool },
    SubmitTitleSearch,
    TitleSearchPointer,
    TitleSuggestionPointer(Option<iced::Point>),
    TitleSearchFocusChanged(bool),
    RemoveTitleSearchHistory(String),
    AddTrackToPlaylist {
        playlist_id: String,
        track_id: String,
    },
    PlaylistItemAdded(String, Result<(), String>),
    RemoveHistoryEntry(HistoryKey),
    DeletePlaylist(String),
    OpenCoverViewer,
    CloseCoverViewer,
    OpenCurrentAlbum,
    DismissToast,
    ToggleLoopPoint,
    MoveLoopPoint(u64, seek::LoopMarker, f64),
    FocusPlayerRail(seek::RailKind),
    SubscribeDone(String, bool, Result<(), String>),
    AlbumRated(String, Option<String>, Result<(), String>),
    Drag,
    DragResize(window::Direction),
    Scroll(List, usize, f32),
    Resize(window::Id, Size),
    Moved(window::Id, Point),
    Rescaled(window::Id),
    Focus(window::Id, bool),
    Minimized(bool),
    Tab(bool),
    ArtistFocusPointer,
    RevealSidebar(f32),
    RevealSettingsPicker(f32),
    FocusSettingsPicker(iced::widget::Id),
    KeyboardShortcut(Box<Message>),
    Dismiss,
    Opened(window::Id),
    #[cfg(windows)]
    Hwnd(isize),
}

const LIKED_SNAPSHOT_TTL: Duration = Duration::from_secs(300);
// Объем страницы меняется между ответами. Ограничиваем и число запросов, и объем данных.
const MAX_LIKED_CONTINUATIONS: usize = 256;
const MAX_PLAYLIST_ROWS: usize = 50_000;
const MAX_STALLED_LIKED_PAGES: usize = 4;
const MAX_HIDDEN_LIKED_PAGES: usize = 60;
const YOUTUBE_LIKES_DISCONNECTED: &str = "YouTube Music is not connected";

fn disconnected_liked_response(disconnected: bool, request: &entity_state::Request) -> Option<entity_state::Response> {
    (disconnected && matches!(request, entity_state::Request::LikedSongs { .. }))
        .then(|| entity_state::Response::liked(request.identity(), Err(YOUTUBE_LIKES_DISCONNECTED.into())))
}

#[test]
fn disconnected_likes_keep_imported_tracks_without_an_online_snapshot() {
    let mut entity = entity_state::EntityState::default();
    entity.set_electron_youtube_likes(vec![catalog::ElectronSyncLikedTrack {
        id: "testaudioA0".into(),
        title: "Imported track".into(),
        youtube_liked: true,
        ..Default::default()
    }]);
    let request = entity.open_liked_songs().unwrap();
    assert!(disconnected_liked_response(false, &request).is_none());
    assert!(entity.finish(disconnected_liked_response(true, &request).unwrap()));
    assert_eq!(entity.track(entity_view::TrackList::LikedSongs, 0).unwrap().id, "testaudioA0");
    assert!(!entity.liked_projection().1);

    let continuation = entity_state::Request::LikedSongs {
        identity: request.identity(),
        continuation: Some("fixture-cursor".into()),
        call: CatalogCall::new(),
        refresh: false,
    };
    assert!(disconnected_liked_response(true, &continuation).is_some());
    let playlist = entity.open_playlist("PLfixture".into(), "Playlist".into()).unwrap();
    assert!(disconnected_liked_response(true, &playlist).is_none());
}

#[derive(Default)]
struct LikedHydrationCounts {
    pages: usize,
    stalled_pages: usize,
    rpc_rows: usize,
    unparsed: usize,
    duplicate: usize,
    unique_targets: usize,
    disabled: usize,
    unavailable: usize,
    reported: Option<usize>,
    committed: bool,
    recovered: bool,
    failed: bool,
}

#[derive(Clone, Debug)]
struct LikedRatingResult {
    id: String,
    generation: u64,
    seq: u64,
    status: LikeStatus,
    row: Option<Box<EntityTrack>>,
    result: Result<(), String>,
}

#[derive(Default)]
struct LikedHydration {
    canonical: Option<Arc<catalog::PlaylistPage>>,
    canonical_complete: bool,
    stamp: Option<liked_mirror::Stamp>,
    pending: Option<Box<liked_mirror::Saved>>,
    head: Option<liked_mirror::Head>,
    resumed: bool,
    force: bool,
    protect_import: bool,
    mirror_unreadable: bool,
    checkpoint: Option<(usize, String)>,
    last_pairs: Vec<(String, String)>,
    aliases: Vec<(String, String)>,
    incoming_aliases: Vec<(String, String)>,
    supplement: Option<CatalogCall>,
    call: Option<CatalogCall>,
    waiting: Option<entity_state::Identity>,
    page: Option<catalog::PlaylistPage>,
    snapshot: Option<LikedSnapshot>,
    has_authoritative_snapshot: bool,
    first_preview: Option<Arc<catalog::PlaylistPage>>,
    cursors: HashSet<String>,
    ids: HashSet<String>,
    targets: HashSet<String>,
    changed_during_read: bool,
    counts: LikedHydrationCounts,
}

struct LikedSnapshot {
    loaded_at: Instant,
    page: Arc<catalog::PlaylistPage>,
    authoritative: bool,
}

fn like_time_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

impl LikedHydration {
    fn resume(&mut self, head: &liked_mirror::Head) -> Option<String> {
        let saved = *self.pending.take()?;
        if !saved.stamp.as_ref()?.matches(head, saved.page.tracks.len(), now_secs()) || self.changed_during_read {
            return None;
        }
        let progress = saved.progress?;
        if !(1..=MAX_LIKED_CONTINUATIONS).contains(&progress.pages)
            || progress.cursor.trim().is_empty()
            || progress.rpc_rows > MAX_PLAYLIST_ROWS || progress.rpc_rows < saved.page.tracks.len()
        {
            return None;
        }
        if progress.native_browse != self.call.as_ref().is_some_and(CatalogCall::native_liked_cursor) {
            return None;
        }
        self.ids = saved.page.tracks.iter().map(|row| row.track.id.clone()).collect();
        self.targets = progress.targets.into_iter().collect();
        self.incoming_aliases = saved.aliases;
        self.checkpoint = Some((saved.page.tracks.len(), progress.cursor.clone()));
        self.counts.pages = progress.pages;
        self.counts.rpc_rows = progress.rpc_rows;
        self.counts.unique_targets = self.targets.len();
        self.counts.unavailable = saved.page.unavailable_count;
        self.page = Some(saved.page);
        self.resumed = true;
        self.cursors.insert(progress.cursor.clone());
        Some(progress.cursor)
    }

    fn cached(&self) -> Option<(&Instant, &Arc<catalog::PlaylistPage>, bool)> {
        self.snapshot.as_ref().map(|snapshot| (&snapshot.loaded_at, &snapshot.page, snapshot.authoritative))
    }

    fn cache_snapshot(&mut self, page: Arc<catalog::PlaylistPage>, authoritative: bool) {
        self.has_authoritative_snapshot |= authoritative;
        self.snapshot = Some(LikedSnapshot { loaded_at: Instant::now(), page, authoritative });
    }

    fn is_fresh(&self) -> bool {
        self.call.is_none() && !self.changed_during_read
            && self.cached().is_some_and(|(loaded_at, _, _)| loaded_at.elapsed() < LIKED_SNAPSHOT_TTL)
    }

    fn append_page(&mut self, read: catalog::LikedPageRead) -> Result<Option<String>, String> {
        let catalog::LikedPageRead { page: mut next, rpc_rows, reported, targets } = read;
        if rpc_rows > MAX_PLAYLIST_ROWS.saturating_sub(self.counts.rpc_rows) {
            return Err("Liked Songs library limit reached".into());
        }
        self.counts.pages += 1;
        if self.counts.pages == 1 {
            self.counts.reported = reported;
        }
        // Счетчик API описывает цели оценки. В списке считаем строки по ID воспроизведения.
        next.track_count = None;
        self.counts.rpc_rows += rpc_rows;
        self.counts.unparsed += rpc_rows.saturating_sub(next.tracks.len());
        self.counts.unavailable = self.counts.unavailable.saturating_add(next.unavailable_count);
        let token = next.continuation.take().filter(|token| !token.trim().is_empty());
        let parsed = next.tracks.len();
        let has_unavailable = next.unavailable_count > 0;
        self.last_pairs.clear();
        if parsed == targets.len() {
            for (row, target) in next.tracks.iter().zip(&targets) {
                let id = &row.track.id;
                if target != id { self.incoming_aliases.push((id.clone(), target.clone())); }
                if token.is_some() { self.last_pairs.push((id.clone(), target.clone())); }
            }
        }
        next.tracks.retain(|row| self.ids.insert(row.track.id.clone()));
        self.counts.duplicate += parsed - next.tracks.len();
        self.counts.disabled += next.tracks.iter().filter(|row| row.is_available == Some(false)).count();
        self.targets.extend(targets);
        // У одной записи бывают разные цели оценки. Новая цель тоже означает прогресс.
        if next.tracks.is_empty() && self.targets.len() == self.counts.unique_targets {
            self.counts.stalled_pages += 1;
        } else {
            self.counts.stalled_pages = 0;
        }
        self.counts.unique_targets = self.targets.len();
        if let Some(page) = self.page.as_mut() {
            page.tracks.extend(next.tracks);
            page.unavailable_count = page.unavailable_count.saturating_add(next.unavailable_count);
        } else {
            self.page = Some(next);
        }
        if let Some(token) = token.as_ref() {
            // Пропуски без идентификаторов могут занимать несколько страниц подряд.
            let stalled_limit = if has_unavailable { MAX_HIDDEN_LIKED_PAGES } else { MAX_STALLED_LIKED_PAGES };
            if self.counts.pages > MAX_LIKED_CONTINUATIONS
                || self.counts.stalled_pages >= stalled_limit
                || !self.cursors.insert(token.clone())
            {
                return Err("Liked Songs continuation stopped before the end".into());
            }
        }
        Ok(token)
    }

    fn cancel(&mut self) {
        if let Some(call) = self.supplement.take() { call.cancel(); }
        if let Some(call) = self.call.take() {
            call.cancel();
        }
        *self = Self::default();
    }

    fn take_snapshot(&mut self, baseline: usize, reached_end: bool) -> Option<(Arc<catalog::PlaylistPage>, bool)> {
        let page = self.page.take()?;
        let observed_targets = self.counts.unique_targets.saturating_add(page.unavailable_count);
        let enough_rows = match self.counts.reported {
            Some(expected) => observed_targets >= expected,
            None => page.tracks.len() >= baseline,
        };
        let confirmed_count = !page.tracks.is_empty() || page.unavailable_count != 0 || self.counts.reported == Some(0);
        let keep_import = std::mem::take(&mut self.protect_import) && page.tracks.len() < baseline;
        let authoritative = reached_end && !self.changed_during_read && !keep_import
            && self.counts.unparsed == 0 && enough_rows && confirmed_count;
        (authoritative || !page.tracks.is_empty()).then_some((Arc::new(page), authoritative))
    }
}

#[test]
fn migration_preserves_prior_likes_when_reported_total_also_shrinks() {
    let mut state = LikedHydration { protect_import: true, ..Default::default() };
    state.append_page(liked_response_fixture(&["one"], None, 1)).unwrap();
    assert!(!state.take_snapshot(2, true).unwrap().1);
}

#[cfg(test)]
fn liked_response_fixture(ids: &[&str], cursor: Option<&str>, total: usize) -> catalog::LikedPageRead {
    let page = catalog::PlaylistPage {
        id: "LM".into(), title: "Liked Songs".into(), description: None, author: None, thumb_url: None,
        owned: true, is_pinned: None, feedback: Default::default(), track_count: Some(total), unavailable_count: 0, year: None, duration: None, privacy: None,
        tracks: ids.iter().map(|id| EntityTrack::new(crate::catalog::EntityTrackData {
            track: Track::from_saved_catalog((*id).into(), (*id).into(), "Artist".into()),
            artists: vec![], artist_ids: vec![], album: None, album_id: None, playlist_id: None, audio_playlist_id: None,
            duration: None, views: None, is_popular: false, like_status: None, is_available: None,
        })).collect(),
        continuation: cursor.map(str::to_owned),
    };
    catalog::LikedPageRead {
        page, rpc_rows: ids.len(), reported: Some(total),
        targets: ids.iter().map(|id| (*id).into()).collect(),
    }
}

#[test]
fn liked_restart_only_resumes_matching_fresh_progress() {
    let first = liked_response_fixture(&["testaudioA0"], Some("second"), 2);
    let head = liked_mirror::Head::from(&first);
    let mut state = LikedHydration::default();
    let pending = liked_mirror::Saved {
        authoritative: false,
        dates: Default::default(), aliases: Vec::new(), page: first.page,
        stamp: Some(liked_mirror::Stamp { head: head.clone(), checked: now_secs(), count: 1 }),
        progress: Some(liked_mirror::Progress { native_browse: false, cursor: "second".into(), pages: 1,
            targets: vec!["testaudioA0".into()], rpc_rows: 1 }),
    };
    state.pending = Some(Box::new(pending.clone()));
    let other = liked_response_fixture(&["testaudioB1"], Some("second"), 2);
    assert!(state.resume(&liked_mirror::Head::from(&other)).is_none());
    let mut other_transport = pending.clone();
    other_transport.progress.as_mut().unwrap().native_browse = true;
    state.pending = Some(Box::new(other_transport));
    assert!(state.resume(&head).is_none());
    let mut broken = pending.clone();
    broken.progress.as_mut().unwrap().cursor = " ".into();
    state.pending = Some(Box::new(broken));
    assert!(state.resume(&head).is_none());
    state.pending = Some(Box::new(pending));
    assert_eq!(state.resume(&head).as_deref(), Some("second"));
    state.counts.reported = Some(2);
    state.append_page(liked_response_fixture(&["testaudioB1"], None, 2)).unwrap();
    let (page, authoritative) = state.take_snapshot(0, true).unwrap();
    assert!(authoritative);
    assert_eq!(page.tracks.len(), 2);
}

#[test]
fn liked_merge_shares_rows_until_a_rating_changes() {
    let source = Arc::new(liked_response_fixture(&["online"], None, 1).page);
    let fallback = liked_response_fixture(&["online", "offline"], None, 2).page;
    let mut merged = entity_state::preserve_youtube_liked_rows(Arc::clone(&source), Some(&fallback));
    assert!(std::ptr::eq(&*source.tracks[0], &*merged.tracks[0]));
    assert!(std::ptr::eq(&*fallback.tracks[1], &*merged.tracks[1]));
    let rows = &mut Arc::make_mut(&mut merged).tracks;
    rows[0].like_status = Some("DISLIKE".into());
    assert_eq!(source.tracks[0].like_status, None);
    assert_eq!(rows[0].like_status.as_deref(), Some("DISLIKE"));
    assert!(std::ptr::eq(&*fallback.tracks[1], &*rows[1]));
    assert_eq!(rows.remove(1).into_track(), fallback.tracks[1].track);
    assert_eq!(rows.remove(0).into_track(), source.tracks[0].track);
}

#[test]
fn liked_hydration_deduplicates_cursor_pages_and_keeps_rows_before_cycles() {
    let response = liked_response_fixture;
    let mut hydration = LikedHydration::default();
    assert_eq!(hydration.append_page(response(&["first", "duplicate"], Some("second"), 3)).unwrap().as_deref(), Some("second"));
    assert_eq!(hydration.append_page(response(&["duplicate", "third"], None, 2)).unwrap(), None);
    assert_eq!(hydration.counts.duplicate, 1);
    let (complete, authoritative) = hydration.take_snapshot(0, true).unwrap();
    assert!(authoritative);
    let ids: Vec<_> = complete.tracks.iter().map(|row| row.track.id.as_str()).collect();
    assert_eq!(ids, ["first", "duplicate", "third"]);
    assert_eq!(hydration.counts.reported, Some(3));
    assert!(complete.track_count.is_none());
    assert!(complete.continuation.is_none());

    let mut hydration = LikedHydration::default();
    assert!(hydration.append_page(response(&["first"], Some("cycle"), 3)).is_ok());
    assert!(hydration.append_page(response(&["second", "third"], Some("cycle"), 3)).is_err());
    let (recovered, authoritative) = hydration.take_snapshot(0, false).unwrap();
    assert!(!authoritative);
    assert_eq!(recovered.tracks.len(), 3);
    assert!(recovered.continuation.is_none());
}

#[test]
fn liked_hydration_finishes_small_pages_beyond_the_old_limit() {
    let mut state = LikedHydration::default();
    for index in 0..92 {
        let id = format!("row{index}");
        let cursor = (index < 91).then(|| format!("next{index}"));
        let page = liked_response_fixture(&[&id], cursor.as_deref(), 92);
        assert_eq!(state.append_page(page).unwrap(), cursor);
    }
    let (page, authoritative) = state.take_snapshot(0, true).unwrap();
    assert!(authoritative);
    assert_eq!(page.tracks.len(), 92);
    assert_eq!(page.tracks.last().unwrap().track.id, "row91");
}

#[test]
fn liked_hydration_stops_rotating_cursors_without_losing_the_previous_rows() {
    let mut state = LikedHydration::default();
    state.append_page(liked_response_fixture(&["one"], Some("second"), 2)).unwrap();
    state.append_page(liked_response_fixture(&["one"], Some("duplicate"), 2)).unwrap();
    state.append_page(liked_response_fixture(&[], Some("empty"), 2)).unwrap();
    let mut alias = liked_response_fixture(&["one"], Some("alias"), 2);
    alias.targets[0] = "second-rating".into();
    state.append_page(alias).unwrap();
    assert_eq!(state.counts.stalled_pages, 0);
    for n in 1..=MAX_STALLED_LIKED_PAGES {
        let cursor = format!("cursor{n}");
        let page = liked_response_fixture(&["one"], Some(&cursor), 2);
        assert_eq!(state.append_page(page).is_err(), n == MAX_STALLED_LIKED_PAGES);
    }
    let (page, authoritative) = state.take_snapshot(0, false).unwrap();
    assert!(!authoritative);
    assert_eq!(page.tracks.len(), 1);
}

#[test]
fn liked_hydration_honors_hard_limits_without_trusting_reported_totals() {
    let mut state = LikedHydration::default();
    state.counts.pages = MAX_LIKED_CONTINUATIONS;
    let page = liked_response_fixture(&["track"], Some("overflow"), usize::MAX);
    assert!(state.append_page(page).is_err());
    let mut state = LikedHydration::default();
    state.counts.rpc_rows = MAX_PLAYLIST_ROWS - 1;
    let page = liked_response_fixture(&["one", "two"], None, usize::MAX);
    assert!(state.append_page(page).is_err());
    assert!(state.page.is_none());
    let last = liked_response_fixture(&["last"], Some("end"), 1);
    assert!(state.append_page(last).is_ok());
    assert_eq!(state.append_page(liked_response_fixture(&[], None, 1)).unwrap(), None);
    assert_eq!(state.counts.rpc_rows, MAX_PLAYLIST_ROWS);
}

#[test]
fn unavailable_only_pages_cannot_extend_the_sync_forever() {
    let mut state = LikedHydration::default();
    for index in 1..=MAX_HIDDEN_LIKED_PAGES {
        let cursor = format!("hidden{index}");
        let mut read = liked_response_fixture(&[], Some(&cursor), 100);
        read.page.unavailable_count = 1;
        assert_eq!(state.append_page(read).is_err(), index == MAX_HIDDEN_LIKED_PAGES);
    }
}

#[test]
fn liked_hydration_counts_rating_targets_separately_from_playable_rows() {
    let response = liked_response_fixture;
    let mut hydration = LikedHydration::default();
    hydration.append_page(response(&["one", "two"], Some("next"), 5)).unwrap();
    let mut aliases = response(&["two", "three"], None, 2);
    aliases.targets[0] = "alias-for-two".into();
    hydration.append_page(aliases).unwrap();
    assert_eq!(hydration.counts.unique_targets, 4);
    let (recovered, authoritative) = hydration.take_snapshot(3, true).unwrap();
    assert!(!authoritative);
    assert_eq!(recovered.tracks.len(), 3);
    assert!(!recovered.tracks.iter().any(|row| row.track.id == "alias-for-two"));

    let mut hydration = LikedHydration::default();
    let mut aliases = response(&["one", "one"], None, 2);
    aliases.targets[1] = "alias-for-one".into();
    hydration.append_page(aliases).unwrap();
    let (complete, authoritative) = hydration.take_snapshot(0, true).unwrap();
    assert!(authoritative);
    assert_eq!(complete.tracks.len(), 1);

    let mut hydration = LikedHydration::default();
    let mut shared_target = response(&["one", "two"], None, 2);
    shared_target.targets = vec!["shared".into(), "shared".into()];
    hydration.append_page(shared_target).unwrap();
    assert_eq!(hydration.counts.unique_targets, 1);
    let (recovered, authoritative) = hydration.take_snapshot(0, true).unwrap();
    assert!(!authoritative);
    assert_eq!(recovered.tracks.len(), 2);

    let mut hydration = LikedHydration::default();
    let mut unavailable = response(&["one", "one"], None, 3);
    unavailable.targets[1] = "alias-for-one".into();
    unavailable.page.unavailable_count = 1;
    hydration.append_page(unavailable).unwrap();
    let (complete, authoritative) = hydration.take_snapshot(0, true).unwrap();
    assert!(authoritative);
    assert_eq!(entity_state::liked_collection_counts(&complete, [true, false, false], [true; 3]), (1, 1));
}

#[test]
fn cold_liked_hydration_keeps_the_entire_short_chain_as_a_reusable_snapshot() {
    let mut hydration = LikedHydration::default();
    let ids = (0..4181).map(|index| format!("id-{index}")).collect::<Vec<_>>();
    for (index, batch) in ids.chunks(100).enumerate() {
        let rows = batch.iter().map(String::as_str).collect::<Vec<_>>();
        let cursor = format!("page-{index}");
        hydration.append_page(liked_response_fixture(&rows, Some(&cursor), 4522)).unwrap();
    }
    for (index, batch) in ids[..292].chunks(100).enumerate() {
        let rows = batch.iter().map(String::as_str).collect::<Vec<_>>();
        let cursor = format!("aliases-{index}");
        let mut read = liked_response_fixture(&rows, (index < 2).then_some(cursor.as_str()), 4522);
        read.targets = rows.iter().map(|id| format!("alternate-{id}")).collect();
        hydration.append_page(read).unwrap();
    }
    assert_eq!(hydration.counts.rpc_rows, 4473);
    assert_eq!(hydration.counts.duplicate, 292);
    assert_eq!(hydration.counts.unique_targets, 4473);
    let (snapshot, authoritative) = hydration.take_snapshot(0, true).unwrap();
    assert!(!authoritative);
    assert_eq!(hydration.counts.reported, Some(4522));
    assert!(snapshot.track_count.is_none());
    assert_eq!(entity_state::liked_collection_counts(&snapshot, [true, false, false], [true; 3]), (4181, 0));
    assert_eq!(snapshot.tracks.len(), 4181);
    assert_eq!(snapshot.tracks.last().unwrap().track.id, "id-4180");
    hydration.cache_snapshot(snapshot, false);
    assert!(hydration.is_fresh());
    let (_, reopened, authoritative) = hydration.cached().unwrap();
    assert!(!authoritative);
    assert_eq!(reopened.tracks.len(), 4181);
}

#[test]
fn incomplete_liked_refresh_releases_superseded_snapshot_and_keeps_import_guard() {
    let mut hydration = LikedHydration::default();
    assert!(!hydration.has_authoritative_snapshot);
    let complete = Arc::new(liked_response_fixture(&["unchanged", "missing"], None, 2).page);
    let obsolete = Arc::downgrade(&complete);
    hydration.cache_snapshot(complete, true);

    let next = Arc::new(liked_response_fixture(&["unchanged"], None, 2).page);
    let (_, complete, _) = hydration.cached().unwrap();
    let recovered = entity_state::preserve_youtube_liked_rows(next, Some(complete));
    hydration.cache_snapshot(recovered, false);

    assert!(obsolete.upgrade().is_none());
    assert!(hydration.has_authoritative_snapshot);
    let (_, retained, authoritative) = hydration.cached().unwrap();
    assert!(!authoritative);
    assert_eq!(retained.tracks[1].track.id, "missing");

    hydration.cancel();
    assert!(hydration.cached().is_none());
    assert!(!hydration.has_authoritative_snapshot);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WaveStartPhase {
    Recommendations(u64),
    SoundCloud(u64),
    Yandex(u64),
    Playback(u64),
}

struct WaveStart {
    id: String,
    phase: WaveStartPhase,
}

impl WaveStart {
    fn take_if_phase(slot: &mut Option<Self>, phase: WaveStartPhase) -> Option<String> {
        if slot.as_ref().is_some_and(|start| start.phase == phase) {
            slot.take().map(|start| start.id)
        } else {
            None
        }
    }
}

#[test]
fn wave_start_ignores_stale_requests_and_uses_the_playback_generation() {
    let mut pending = Some(WaveStart { id: "station".into(), phase: WaveStartPhase::Recommendations(8) });
    assert_eq!(WaveStart::take_if_phase(&mut pending, WaveStartPhase::Recommendations(7)), None);
    assert_eq!(WaveStart::take_if_phase(&mut pending, WaveStartPhase::SoundCloud(8)), None);
    let id = WaveStart::take_if_phase(&mut pending, WaveStartPhase::Recommendations(8)).unwrap();
    pending = Some(WaveStart { id, phase: WaveStartPhase::Playback(15) });
    assert_eq!(WaveStart::take_if_phase(&mut pending, WaveStartPhase::Playback(14)), None);
    assert_eq!(WaveStart::take_if_phase(&mut pending, WaveStartPhase::Playback(15)).as_deref(), Some("station"));
    assert!(pending.is_none());
}

struct SuggestedRequest {
    pending: Vec<(sc_radio::Source, CatalogCall)>,
    replace: bool,
    capacity: usize,
    provider_limit: usize,
    error: Option<String>,
}

impl SuggestedRequest {
    fn new(providers: impl Iterator<Item = sc_radio::Source>, replace: bool, capacity: usize) -> Self {
        let pending: Vec<_> = providers.map(|source| (source, CatalogCall::new())).collect();
        Self {
            provider_limit: capacity.div_ceil(pending.len().max(1)),
            pending,
            replace,
            capacity,
            error: None,
        }
    }

    fn receive(&mut self, source: sc_radio::Source, error: Option<&str>) -> bool {
        let Some(index) = self.pending.iter().position(|(active, _)| *active == source) else {
            return false;
        };
        self.pending.swap_remove(index);
        if self.error.is_none() {
            self.error = error.map(str::to_owned);
        }
        true
    }

    fn cancel(self) {
        for (_, call) in self.pending {
            call.cancel();
        }
    }
}

fn suggested_protected_rows(visible: Option<Range<usize>>, existing: usize) -> usize {
    // Сохраняем верхнюю строку просмотра и все над ней, оставляя место новым рекомендациям ниже.
    // Конец диапазона включает запас для обложек и не определяет позицию прокрутки.
    visible.map_or(0, |rows| rows.start).saturating_add(1).min(existing)
}

#[test]
fn suggested_request_finishes_sources_independently_and_rejects_repeated_replies() {
    use sc_radio::Source::{SoundCloud, YouTube};
    let mut request = SuggestedRequest::new([YouTube, SoundCloud].into_iter(), true, 200);
    assert_eq!(request.provider_limit, 100);
    assert!(request.receive(SoundCloud, None));
    assert_eq!(request.pending.len(), 1);
    assert!(!request.receive(SoundCloud, Some("duplicate")));
    assert!(request.error.is_none());
    assert!(request.receive(YouTube, Some("failed")));
    assert!(request.pending.is_empty());
    assert_eq!(request.error.as_deref(), Some("failed"));
}

#[test]
fn suggested_late_providers_mix_after_the_scroll_anchor() {
    const CLOUD_FIRST: &str = "https://soundcloud.com/fixture/cloud-first";
    const CLOUD_SECOND: &str = "https://soundcloud.com/fixture/cloud-second";
    let track = |id: &str| Track::from_saved_catalog(id.into(), id.into(), "Fixture artist".into());
    assert_eq!(suggested_protected_rows(None, 0), 0);
    for (visible, anchor) in [(Some(0..18), 1), (Some(7..23), 8), (None, 1)] {
        let mut suggestions: Vec<_> = (0..24).map(|i| track(&format!("yt-{i}"))).collect();
        let preserved = suggestions[..anchor].to_vec();
        let protected = suggested_protected_rows(visible.clone(), suggestions.len());
        suggestions.extend([track(CLOUD_FIRST), track(CLOUD_SECOND)]);
        sc_radio::interleave_tail(&mut suggestions, protected, |_| false);
        assert_eq!(suggestions[anchor].id, CLOUD_FIRST);

        let protected = suggested_protected_rows(visible, suggestions.len());
        suggestions.extend([track("yandex:1"), track("yandex:2")]);
        sc_radio::interleave_tail(&mut suggestions, protected, |_| false);
        assert_eq!(suggestions[..anchor], preserved[..]);
        assert_eq!(
            suggestions[anchor..anchor + 6].iter().map(|track| track.id.as_str()).collect::<Vec<_>>(),
            [CLOUD_FIRST, "yandex:1", &format!("yt-{anchor}"),
                CLOUD_SECOND, "yandex:2", &format!("yt-{}", anchor + 1)],
        );
    }
}

struct Deck {
    release: release_check::State,
    update_job: Option<release_check::Job>,
    theme: Theme,
    #[allow(dead_code)]
    logo: Handle,
    prefs: Preferences,
    saved: Preferences,
    last_volume: f32,
    page: Page,
    page_instance: u64,
    next_page_instance: u64,
    nav_history: Vec<NavigationEntry>,
    search: SearchState,
    search_instance: Option<u64>,
    outgoing_search: Option<Box<SearchState>>,
    search_focused: bool,
    artist_keyboard_focus_visible: bool,
    title_suggestions_dismissed: bool,
    title_suggestion_selected: Option<usize>,
    title_motion: ui::SuggestionMotion,
    entity: EntityState,
    home: HomeState,
    home_pages_loaded: usize,
    home_requested_tokens: Vec<String>,
    home_call: Option<CatalogCall>,
    home_feedback_pending: Option<(u64, CatalogCall)>,
    collection_pin_pending: Option<(u64, CatalogCall)>,
    collection_pin_sequence: u64,
    collection_pin_reads: CollectionPinReads,
    discovery: DiscoveryState,
    releases_seq: u64,
    wave_seq: u64,
    wave_refresh: discovery_view::WaveRefresh,
    wave_request_auth_epoch: u64,
    wave_youtube_epoch: Option<u64>,
    wave_curate_seq: u64,
    wave_curate_calls: Vec<CatalogCall>,
    library_seq: u64,
    library_call: Option<CatalogCall>,
    library_more: Option<catalog::LibraryFeed>,
    library_stalled: u8,
    local_seq: u64,
    local_folder_revision: u64,
    local_electron_folder: Option<PathBuf>,
    local_track_metadata: Arc<HashMap<String, catalog::ElectronLocalTrackMetadata>>,
    user: Option<UserInfo>,
    yt_auth_epoch: Arc<AtomicU64>,
    yt_auth_pending: bool,
    yt_disconnected: bool,
    yt_browser_attempt: Option<browser::LoginAttempt>,
    electron_sync_epoch: Arc<AtomicU64>,
    playlists: Vec<Playlist>,
    active_playlist_id: Option<String>,
    creating_playlist: bool,
    renaming_playlist: Option<(String, String)>,
    playlist_changes: playlist_changes::Pending,
    sidebar_seq: u64,
    playlist_renames_pending: HashSet<String>,
    sidebar_playlists_loading: bool,
    sidebar_overlay_anim: f32,
    new_playlist_name: String,
    user_menu_open: bool,
    liked_index: LikedIndex,
    sc_likes: sc_likes::State,
    sc_import: Vec<sc_likes::LikedTrack>,
    sc_local_sync: Option<Arc<AtomicBool>>,
    liked_ids_cache: HashSet<String>,
    skip_likes_import: bool,
    liked_hydration: LikedHydration,
    sc_connected: bool,
    sc_refreshing: bool,
    sc_cache_loading: bool,
    sc_local_cache_error: bool,
    sc_recheck_at: Option<Instant>,
    sc_sign_in: sc_auth::SignInState,
    sc_options_open: bool,
    browser_picker: Option<browser::Picker>,
    sc_browser_attempt: Option<browser::LoginAttempt>,
    sc_default_browser: Option<browser::DefaultChoice>,
    sc_integrated_browser: Option<PathBuf>,
    sc_username: Option<String>,
    sc_draft: sc_auth::Draft,
    yandex_connected: bool,
    yandex_likes: yandex_likes::State,
    yandex_auth_revision: u64,
    yandex_token_input: String,
    yandex_updating: bool,
    settings_confirm: Option<SettingsAction>,
    electron_syncing: bool,
    electron_sync_status: Option<String>,
    shelf_glides: HashMap<usize, f32>,
    history_store: HistoryStore,
    profile_writer: Option<profile_writer::Writer>,
    profile_shutdown_saved: bool,
    pending_queue_save: Option<u64>,
    history_recorded_gen: Option<u64>,
    history_clock: history_store::ListenedTime,
    history_started_key: Option<HistoryKey>,
    listening_dirty: bool,
    stream_cache: StreamCache,
    next_stream_prefetch: Option<NextStreamPrefetch>,
    stream_hover: Option<StreamHover>,
    stream_hover_timer: bool,
    prefetched_targets: Vec<String>,
    prepared_target: Option<String>,
    cache_epoch: u64,
    clearing_cache: bool,
    resolve_retried: bool,
    consecutive_failures: FailureStreak,
    stream_retried: Option<u64>,
    active_origin: Option<Arc<stream_disk::Origin>>,
    retry_paused: bool,
    overrides: LocalOverrides,
    override_availability: OverrideAvailability,
    override_workers: Arc<tokio::sync::Semaphore>,
    override_playback: Option<(u64, OverridePlayback)>,
    restoring_overrides: bool,
    track_artist_ids: HashMap<String, String>,
    track_artist_credits: HashMap<String, TrackArtistCredits>,
    track_album_ids: HashMap<String, String>,
    collection_seq: u64,
    collection_call: Option<CatalogCall>,
    release_hovered: Option<String>,
    release_art_hovered: Option<String>,
    right_panel_visible: bool,
    wave_saved_right_panel: Option<(RightPanel, bool)>,
    right_panel: RightPanel,
    queue_source_yt: bool,
    queue_source_sc: bool,
    queue_source_ya: bool,
    recommendations: Vec<Track>,
    recommendations_loading: bool,
    recommendations_seq: u64,
    recommendations_for: Option<String>,
    suggested_request: Option<SuggestedRequest>,
    suggested_advance: Option<u64>,
    ambient_source_revision: u64,
    ambient_rendering: bool,
    album_blur: Option<(String, Option<album_blur::AlbumBlur>)>,
    ambient_rendered: Option<(u64, pictures::AmbientBlur)>,
    ambient_failed: Option<((u64, pictures::AmbientBlur), u8)>,
    ambient_waiting: bool,
    ambient_prev: Option<Handle>,
    ambient_fade: f32,
    wave_autoplay_pending: bool,
    wave_start: Option<WaveStart>,
    soundcloud_station_seq: u64,
    soundcloud_station_loading: bool,
    yandex_station_seq: u64,
    yandex_station_call: Option<CatalogCall>,
    yandex_station: Option<yandex_radio::Station>,
    lyrics: Option<LyricsData>,
    lyrics_mode: lyrics_view::LyricsMode,
    lyrics_desc_expanded: bool,
    lyrics_loading: bool,
    lyrics_error: Option<String>,
    lyrics_for_id: Option<String>,
    lyrics_seq: u64,
    lyrics_call: Option<CatalogCall>,
    comments: Option<catalog::CommentsPage>,
    comments_call: Option<CatalogCall>,
    comments_cursors: HashSet<String>,
    comments_error: Option<String>,
    comments_for_id: Option<String>,
    comments_seq: u64,
    lyrics_expanded: bool,
    eq_open: bool,
    loop_range: Option<(f64, f64)>,
    context_menu: Option<ui::ContextMenuState>,
    context_menu_playlists_open: bool,
    context_menu_playlist_leave: Option<Instant>,
    context_menu_restore_search_focus: bool,
    context_menu_generation: u64,
    context_menu_playlist_hover: [bool; 2],
    volume_input_open: bool,
    volume_input_text: String,
    volume_input_edited: bool,
    seeking: bool,
    hidden_to_tray: bool,
    last_title_click: Option<(Instant, Point)>,
    cover_viewer: Option<ui::CoverViewerState>,
    toast: Option<ui::ToastState>,
    toast_until: Option<Instant>,
    anim_phase: f32,
    rating_spinner_phase: f32,
    route_slide: Option<RouteSlide>,
    album_reveal: Option<(u64, Instant)>,
    right_panel_anim: f32,
    eq_anim: f32,
    cover_viewer_anim: f32,
    context_menu_anim: f32,
    context_submenu_anim: f32,
    toast_anim: f32,
    last_anim_tick: std::cell::Cell<Option<Instant>>,
    sidebar_anim_width: f32,
    sidebar_motion: anim::PanelMotion,
    right_motion: anim::Motion,
    last_scroll_at: Instant,
    logo_click_times: Vec<Instant>,
    frame_times_ms: VecDeque<f32>,
    view_times_us: std::cell::RefCell<VecDeque<u32>>,
    queue_hover: ui::QueueHover,
    track_hover: ui::QueueHover,
    queue_scroll: queue_gesture::Scroll,
    queue_geometry: ui::QueueGeometryCache,
    track_picture_retry_at: Option<Instant>,
    queue_picture_turn: bool,
    entity_hovered_row: Option<usize>,
    artist_credit_sequence: u64,
    artist_credit_call: Option<CatalogCall>,
    runtime_status: runtime_deps::RuntimeStatus,
    runtime_banner_dismissed: bool,
    runtime_downloading: bool,
    qa: Option<qa_driver::QaRunner>,
    queue: PlaybackQueue<Track>,
    queue_load_failed: bool,
    revision: u64,
    offsets: [usize; 2],
    width: f32,
    height: f32,
    cache: pictures::Cache,
    generation: u64,
    pending_generation: Option<u64>,
    remote_resolves: stream_resolve::RemoteResolves,
    picker: bool,
    focused: bool,
    notice: Option<String>,
    sidebar_collapsed: bool,
    transport: Transport,
    phase: Phase,
    position: f64,
    duration: Option<f64>,
    preview: Option<f64>,
    seek_hover: Option<u64>,
    equalizer: EqualizerState,
    equalizer_view: equalizer_view::ViewState,
    equalizer_revision: u64,
    equalizer_save_due: Option<Instant>,
    equalizer_saved_revision: u64,
    spectrum: Vec<f32>,
    spectrum_key: Option<(u64, u64)>,
    seek_nonce: u64,
    buffered: Option<(f64, f64)>,
    // Последний действительный output rate: пустой кадр спектра не меняет АЧХ и ось частот.
    spectrum_rate: u32,
    frames: pictures::NyanAnimation,
    frame: usize,
    motion: bool,
    minimized: bool,
    sample_time: Instant,
    window_id: Option<window::Id>,
    maximized: bool,
    quit_on_close: bool,
    force_quit: bool,
    pending_shared_track: Option<(Track, Option<f64>, u64, Instant)>,
    tray: Option<TrayController>,
    #[cfg(windows)]
    native_hwnd: isize,
    #[cfg(windows)]
    handoff_window_registered: bool,
    #[cfg(windows)]
    media: Option<media::Session>,
}

impl Deck {
    fn new(
        inputs: Result<Vec<Track>, String>,
        mut prefs: Preferences,
        qa: Option<qa_driver::QaRunner>,
    ) -> (Self, Task<Message>) {
        let equalizer = preferences::equalizer_path()
            .map_or_else(EqualizerState::default, |path| EqualizerState::read(&path));
        let qa_active = qa.is_some();
        let without_yandex = qa_active && std::env::var("GOYMUSIC_QA_NO_YANDEX").as_deref() == Ok("1");
        if without_yandex {
            prefs.yandex_enabled = false;
        }
        let (profile_writer, profile_writes) = if qa_active {
            (None, Task::none())
        } else {
            match profile_writer::Writer::start() {
                Ok((writer, responses)) => (Some(writer), Task::run(responses, Message::ProfileWriteCompleted)),
                Err(_) => (None, Task::none()),
            }
        };
        let initial_volume = if qa_active { 0.0 } else { prefs.volume };
        let (transport, rx) = Transport::start(initial_volume);
        transport.send(Command::Normalization(prefs.normalization_enabled));
        transport.send(Command::Equalizer(equalizer.bands.clone()));
        let startup = prefs.window.sanitized();
        let (width, height) = startup.viewport(prefs.appearance.interface_scale.factor());
        let (queue, queue_links, notice) = if qa_driver::live_soundcloud() {
            (PlaybackQueue::new(), QueueLinks::default(), None)
        } else { restore_queue() };
        let phase = if queue.current_id().is_some() {
            Phase::Ended
        } else {
            Phase::Empty
        };

        #[cfg(windows)]
        let quit_on_close = (!cfg!(feature = "standalone") && release_check::restarted()) || windows::parse_quit_on_close_flag(std::env::args());
        #[cfg(not(windows))]
        let quit_on_close = false;

        let runtime_status = runtime_deps::inspect();
        let tray = TrayController::start(ICON, tray_labels(prefs.appearance.language)).ok();

        let mut liked_index = LikedIndex::new();
        let (mut liked_ids_cache, skip_likes_import) = if prefs.privacy.mirror_likes { load_liked_cache() } else { Default::default() };
        // Старый список ID не различает аккаунты. После миграции ждем подтверждения канала.
        if liked_cache_path().is_some_and(|path| path.with_file_name("youtube-library").is_dir()) {
            liked_ids_cache.clear();
        }
        if !liked_ids_cache.is_empty() {
            liked_index.hydrate_ids(liked_ids_cache.iter().cloned());
        }
        let sc_import = if prefs.privacy.mirror_likes && !skip_likes_import && prefs.soundcloud_enabled
                && sc_auth::account_id().is_none() {
                queue_root().and_then(|root| sc_likes::electron_snapshot(&root).ok()).unwrap_or_default()
            } else { Vec::new() };
        let mut history_store = HistoryStore::load();
        if !qa_active {
            let _ = history_store.expire_and_save(prefs.privacy, now_secs(), None);
        }
        let initial_folder = prefs
            .local_folder
            .clone()
            .or_else(local_library::default_songs_folder);
        let overrides = LocalOverrides::load_with_songs_dir(LocalOverrides::default_path(), initial_folder.clone());

        let mut discovery = DiscoveryState::default();
        discovery.wave_curate_moods = wave_curate::saved_moods(&prefs.wave_curated_moods);
        discovery.local_folder = initial_folder.clone();
        discovery.history_load_issue = history_store.load_issue();

        let mut home = HomeState::default();
        home.loading = true;
        home.loading_since = Some(Instant::now());

        let mut prefs = prefs;
        let saved = prefs.clone();
        if qa_active {
            // 100% silent QA (0.0 muted / 0 dB) without overwriting the user's saved volume.
            prefs.volume = 0.0;
        }
        let sidebar_collapsed = prefs.sidebar_collapsed;
        let sidebar_anim_width = prefs.appearance.metrics(width, sidebar_collapsed).sidebar_width;
        let last_volume = saved.volume.max(0.05);
        let theme = ui::theme(prefs.appearance);
        let maximized = prefs.window.maximized;
        let radio_sources = prefs.radio_sources.effective(prefs.soundcloud_enabled, prefs.yandex_enabled);

        let mut state = Self {
            release: release_check::State::Idle,
            update_job: None,
            theme,
            logo: Handle::from_bytes(ICON),
            prefs,
            saved,
            last_volume,
            page: Page::Home,
            page_instance: 0,
            next_page_instance: 0,
            nav_history: Vec::new(),
            search: SearchState::default(),
            search_instance: None,
            outgoing_search: None,
            search_focused: false,
            artist_keyboard_focus_visible: false,
            title_suggestions_dismissed: false,
            title_suggestion_selected: None,
            title_motion: ui::SuggestionMotion::default(),
            entity: EntityState::default(),
            home,
            home_pages_loaded: 0,
            home_requested_tokens: Vec::new(),
            home_call: None,
            home_feedback_pending: None,
            collection_pin_pending: None,
            collection_pin_sequence: 0,
            collection_pin_reads: CollectionPinReads::default(),
            discovery,
            releases_seq: 0,
            wave_seq: 0,
            wave_refresh: discovery_view::WaveRefresh::default(),
            wave_request_auth_epoch: 0,
            wave_youtube_epoch: None,
            wave_curate_seq: 0,
            wave_curate_calls: Vec::new(),
            library_seq: 0,
            library_call: None,
            library_more: None,
            library_stalled: 0,
            local_seq: 0,
            local_folder_revision: 0,
            local_electron_folder: local_library::electron_songs_folder(),
            local_track_metadata: Arc::default(),
            user: None,
            yt_auth_epoch: Arc::new(AtomicU64::new(0)),
            yt_auth_pending: true,
            yt_disconnected: false,
            yt_browser_attempt: None,
            electron_sync_epoch: Arc::new(AtomicU64::new(0)),
            playlists: Vec::new(),
            active_playlist_id: None,
            creating_playlist: false,
            renaming_playlist: None,
            playlist_changes: playlist_changes::Pending::default(),
            sidebar_seq: 0,
            playlist_renames_pending: HashSet::new(),
            sidebar_playlists_loading: false,
            sidebar_overlay_anim: 1.0,
            new_playlist_name: String::new(),
            user_menu_open: false,
            liked_index,
            liked_ids_cache,
            skip_likes_import,
            sc_likes: sc_likes::State::default(),
            sc_import,
            sc_local_sync: None,
            liked_hydration: LikedHydration::default(),
            sc_connected: false,
            sc_refreshing: false,
            sc_cache_loading: false,
            sc_local_cache_error: false,
            sc_recheck_at: None,
            sc_sign_in: sc_auth::SignInState::Idle,
            sc_options_open: false,
            browser_picker: None,
            sc_browser_attempt: None,
            sc_default_browser: None,
            sc_integrated_browser: None,
            sc_username: None,
            sc_draft: sc_auth::Draft::default(),
            yandex_connected: false,
            yandex_likes: yandex_likes::State::default(),
            yandex_auth_revision: 0,
            yandex_token_input: String::new(),
            yandex_updating: false,
            settings_confirm: None,
            electron_syncing: true,
            electron_sync_status: None,
            shelf_glides: HashMap::new(),
            history_store,
            profile_writer,
            profile_shutdown_saved: false,
            pending_queue_save: None,
            history_recorded_gen: None,
            history_clock: Default::default(),
            history_started_key: None,
            listening_dirty: false,
            stream_cache: StreamCache::new(),
            next_stream_prefetch: None,
            stream_hover: None,
            stream_hover_timer: false,
            prefetched_targets: Vec::with_capacity(3),
            prepared_target: None,
            cache_epoch: 0,
            clearing_cache: false,
            resolve_retried: false,
            consecutive_failures: FailureStreak::default(),
            stream_retried: None,
            active_origin: None,
            retry_paused: false,
            overrides,
            override_availability: OverrideAvailability::default(),
            override_workers: Arc::new(tokio::sync::Semaphore::new(4)),
            override_playback: None,
            restoring_overrides: false,
            track_artist_ids: queue_links.artists,
            track_artist_credits: HashMap::new(),
            track_album_ids: queue_links.albums,
            collection_seq: 0,
            collection_call: None,
            release_hovered: None,
            release_art_hovered: None,
            right_panel_visible: true,
            wave_saved_right_panel: None,
            right_panel: RightPanel::Queue,
            queue_source_yt: radio_sources.youtube,
            queue_source_sc: radio_sources.soundcloud,
            queue_source_ya: radio_sources.yandex,
            recommendations: Vec::new(),
            recommendations_loading: false,
            recommendations_seq: 0,
            recommendations_for: None,
            suggested_request: None,
            suggested_advance: None,
            ambient_source_revision: 0,
            ambient_rendering: false,
            album_blur: None,
            ambient_rendered: None,
            ambient_failed: None,
            ambient_waiting: false,
            ambient_prev: None,
            ambient_fade: 1.0,
            wave_autoplay_pending: false,
            wave_start: None,
            soundcloud_station_seq: 0,
            soundcloud_station_loading: false,
            yandex_station_seq: 0,
            yandex_station_call: None,
            yandex_station: None,
            lyrics: None,
            lyrics_mode: lyrics_view::LyricsMode::default(),
            lyrics_desc_expanded: false,
            lyrics_loading: false,
            lyrics_error: None,
            lyrics_for_id: None,
            lyrics_seq: 0,
            lyrics_call: None,
            comments: None,
            comments_call: None,
            comments_cursors: HashSet::new(),
            comments_error: None,
            comments_for_id: None,
            comments_seq: 0,
            lyrics_expanded: false,
            eq_open: false,
            loop_range: None,
            context_menu: None,
            context_menu_playlists_open: false,
            context_menu_playlist_leave: None,
            context_menu_restore_search_focus: false,
            context_menu_generation: 0,
            context_menu_playlist_hover: [false; 2],
            volume_input_open: false,
            volume_input_text: String::new(),
            volume_input_edited: false,
            seeking: false,
            hidden_to_tray: false,
            last_title_click: None,
            cover_viewer: None,
            toast: None,
            toast_until: None,
            anim_phase: 0.0,
            rating_spinner_phase: 0.0,
            route_slide: None,
            album_reveal: None,
            right_panel_anim: 1.0,
            eq_anim: 1.0,
            cover_viewer_anim: 1.0,
            context_menu_anim: 1.0,
            context_submenu_anim: 0.0,
            toast_anim: 1.0,
            last_anim_tick: std::cell::Cell::new(None),
            sidebar_anim_width,
            sidebar_motion: anim::PanelMotion::at(sidebar_anim_width),
            right_motion: anim::Motion::at(1.0),
            last_scroll_at: Instant::now() - Duration::from_secs(1),
            logo_click_times: Vec::new(),
            frame_times_ms: VecDeque::with_capacity(256),
            view_times_us: std::cell::RefCell::new(VecDeque::with_capacity(256)),
            queue_hover: ui::QueueHover::default(),
            track_hover: ui::QueueHover::default(),
            queue_scroll: queue_gesture::Scroll::default(),
            queue_geometry: ui::QueueGeometryCache::default(),
            track_picture_retry_at: None,
            queue_picture_turn: true,
            entity_hovered_row: None,
            artist_credit_sequence: 0,
            artist_credit_call: None,
            runtime_status,
            runtime_banner_dismissed: false,
            runtime_downloading: false,
            qa,
            queue,
            queue_load_failed: notice.is_some(),
            revision: 0,
            offsets: [0; 2],
            width,
            height,
            cache: Default::default(),
            generation: 0,
            pending_generation: None,
            remote_resolves: stream_resolve::RemoteResolves::default(),
            picker: false,
            focused: true,
            notice,
            sidebar_collapsed,
            transport,
            phase,
            position: 0.0,
            duration: None,
            preview: None,
            seek_hover: None,
            equalizer,
            equalizer_view: Default::default(),
            equalizer_revision: 0,
            equalizer_save_due: None,
            equalizer_saved_revision: 0,
            spectrum: Vec::new(),
            spectrum_key: None,
            seek_nonce: 0,
            buffered: None,
            spectrum_rate: 48_000,
            frames: pictures::nyan_frames(),
            frame: 0,
            motion: animations_enabled(),
            minimized: false,
            sample_time: Instant::now(),
            window_id: None,
            maximized,
            quit_on_close,
            force_quit: false,
            pending_shared_track: None,
            tray,
            #[cfg(windows)]
            native_hwnd: 0,
            #[cfg(windows)]
            handoff_window_registered: false,
            #[cfg(windows)]
            media: None,
        };

        if !state.sc_import.is_empty() { state.sync_sc_likes_visibility(); }
        let open = match inputs {
            Ok(tracks) => state.append(tracks),
            Err(error) => {
                state.notice = Some(error);
                Task::none()
            }
        };
        let shared_login = electron_handoff::take_login();
        let sc_check_task = if let Some(tok) = load_service_token("sc_token.txt") {
            let cache = state.read_sc_cache(sc_auth::account_id().as_deref());
            Task::batch([cache, state.check_sc_token_task(sc_auth::Login::Restore(tok))])
        } else if let Some(login) = shared_login.filter(|_| state.prefs.soundcloud_enabled) {
            state.sc_sign_in = sc_auth::SignInState::Verifying;
            Task::perform(async move {
                tokio::task::spawn_blocking(move || sc_auth::accept_electron(login))
                    .await.unwrap_or(Err(sc_auth::SignInIssue::Verification))
            }, |result| Message::SoundCloudTokenChecked(result, false))
        } else {
            Task::none()
        };
        if qa_active && qa_driver::live_soundcloud() {
            let sync_task = state.sync_from_electron_task(true);
            let auth_task = state.check_auth_task();
            return (state, Task::batch([
                Task::run(rx, Message::Audio), sc_check_task, auth_task, sync_task,
            ]));
        }
        let auth_task = state.check_auth_task();
        let sync_task = state.sync_from_electron_task(true);
        let ya_status_task = if without_yandex { Task::none() } else { state.yandex_auth_status_task() };
        let scan_task = state.start_local_scan(initial_folder);
        let recs_task = if state.track().is_some() {
            state.fetch_recommendations(false)
        } else {
            Task::none()
        };
        let art_task = state.fetch_pictures();
        (
            state,
            Task::batch([
                Task::run(rx, Message::Audio),
                profile_writes,
                open,
                // Рекомендациям нужна выбранная сессия. Иначе при восстановлении очереди стартует второй клиент.
                auth_task.chain(recs_task),
                sync_task,
                ya_status_task,
                sc_check_task,
                scan_task,
                art_task,
            ]),
        )
    }

    fn track(&self) -> Option<&Track> {
        self.queue.current().map(|(_, track)| track)
    }

    fn title(&self) -> String {
        self.track()
            .map_or_else(|| "GoyMusic Deck".into(), |t| format!("{} | GoyMusic Deck", t.title))
    }

    fn can_go_back(&self) -> bool {
        let on_entity_page = matches!(
            self.page,
            Page::Catalog | Page::Playlist | Page::LikedSongs | Page::Entity
        );
        (on_entity_page && self.entity.is_open()) || !self.nav_history.is_empty()
    }

    fn requested_like_status(&self, id: &str) -> LikeStatus {
        match self.sc_likes.requested_rating(id) {
            Some(true) => LikeStatus::Like,
            Some(false) => LikeStatus::Indifferent,
            None => self.liked_index.status_of(id, None),
        }
    }

    fn current_like_status(&self) -> LikeStatus {
        let Some(track) = self.track() else {
            return LikeStatus::Indifferent;
        };
        self.requested_like_status(&track.id)
    }

    fn current_artist_id(&self) -> Option<String> {
        let track = self.track()?;
        self.matching_track_artist_id(track).map(str::to_owned)
    }

    fn matching_track_artist_id(&self, track: &Track) -> Option<&str> {
        self.track_credits_for(track)
            .and_then(|(_, ids)| ids.iter().flatten().next().map(String::as_str))
            .or_else(|| self.track_artist_ids.get(&track.id).map(String::as_str))
    }

    fn track_credits_for<'a>(&'a self, track: &Track) -> Option<(&'a [Option<String>], &'a [Option<String>])> {
        let credits = self.track_artist_credits.get(&track.id)?;
        track_credit_names_match(&credits.names, &track.artist).then_some((credits.names.as_slice(), credits.ids.as_slice()))
    }

    fn current_album_id(&self) -> Option<String> {
        let track = self.track()?;
        if let Some(id) = self.track_album_ids.get(&track.id) {
            return Some(id.clone());
        }
        self.home
            .page
            .sections
            .iter()
            .flat_map(|s| s.items.iter())
            .chain(discovery_view::release_slices(&self.discovery).flatten())
            .find(|i| i.id == track.id)
            .and_then(|i| i.album_id.clone())
    }

    fn record_track_credits(&mut self, track: &Track, artists: &[Option<String>], artist_ids: &[Option<String>]) {
        Self::store_track_credits(&mut self.track_artist_credits, &mut self.track_artist_ids, track, artists, artist_ids);
    }

    fn store_track_credits(
        entries: &mut HashMap<String, TrackArtistCredits>, legacy: &mut HashMap<String, String>,
        track: &Track, artists: &[Option<String>], artist_ids: &[Option<String>],
    ) {
        if !track.needs_catalog() { return; }
        use entity_view::LikedSource;
        let source = LikedSource::from_track_id(&track.id);
        let normalize_id = |id: &str| {
            let id = id.trim();
            if id.is_empty() { return None; }
            match source {
                LikedSource::SoundCloud => catalog::soundcloud_entity_url(id, catalog::SoundCloudEntityKind::Artist),
                LikedSource::YouTube if id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')) => {
                    Some(id.to_owned())
                }
                _ => None,
            }
        };
        if !track_credit_names_match(artists, &track.artist) {
            if !entries.contains_key(&track.id)
                && artists.iter().flatten().all(|name| name.trim().is_empty())
            {
                let mut ids = artist_ids.iter().flatten().filter_map(|id| normalize_id(id));
                if let Some(id) = ids.next().filter(|_| ids.next().is_none()) {
                    legacy.insert(track.id.clone(), id);
                }
            }
            return;
        }
        let mut ids: Vec<_> = artists.iter().enumerate().map(|(index, name)| {
            let _ = name.as_deref().filter(|name| !name.trim().is_empty())?;
            normalize_id(artist_ids.get(index)?.as_deref()?)
        }).collect();
        if ids.iter().any(Option::is_some) {
            if let Some(previous) = entries.get(&track.id).filter(|previous| previous.names == artists) {
                for (id, saved) in ids.iter_mut().zip(&previous.ids) {
                    if id.is_none() {
                        id.clone_from(saved);
                    }
                }
            }
            legacy.remove(&track.id);
            entries.insert(track.id.clone(), TrackArtistCredits { names: artists.to_vec(), ids });
        }
    }

    fn store_collection_metadata(
        artists: &mut HashMap<String, TrackArtistCredits>,
        legacy: &mut HashMap<String, String>,
        albums: &mut HashMap<String, String>,
        row: &EntityTrack,
    ) {
        Self::store_track_credits(artists, legacy, &row.track, &row.artists, &row.artist_ids);
        Self::store_track_album(albums, &row.track.id, row.album_id.as_deref());
    }

    fn record_album_id(&mut self, track_id: &str, album_id: Option<&str>) {
        Self::store_track_album(&mut self.track_album_ids, track_id, album_id);
    }

    fn store_track_album(entries: &mut HashMap<String, String>, track_id: &str, album_id: Option<&str>) {
        if let Some(id) = album_id.filter(|s| !s.trim().is_empty()) {
            if entries.get(track_id).is_none_or(|previous| previous != id) {
                entries.insert(track_id.to_owned(), id.to_owned());
            }
        }
    }

    fn open_context_menu(&mut self, mut target: ui::ContextMenuTarget) -> Task<Message> {
        if let ui::ContextMenuTarget::Track {
            track,
            artist_id,
            album_id,
            ..
        } = &mut target
        {
            if artist_id.is_none() {
                *artist_id = self.matching_track_artist_id(track).map(str::to_owned);
            }
            if album_id.is_none() {
                *album_id = self.track_album_ids.get(&track.id).cloned();
            }
        }
        let (x, y) = last_cursor_pos(self.width, self.height);
        if self.context_menu.is_none() {
            self.context_menu_restore_search_focus = self.search_focused;
        }
        self.search_focused = false;
        self.context_menu_anim = if self.motion { 0.0 } else { 1.0 };
        self.context_submenu_anim = 0.0;
        self.context_menu_playlists_open = false;
        self.context_menu_playlist_leave = None;
        self.context_menu_playlist_hover = [false; 2];
        self.context_menu_generation = self.context_menu_generation.wrapping_add(1);
        let generation = self.context_menu_generation;
        self.context_menu = Some(ui::ContextMenuState { target, x, y, generation, scroll_y: 0.0 });
        operation::is_focused(ui::search_id())
            .map(move |focused| Message::ContextMenuSearchWasFocused(generation, focused))
    }

    fn close_context_menu(&mut self) {
        self.context_menu = None;
        self.context_submenu_anim = 0.0;
        self.context_menu_restore_search_focus = false;
        self.context_menu_playlists_open = false;
        self.context_menu_playlist_leave = None;
        self.context_menu_playlist_hover = [false; 2];
    }

    fn ready(&self) -> bool {
        matches!(self.phase, Phase::Playing | Phase::Paused)
    }

    fn set_page(&mut self, page: Page) {
        self.set_page_inner(page, true);
    }

    fn remember_page(&mut self) {
        if self.nav_history.len() >= 50 {
            let removed = self.nav_history.remove(0);
            self.entity.discard(removed.instance);
            let instances = self.nav_history.iter().map(|entry| entry.instance)
                .chain([self.page_instance]).collect::<Vec<_>>();
            self.search.prune(&instances);
            if self.search_instance == Some(removed.instance) {
                self.search_instance = None;
            }
        }
        self.nav_history.push(NavigationEntry { page: self.page, instance: self.page_instance });
    }

    fn next_instance(&mut self) {
        self.next_page_instance = self.next_page_instance.wrapping_add(1);
        self.page_instance = self.next_page_instance;
    }

    fn leave_collection(&mut self) {
        self.entity.park(self.page_instance);
        self.entity_hovered_row = None;
        self.track_hover.set(None, Instant::now(), false);
        self.active_playlist_id = None;
    }

    fn set_page_inner(&mut self, page: Page, record_history: bool) {
        if self.page == Page::MyWave && page != Page::MyWave {
            self.cancel_wave_start();
            self.cancel_curated_mix();
            self.clear_yandex_genre();
        }
        if page == Page::MyWave || self.page == Page::MyWave {
            self.seek_hover = None;
        }
        self.close_context_menu();
        self.user_menu_open = false;
        if page == Page::History {
            if self.discovery.history_materialized {
                self.discovery.refresh_history_today(now_secs() / SECONDS_PER_DAY);
            } else {
                self.discovery.ensure_history(|| project_history(&self.history_store));
            }
        }
        let parked = self.entity.is_parked(self.page_instance);
        if self.page == page && !parked {
            return;
        }
        let without_tiles = |route| matches!(route, Page::Settings | Page::History | Page::Local | Page::LikedSongs | Page::Playlist);
        if without_tiles(self.page) && without_tiles(page) {
            self.cache.trim_inactive_tiles();
        }
        if self.page != Page::MyWave && page == Page::MyWave {
            self.wave_saved_right_panel = Some((self.right_panel, self.right_panel_visible));
            self.right_panel_visible = false;
            self.right_panel_anim = 0.0;
        } else if self.page == Page::MyWave && page != Page::MyWave {
            if let Some((panel, visible)) = self.wave_saved_right_panel.take() {
                self.right_panel = panel;
                self.right_panel_visible = visible;
                self.right_panel_anim = f32::from(visible);
            }
        }
        if self.page == Page::Settings {
            self.browser_picker = None;
            self.sc_draft = sc_auth::Draft::default();
        }
        if self.page == Page::NewReleases {
            self.discovery.releases_hovered = None;
            self.discovery.releases_artwork_hovered = None;
        }
        if self.page == Page::History {
            self.discovery.history_charts_open = false;
            self.discovery.history_chart_selected = None;
        }
        if self.page == Page::Catalog {
            self.search.pause();
        }
        if record_history && (parked || !matches!(self.page, Page::Entity | Page::Playlist | Page::LikedSongs)) {
            self.remember_page();
        }
        let was_equalizer = self.page == Page::Equalizer;
        self.page = page;
        self.next_instance();
        if page == Page::History {
            self.discovery.history_route = self.page_instance;
        }
        self.reset_spectrum();
        if was_equalizer || page == Page::Equalizer {
            self.transport.send(Command::Spectrum(page == Page::Equalizer));
        }
    }

    fn reset_navigation(&mut self) {
        self.search.reset_account();
        self.search_instance = None;
        self.outgoing_search = None;
        self.entity.clear();
        self.nav_history.clear();
        self.discovery.local_viewports.clear();
        self.discovery.history_viewports.clear();
        self.discovery.releases_viewports.clear();
        self.route_slide = None;
        self.set_page_inner(Page::Home, false);
    }

    fn restore_navigation_entry(&mut self, entry: NavigationEntry) {
        self.outgoing_search = None;
        self.set_page_inner(entry.page, false);
        self.page_instance = entry.instance;
        if entry.page == Page::History {
            self.discovery.history_route = entry.instance;
        }
        self.entity.resume(entry.instance);
        if let Some(page) = self.current_entity_page() {
            self.page = page;
        }
        if entry.page == Page::Catalog {
            if self.search_instance != Some(entry.instance) {
                self.outgoing_search = self.search.take_outgoing(entry.instance)
                    .or_else(|| self.search.searched.then(|| self.search.take_visible()));
                if !self.search.restore(entry.instance) {
                    self.search.query.clear();
                }
                self.results_reset();
            }
            self.search_instance = Some(entry.instance);
        }
        self.active_playlist_id = self.entity.current_playlist().map(|p| p.id.clone());
    }

    fn restore_content(&mut self) -> Task<Message> {
        if self.page == Page::Settings {
            return Self::soundcloud_default_browser_task();
        }
        if self.entity.is_open() {
            if self.page == Page::LikedSongs {
                self.sync_sc_likes_visibility();
            }
            let request = self.entity.resume_request().map(|request| self.load_entity(request)).unwrap_or_else(Task::none);
            Task::batch([request, self.restore_entity_scroll()])
        } else if self.page == Page::Catalog {
            let scroll = self.restore_search_scroll();
            Task::batch([self.resume_search_requests(), scroll])
        } else {
            Task::none()
        }
    }

    fn return_from_entity(&mut self) {
        if let Some(entry) = self.nav_history.pop() {
            self.restore_navigation_entry(entry);
        } else {
            self.set_page_inner(Page::Home, false);
            self.active_playlist_id = None;
        }
    }

    fn current_entity_page(&self) -> Option<Page> {
        self.entity.current_kind().map(|kind| match kind {
            entity_view::PageKind::Playlist => Page::Playlist,
            entity_view::PageKind::LikedSongs => Page::LikedSongs,
            _ => Page::Entity,
        })
    }

    fn reset_spectrum(&mut self) {
        self.spectrum.clear();
        self.spectrum_key = None;
    }

    fn sync_visibility(&self) {
        self.transport
            .send(Command::Visible(!self.minimized && !self.hidden_to_tray));
    }

    fn animating(&self) -> bool {
        self.prefs.nyan
            && self.motion
            && !self.minimized
            && !self.hidden_to_tray
            && self.track().is_some()
    }

    fn range(&self, list: List) -> Range<usize> {
        self.range_for(list, &self.search)
    }

    fn range_for(&self, list: List, search: &SearchState) -> Range<usize> {
        let len = match list {
            List::Queue => self.queue.len(),
            List::Results => search.visible_track_count(),
        };
        let visible = ((self.height / ROW).ceil() as usize + 2).min(128);
        let start = self.offsets[list as usize]
            .saturating_sub(1)
            .min(len.saturating_sub(1));
        start..(start + visible).min(len)
    }

    fn soundcloud_search_task<T: Send + 'static>(
        call: CatalogCall,
        work: impl FnOnce(CatalogCall) -> Result<T, String> + Send + 'static,
        on_finish: impl FnOnce(Result<T, String>) -> Message + Send + 'static,
    ) -> Task<Message> {
        Task::perform(
            async move {
                let worker_call = call.clone();
                let worker = tokio::task::spawn_blocking(move || work(worker_call));
                match tokio::time::timeout(Duration::from_secs(14), worker).await {
                    Ok(result) => result.map_err(|_| "SoundCloud search failed".to_owned()).and_then(|r| r),
                    Err(_) => {
                        call.cancel();
                        Err("SoundCloud search timed out".to_owned())
                    }
                }
            },
            on_finish,
        )
    }

    fn open_soundcloud_page(&mut self, url: Option<String>) {
        self.close_context_menu();
        if self.qa.is_some() { return; }
        let Some(url) = url else { return; };
        #[cfg(windows)]
        let launcher = "explorer.exe";
        #[cfg(target_os = "macos")]
        let launcher = "open";
        #[cfg(not(any(windows, target_os = "macos")))]
        let launcher = "xdg-open";
        if std::process::Command::new(launcher).arg(url).spawn().is_err() {
            self.notice = Some(match self.prefs.appearance.language {
                Language::Ru => "Не удалось открыть SoundCloud".to_owned(),
                Language::En => "Couldn't open SoundCloud".to_owned(),
            });
        }
    }

    fn startup_catalog_task<T: Send + 'static>(
        epoch: &Arc<AtomicU64>,
        read: impl FnMut(CatalogCall) -> Result<T, String> + Send + 'static,
        finished: impl Fn(u64, Result<T, String>) -> Message + Send + 'static,
    ) -> Task<Message> {
        let epoch = Arc::clone(epoch);
        let generation = epoch.load(Ordering::Relaxed);
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    catalog::retry_startup_read(|| epoch.load(Ordering::Relaxed) == generation, read)
                })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r)
            },
            move |result| finished(generation, result),
        )
    }

    fn youtube_write<T: Send + 'static>(
        &self,
        work: impl FnOnce(CatalogCall) -> Result<T, String> + Send + 'static,
        finish: impl FnOnce(Result<T, String>) -> Message + Send + 'static,
    ) -> Task<Message> {
        let epoch = Arc::clone(&self.yt_auth_epoch);
        let generation = epoch.load(Ordering::Relaxed);
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    if epoch.load(Ordering::Relaxed) != generation {
                        return Err(catalog::CANCELLED.into());
                    }
                    work(CatalogCall::new())
                })
                .await
                .map_err(|_| "YouTube Music action failed".to_owned())
                .and_then(|r| r)
            },
            move |result| Message::YouTubeWriteDone(generation, Box::new(finish(result))),
        )
    }

    fn signed_out_notice(language: Language) -> &'static str {
        match language {
            Language::En => "Signed out locally. Shared Electron auth file was kept untouched.",
            Language::Ru => "Локальный выход выполнен. Общий файл авторизации Electron не затронут.",
        }
    }

    fn check_auth_task(&self) -> Task<Message> {
        Self::startup_catalog_task(&self.yt_auth_epoch, catalog::load_auth, Message::AuthChecked)
    }

    fn invalidate_youtube_home(&mut self) {
        self.playlist_renames_pending.clear();
        self.playlist_changes = playlist_changes::Pending::default();
        self.sidebar_seq = self.sidebar_seq.wrapping_add(1);
        if let Some(call) = self.library_call.take() { call.cancel(); }
        self.library_seq = self.library_seq.wrapping_add(1);
        self.library_more = None;
        self.library_stalled = 0;
        self.discovery.reset_library_window();
        self.discovery.library_items.clear();
        self.discovery.library_songs.clear();
        self.discovery.refresh_library_order();
        self.discovery.library_loading = false;
        self.discovery.library_error = None;
        self.cancel_stream_prefetch();
        self.discard_prepared();
        self.prefetched_targets.clear();
        self.stream_cache.clear();
        progressive::clear();
        if let Some((_, call)) = self.home_feedback_pending.take() { call.cancel(); }
        if let Some((_, call)) = self.collection_pin_pending.take() { call.cancel(); }
        self.collection_pin_reads.cancel_all();
        self.wave_seq = self.wave_seq.wrapping_add(1);
        self.wave_refresh = discovery_view::WaveRefresh::default();
        self.discovery.wave_stations.clear();
        self.discovery.wave_selected_id = None;
        self.discovery.wave_loading = false;
        self.cancel_collection();
        if reset_youtube_home(&mut self.home) {
            if let Some(call) = self.home_call.take() { call.cancel(); }
            self.home_requested_tokens.clear();
            self.home_pages_loaded = 0;
            self.shelf_glides.clear();
        }
    }

    fn request_next_home_page(&mut self) -> Task<Message> {
        if self.home.source != HomeSource::YouTube || self.home.loading || self.home.updating {
            return Task::none();
        }
        let Some(token) = self.home.page.continuation.clone().filter(|s| !s.trim().is_empty()) else {
            return Task::none();
        };
        if self.home_requested_tokens.contains(&token) {
            return Task::none();
        }
        self.home_requested_tokens.push(token.clone());
        self.fetch_home(self.home.source, Some(token))
    }

    fn fetch_home(&mut self, source: HomeSource, continuation: Option<String>) -> Task<Message> {
        self.home.generation = self.home.generation.wrapping_add(1).max(1);
        let seq = self.home.generation;
        let append = continuation.is_some();
        self.home.updating = append;
        self.home.loading = !append;
        self.home.error = None;
        self.home.append_failed = false;
        if !append {
            self.home.loading_since = Some(Instant::now());
            self.home_requested_tokens.clear();
        }
        let epoch = Arc::clone(&self.yt_auth_epoch);
        let generation = epoch.load(Ordering::Relaxed);
        let call = CatalogCall::for_home();
        if let Some(previous) = self.home_call.replace(call.clone()) { previous.cancel(); }
        Task::perform(
            catalog::home_read(
                call,
                move || source != HomeSource::YouTube || epoch.load(Ordering::Relaxed) == generation,
                move |call| {
                    let token = continuation.clone();
                    async move {
                        tokio::task::spawn_blocking(move || match source {
                            HomeSource::YouTube => catalog::get_home_sections(token, call),
                            HomeSource::Yandex => catalog::yandex_get_home(call),
                        }).await.map_err(|e| e.to_string()).and_then(|r| r)
                    }
                },
            ),
            move |res| Message::HomeLoaded(seq, generation, source, append, res),
        )
    }

    fn youtube_home_menu_card(&self, scope: home_view::MenuScope)
        -> Option<(&HomeItem, Option<&catalog::HomeFeedback>)>
    {
        if self.page != Page::Home || self.home.source != HomeSource::YouTube
            || self.page_instance != scope.route || self.yt_auth_epoch.load(Ordering::Relaxed) != scope.auth_epoch
        {
            return None;
        }
        let card = self.home.menu_card(scope.slot)?;
        (!matches!(card.0.source.as_deref(), Some("soundcloud" | "yandex"))).then_some(card)
    }

    fn home_menu_action(&mut self, menu_id: u64, action: home_view::MenuAction) -> Task<Message> {
        use home_view::MenuAction;
        let Some(menu) = self.context_menu.as_ref().filter(|menu| menu.generation == menu_id) else {
            return Task::none();
        };
        let ui::ContextMenuTarget::YouTubeHome(scope) = &menu.target else { return Task::none(); };
        let scope = *scope;
        let Some((item, feedback)) = self.youtube_home_menu_card(scope) else {
            self.close_context_menu();
            return Task::none();
        };
        let item = item.clone();
        let token = if let MenuAction::Feedback(action) = action {
            if self.user.is_none() || self.yt_auth_pending || self.home.loading || self.home_feedback_pending.is_some() || self.collection_pin_pending.is_some() {
                return Task::none();
            }
            feedback.and_then(|feedback| feedback.token(action, item.is_pinned)).cloned()
        } else { None };
        self.close_context_menu();
        match action {
            MenuAction::PlayNow if home_view::card_play_action(&item).is_some() =>
                self.open_home_item(item, true),
            MenuAction::OpenItem => self.open_home_item(item, false),
            MenuAction::OpenAlbum => {
                let Some(id) = item.album_id else { return Task::none(); };
                let request = self.entity.open_album(id);
                self.open_entity_page(request, Page::Entity)
            }
            MenuAction::OpenPlaylist => {
                let Some(id) = item.playlist_id else { return Task::none(); };
                self.update(Message::Entity(entity_view::Message::OpenPlaylist { id, title: item.title }))
            }
            MenuAction::Feedback(action) => {
                let Some(token) = token else { return Task::none(); };
                let call = CatalogCall::new();
                self.home_feedback_pending = Some((menu_id, call.clone()));
                let epoch = Arc::clone(&self.yt_auth_epoch);
                let title = item.title;
                Task::perform(async move {
                    tokio::task::spawn_blocking(move || {
                        epoch.load(Ordering::Relaxed) == scope.auth_epoch && catalog::send_home_feedback(token, call)
                    }).await.unwrap_or(false)
                }, move |success| Message::HomeFeedbackDone { menu: menu_id, scope, action, title: title.clone(), success })
            }
            _ => Task::none(),
        }
    }

    fn collection_pin_offer(&self) -> Option<(entity_state::CollectionPinTarget<'_>, bool, Option<&catalog::HomeFeedbackToken>)> {
        let target = self.entity.collection_pin_target()?;
        let matching = self.home.page.sections.iter().filter(|_| self.home.source == HomeSource::YouTube)
            .flat_map(|section| section.items.iter().enumerate().map(move |(index, item)| (item, section.feedback.get(&index))))
            .filter(|(item, _)| collection_pin_home_matches(item, target.id, target.alias, target.album));
        let mut pinned = target.pinned;
        let mut home_pin = None;
        let mut home_unpin = None;
        for (item, feedback) in matching {
            pinned |= item.is_pinned;
            if let Some(feedback) = feedback {
                if item.is_pinned {
                    home_unpin = home_unpin.or_else(|| feedback.token(catalog::HomeFeedbackAction::Unpin, true));
                } else {
                    home_pin = home_pin.or_else(|| feedback.token(catalog::HomeFeedbackAction::Pin, false));
                }
            }
        }
        let enabled = self.user.is_some() && !self.yt_auth_pending && self.collection_pin_pending.is_none()
            && self.home_feedback_pending.is_none();
        let token = enabled.then(|| target.feedback.token(collection_pin_action(pinned), pinned)
            .or(if pinned { home_unpin } else { home_pin })).flatten();
        Some((target, pinned, token))
    }

    fn collection_pin_state(&self) -> Option<(bool, bool)> {
        self.collection_pin_offer().map(|(_, pinned, token)| (pinned, token.is_some()))
    }

    fn toggle_collection_pin(&mut self) -> Task<Message> {
        let Some((target, pinned, Some(token))) = self.collection_pin_offer() else { return Task::none(); };
        let token = token.clone();
        let next = CollectionPinRequest {
            seq: self.collection_pin_sequence.wrapping_add(1).max(1),
            epoch: self.yt_auth_epoch.load(Ordering::Relaxed),
            id: target.id.to_owned(), alias: target.alias.map(str::to_owned),
            album: target.album, title: target.title.to_owned(), pinned: !pinned,
        };
        self.collection_pin_sequence = next.seq;
        let call = CatalogCall::new();
        self.collection_pin_pending = Some((next.seq, call.clone()));
        let epoch = Arc::clone(&self.yt_auth_epoch);
        let expected = next.epoch;
        Task::perform(async move {
            tokio::task::spawn_blocking(move || {
                epoch.load(Ordering::Relaxed) == expected && catalog::send_home_feedback(token, call)
            }).await.unwrap_or(false)
        }, move |success| Message::CollectionPinDone(next.clone(), success))
    }

    fn collection_pin_feedback_task(&mut self, request: CollectionPinRequest) -> Task<Message> {
        let call = self.collection_pin_reads.start(&request);
        let epoch = Arc::clone(&self.yt_auth_epoch);
        let expected = request.epoch;
        let id = request.id.clone();
        let album = request.album;
        Task::perform(async move {
            tokio::task::spawn_blocking(move || {
                if epoch.load(Ordering::Relaxed) != expected { return None; }
                if album { catalog::get_album(id, call).ok().map(|detail| detail.feedback) }
                else { catalog::get_playlist_tracks(id, Some(1), None, call).ok().map(|page| page.feedback) }
            }).await.ok().flatten()
        }, move |feedback| Message::CollectionPinFeedback(request.clone(), feedback))
    }

    fn fetch_releases(&mut self) -> Task<Message> {
        self.releases_seq = self.releases_seq.wrapping_add(1).max(1);
        let seq = self.releases_seq;
        self.discovery.releases_loading = true;
        self.discovery.releases_error = None;
        self.fetch_discovery_page(seq, self.yt_auth_epoch.load(Ordering::Relaxed), catalog::DiscoveryFeed::new(false))
    }

    fn fetch_discovery_page(&self, seq: u64, epoch: u64, feed: catalog::DiscoveryFeed) -> Task<Message> {
        let mixed = feed.mixed;
        let first = feed.first();
        let generation = feed.generation;
        Task::perform(async move {
            tokio::task::spawn_blocking(move || feed.read())
                .await.map_err(|error| error.to_string()).and_then(|r| r).map(Box::new)
        }, move |result| Message::DiscoveryPage { seq, mixed, first, epoch, generation, result })
    }

    fn sync_radio_sources(&mut self) {
        let sources = self.prefs.radio_sources.effective(
            self.prefs.soundcloud_enabled, self.prefs.yandex_enabled,
        );
        self.queue_source_yt = sources.youtube;
        self.queue_source_sc = sources.soundcloud;
        self.queue_source_ya = sources.yandex;
    }

    fn set_radio_sources(&mut self, sources: preferences::RadioSources) {
        self.prefs.radio_sources = if sources.youtube || sources.soundcloud || sources.yandex {
            sources
        } else {
            preferences::RadioSources::default()
        };
        self.sync_radio_sources();
        self.save();
    }

    fn update_queue_radio_sources(&mut self, sources: preferences::RadioSources) -> Task<Message> {
        let before = (self.queue_source_yt, self.queue_source_sc, self.queue_source_ya);
        self.set_radio_sources(sources);
        if before == (self.queue_source_yt, self.queue_source_sc, self.queue_source_ya) {
            return Task::none();
        }
        self.fetch_recommendations(true)
    }

    fn yandex_suggested_state(&self) -> (bool, bool) {
        use sc_radio::Source;
        let selected = self.queue_source_ya;
        let involved = selected
            || self.track().is_some_and(|track| Source::from_track(track) == Source::Yandex)
            || self.suggested_request.as_ref().is_some_and(|request| {
                request.pending.iter().any(|(source, _)| *source == Source::Yandex)
            })
            || self.recommendations.iter().any(|track| Source::from_track(track) == Source::Yandex);
        (selected, self.prefs.yandex_enabled && self.yandex_connected && involved)
    }

    fn resync_yandex_suggested(&mut self, previous: (bool, bool)) -> Task<Message> {
        let current = self.yandex_suggested_state();
        if current == previous { return Task::none(); }
        if !current.1 {
            self.recommendations.retain(|track| sc_radio::Source::from_track(track) != sc_radio::Source::Yandex);
        }
        self.cancel_pending_recommendations();
        self.wave_autoplay_pending = false;
        self.fetch_recommendations(true)
    }

    fn wave_start_matches(&self, phase: WaveStartPhase) -> bool {
        self.wave_start.as_ref().is_some_and(|start| start.phase == phase)
    }

    fn finish_wave_start(&mut self, phase: WaveStartPhase) -> Option<String> {
        WaveStart::take_if_phase(&mut self.wave_start, phase)
    }

    fn cancel_wave_start(&mut self) {
        match self.wave_start.take().map(|start| start.phase) {
            Some(WaveStartPhase::SoundCloud(seq)) if seq == self.soundcloud_station_seq => {
                self.soundcloud_station_loading = false;
                self.soundcloud_station_seq = self.soundcloud_station_seq.wrapping_add(1);
            }
            Some(WaveStartPhase::Yandex(_)) => {
                if let Some(call) = self.yandex_station_call.take() { call.cancel(); }
            }
            Some(WaveStartPhase::Recommendations(seq)) if seq == self.recommendations_seq => {
                self.wave_autoplay_pending = false;
                self.invalidate_recommendations();
            }
            _ => {}
        }
    }

    fn play_wave_start(
        &mut self,
        id: String,
        play: impl FnOnce(&mut Self) -> Task<Message>,
    ) -> Task<Message> {
        let next = WaveStartPhase::Playback(self.generation + 1);
        self.wave_start = Some(WaveStart { id, phase: next });
        let task = play(self);
        if next != WaveStartPhase::Playback(self.generation) {
            let _ = self.finish_wave_start(next);
        }
        task
    }

    fn start_wave_recommendations(
        &mut self,
        id: String,
        seed: Option<Track>,
        playlist: Option<String>,
    ) -> Task<Message> {
        self.discovery.wave_active = false;
        self.wave_autoplay_pending = true;
        let task = self.request_recommendations(
            seed.as_ref().map(|track| track.id.clone()), playlist, seed, true, false,
        );
        if self.wave_autoplay_pending && self.recommendations_loading {
            self.wave_start = Some(WaveStart {
                id,
                phase: WaveStartPhase::Recommendations(self.recommendations_seq),
            });
        } else {
            self.wave_autoplay_pending = false;
        }
        task
    }

    fn start_soundcloud_station(&mut self, station_id: String) -> Task<Message> {
        if !self.sc_connected || !self.prefs.soundcloud_enabled {
            self.discovery.wave_active = false;
            self.show_toast(ui::ToastKind::Info, tr(self.prefs.appearance.language, "settings.sc_required"));
            return Task::none();
        }
        self.soundcloud_station_seq = self.soundcloud_station_seq.wrapping_add(1);
        self.soundcloud_station_loading = true;
        self.discovery.wave_active = false;
        self.discovery.wave_error = None;
        self.wave_autoplay_pending = false;
        self.cancel_pending_recommendations();
        let seq = self.soundcloud_station_seq;
        self.wave_start = Some(WaveStart { id: station_id.clone(), phase: WaveStartPhase::SoundCloud(seq) });
        let generation = self.generation;
        let connected = self.sc_connected;
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    let token = soundcloud_request_token(connected);
                    catalog::soundcloud_station_tracks(station_id, token, CatalogCall::new())
                })
                .await
                .map_err(|_| "Could not load SoundCloud station".to_owned())?
            },
            move |result| Message::SoundCloudStationLoaded(seq, generation, result),
        )
    }

    fn fetch_wave(&mut self) -> Task<Message> {
        self.wave_seq = self.wave_seq.wrapping_add(1).max(1);
        let seq = self.wave_seq;
        if let Some((genre, _)) = self.discovery.wave_yandex_genre.clone() {
            self.discovery.wave_loading = true;
            self.discovery.wave_error = None;
            return wave_provider("yandex-genre", seq, move || catalog::yandex_genre_stations(genre, CatalogCall::new()));
        }
        self.wave_request_auth_epoch = self.yt_auth_epoch.load(Ordering::Relaxed);
        let soundcloud_enabled = self.prefs.soundcloud_enabled;
        let yandex_enabled = self.prefs.yandex_enabled;
        self.wave_refresh = discovery_view::WaveRefresh::start(
            &mut self.discovery.wave_stations, soundcloud_enabled, yandex_enabled,
        );
        self.discovery.wave_loading = true;
        self.discovery.wave_error = None;
        let mut tasks = vec![self.fetch_discovery_page(seq, self.wave_request_auth_epoch, catalog::DiscoveryFeed::new(true))];
        if soundcloud_enabled {
            let connected = self.sc_connected;
            tasks.push(wave_provider("soundcloud", seq, move || {
                catalog::soundcloud_wave_stations(soundcloud_request_token(connected), CatalogCall::new())
            }));
        }
        if yandex_enabled {
            tasks.push(wave_provider("yandex", seq, || {
                catalog::get_my_wave(Some("yandex".to_owned()), None, CatalogCall::new())
            }));
        }
        Task::batch(tasks)
    }

    fn start_curated_mix(&mut self) -> Task<Message> {
        if self.page != Page::MyWave || self.discovery.wave_curate_building
            || self.discovery.wave_curate_moods.is_empty() || qa_driver::live_soundcloud()
        {
            return Task::none();
        }
        let auth_epoch = self.yt_auth_epoch.load(Ordering::Relaxed);
        if self.wave_youtube_epoch != Some(auth_epoch) {
            self.discovery.wave_curate_error = Some(if self.wave_refresh.pending_source("youtube") {
                "wave.curate_loading_stations"
            } else {
                "wave.curate_no_mixes"
            });
            if self.wave_request_auth_epoch != auth_epoch && !self.yt_auth_pending {
                return self.fetch_wave();
            }
            return Task::none();
        }
        let moods = self.discovery.wave_curate_moods.clone();
        let choices = wave_curate::pick_mixes(&moods, &self.discovery.wave_stations);
        if choices.is_empty() {
            self.discovery.wave_curate_error = Some(if self.wave_refresh.pending_source("youtube") {
                "wave.curate_loading_stations"
            } else {
                "wave.curate_no_mixes"
            });
            return Task::none();
        }
        self.cancel_wave_start();
        self.discovery.wave_curate_error = None;
        self.discovery.wave_curate_building = true;
        self.discovery.wave_curate_focus_index = discovery_view::CURATE_CANCEL_INDEX;
        self.wave_curate_seq = self.wave_curate_seq.wrapping_add(1).max(1);
        let seq = self.wave_curate_seq;
        let generation = self.generation;
        self.soundcloud_station_seq = self.soundcloud_station_seq.wrapping_add(1);
        self.soundcloud_station_loading = false;
        if self.wave_autoplay_pending {
            self.wave_autoplay_pending = false;
            self.invalidate_recommendations();
        }
        let mut requests = Vec::with_capacity(choices.len());
        for id in choices {
            let call = CatalogCall::new();
            self.wave_curate_calls.push(call.clone());
            requests.push((id, call));
        }
        let task = Task::perform(wave_curate::build(requests), move |built|
            Message::CuratedMixLoaded(seq, generation, auth_epoch, moods.clone(), built)
        );
        Task::batch([task, operation::focus(discovery_view::curate_focus_id(discovery_view::CURATE_CANCEL_INDEX))])
    }

    fn cancel_curated_mix(&mut self) {
        if self.discovery.wave_curate_building {
            self.wave_curate_seq = self.wave_curate_seq.wrapping_add(1);
            for call in self.wave_curate_calls.drain(..) {
                call.cancel();
            }
        }
        self.discovery.wave_curate_building = false;
        self.discovery.wave_curate_open = false;
        self.discovery.wave_curate_error = None;
    }

    fn close_curate_panel(&mut self) -> Task<Message> {
        self.cancel_curated_mix();
        if self.page == Page::MyWave {
            operation::focus(discovery_view::curate_launcher_id())
        } else {
            Task::none()
        }
    }

    fn move_curate_focus(&mut self, backwards: bool) -> Task<Message> {
        let controls = discovery_view::CURATE_BUILD_INDEX + 1;
        let mut next = self.discovery.wave_curate_focus_index % controls;
        for _ in 0..controls {
            next = (next + if backwards { controls - 1 } else { 1 }) % controls;
            if self.discovery.curate_control_enabled(next) {
                self.discovery.wave_curate_focus_index = next;
                let focus = operation::focus(discovery_view::curate_focus_id(next));
                if next < discovery_view::CURATE_CANCEL_INDEX {
                    let list_view = (self.height - 230.0).clamp(48.0, 280.0);
                    let y = if next == 0 { 0.0 } else { ((next as f32 + 1.0) * 36.0 - list_view).max(0.0) };
                    return operation::scroll_to(discovery_view::curate_list_id(),
                        operation::AbsoluteOffset { x: 0.0, y }).chain(focus);
                }
                return focus;
            }
        }
        Task::none()
    }

    fn reset_curated_mix_account(&mut self) {
        self.cancel_curated_mix();
        self.discovery.wave_curated = None;
        if self.discovery.wave_selected_id.as_deref() == Some(wave_curate::STATION_ID) {
            self.discovery.wave_selected_id = None;
            self.discovery.wave_active = false;
        }
        self.wave_youtube_epoch = None;
    }

    fn play_curated_mix(&mut self) -> Task<Message> {
        let Some(mix) = self.discovery.wave_curated.as_ref() else { return Task::none(); };
        let tracks: Vec<_> = mix.tracks.iter().filter(|track| self.playable_source(track)).cloned().collect();
        if tracks.is_empty() {
            self.discovery.wave_error = Some(tr(self.prefs.appearance.language, "wave.curate_empty").into());
            return Task::none();
        }
        self.discovery.wave_selected_id = Some(wave_curate::STATION_ID.into());
        self.discovery.wave_error = None;
        self.discovery.wave_active = true;
        self.play_wave_start(wave_curate::STATION_ID.into(), |deck|
            deck.play_collection(tracks, 0, Some(wave_curate::SOURCE_ID.into())))
    }

    fn read_sidebar_playlists(&mut self) -> Task<Message> {
        self.sidebar_seq = self.sidebar_seq.wrapping_add(1);
        let seq = self.sidebar_seq;
        self.playlist_changes.sidebar = Some(Vec::new());
        Self::startup_catalog_task(
            &self.yt_auth_epoch, catalog::get_playlists,
            move |generation, res| Message::PlaylistsLoaded(generation, seq, res),
        )
    }

    fn apply_playlist_change(&mut self, change: playlist_changes::Change) {
        change.sidebar(&mut self.playlists);
        if let Some(changes) = &mut self.playlist_changes.sidebar {
            changes.push(change.clone());
        }
        if self.discovery.library_view_tab == discovery_view::LibraryViewTab::Playlists {
            if !self.discovery.library_items.is_empty()
                || (self.page == Page::Library && self.library_call.is_none() && self.discovery.library_error.is_none())
            {
                change.library(&mut self.discovery.library_items);
                self.discovery.refresh_library_order();
            }
            if self.library_call.is_some() || self.library_more.is_some() {
                self.playlist_changes.library.push(change);
            }
        }
    }

    fn fetch_library(&mut self, tab: discovery_view::LibraryViewTab) -> Task<Message> {
        use catalog::LibraryList as List;
        use discovery_view::LibraryViewTab as Tab;
        if let Some(previous) = self.library_call.take() {
            previous.cancel();
        }
        self.playlist_changes.library.clear();
        self.library_more = None;
        self.library_stalled = 0;
        self.library_seq = self.library_seq.wrapping_add(1).max(1);
        self.discovery.reset_library_window();
        if self.discovery.library_view_tab != tab {
            self.discovery.library_items.clear();
            self.discovery.library_songs.clear();
        }
        self.discovery.library_view_tab = tab;
        self.discovery.refresh_library_order();
        let list = match tab {
            Tab::Playlists => List::Cards(LibraryTab::Playlists),
            Tab::Albums => List::Cards(LibraryTab::Albums),
            Tab::Artists => List::Cards(LibraryTab::Artists),
            Tab::Songs => List::Songs,
            Tab::Subscriptions => List::Subscriptions,
        };
        self.fetch_library_page(catalog::LibraryFeed::new(list), false)
    }

    fn fetch_library_page(&mut self, feed: catalog::LibraryFeed, append: bool) -> Task<Message> {
        let call = CatalogCall::new();
        self.library_call = Some(call.clone());
        self.discovery.library_loading = !append || self.discovery.library_count() == 0;
        self.discovery.library_error = None;
        let seq = self.library_seq;
        let epoch = self.yt_auth_epoch.load(Ordering::Relaxed);
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || feed.read(call))
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|result| result)
                    .map(Box::new)
            },
            move |result| Message::LibraryLoaded {
                seq,
                epoch,
                append,
                result,
            },
        )
    }

    fn more_library(&mut self, retry: bool) -> Task<Message> {
        if self.page != Page::Library
            || self.library_call.is_some()
            || (!retry
                && (self.discovery.library_error.is_some()
                    || !self.discovery.library_near_end(self.width, self.height)))
        {
            return Task::none();
        }
        let Some(feed) = self.library_more.as_ref() else {
            return Task::none();
        };
        if !feed.current() {
            self.discovery.library_songs.clear();
            self.discovery.library_items.clear();
            return self.fetch_library(self.discovery.library_view_tab);
        }
        self.fetch_library_page(feed.clone(), true)
    }


    fn start_local_scan(&mut self, folder: Option<PathBuf>) -> Task<Message> {
        self.local_seq = self.local_seq.wrapping_add(1).max(1);
        let seq = self.local_seq;
        if self.discovery.local_folder != folder {
            self.discovery.local_tracks = Vec::new();
            self.discovery.local_viewports.clear();
            self.discovery.local_view_generation = self.discovery.local_view_generation.wrapping_add(1);
        }
        self.discovery.local_folder = folder.clone();
        self.discovery.local_error = None;
        let Some(dir) = folder else {
            self.discovery.local_scanning = false;
            self.discovery.local_tracks.clear();
            return Task::none();
        };
        self.discovery.local_scanning = true;
        let dir_for_msg = dir.clone();
        let overrides = self.overrides.clone();
        let metadata = Arc::clone(&self.local_track_metadata);
        let linked_only = self.local_electron_folder.as_deref()
            .is_some_and(|source| local_library::same_folder(source, &dir));
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || local_library::project_local_tracks(
                    local_library::scan_local_folder(&dir), &overrides, &metadata, linked_only,
                ))
                    .await
                    .unwrap_or_default()
            },
            move |tracks| Message::LocalScanned(seq, Some(dir_for_msg.clone()), tracks),
        )
    }

    fn stop_yandex_stream(&mut self) {
        if self.next_stream_prefetch.as_ref().is_some_and(|job| yandex_collection::is_yandex_id(&job.target)) {
            self.cancel_stream_prefetch();
        }
        if self.prepared_target.as_deref().is_some_and(yandex_collection::is_yandex_id) { self.discard_prepared(); }
        self.prefetched_targets.retain(|id| !yandex_collection::is_yandex_id(id));
        self.stream_cache.clear_yandex();
        if self.yandex_station_call.is_some() { self.cancel_wave_start(); }
        self.leave_yandex_station(true);
        if self.track().is_some_and(|track| track.needs_catalog() && yandex_collection::is_yandex_id(&track.id))
            && !matches!(self.override_playback, Some((generation, OverridePlayback::Loaded | OverridePlayback::Checking))
                if generation == self.generation)
        {
            let _ = self.update(Message::Stop);
        }
    }

    fn yandex_ready(&self) -> bool {
        self.prefs.yandex_enabled && self.yandex_connected
    }

    fn playable_source(&self, track: &Track) -> bool {
        Self::can_play_source(track, self.sc_connected && self.prefs.soundcloud_enabled, self.yandex_ready(), &self.overrides)
    }

    fn can_play_source(track: &Track, soundcloud: bool, yandex: bool, overrides: &LocalOverrides) -> bool {
        if yandex_collection::is_yandex_id(&track.id) {
            return !track.needs_catalog() || overrides.binding(&track.id).is_some()
                || (yandex && yandex_collection::track_id(&track.id).is_some());
        }
        !track.needs_catalog() || !sc_likes::is_track_id(&track.id) || soundcloud
            || overrides.binding(&track.id).is_some()
    }

    fn cancel_pending_recommendations(&mut self) {
        if self.finish_wave_start(WaveStartPhase::Recommendations(self.recommendations_seq)).is_some() {
            self.wave_autoplay_pending = false;
        }
        if let Some(request) = self.suggested_request.take() {
            request.cancel();
        }
        self.recommendations_for = None;
        self.recommendations_seq = self.recommendations_seq.wrapping_add(1);
        self.recommendations_loading = false;
        self.suggested_advance = None;
    }

    fn invalidate_recommendations(&mut self) {
        self.cancel_pending_recommendations();
        self.recommendations.clear();
    }

    fn fetch_recommendations(&mut self, force: bool) -> Task<Message> {
        self.fetch_queue_recommendations(force, false)
    }

    fn fetch_queue_recommendations(&mut self, force: bool, looking_ahead: bool) -> Task<Message> {
        if self.yandex_station.is_some() {
            return if looking_ahead || force { self.fetch_yandex_station(looking_ahead, force) } else { Task::none() };
        }
        let Some(track) = self.track().filter(|track| track.needs_catalog()) else {
            if force { self.invalidate_recommendations(); }
            return Task::none();
        };
        let context = queue::youtube_recommendation_context(self.queue.source_id());
        let suggestions = if looking_ahead {
            self.recommendations.iter().filter(|candidate| self.playable_source(candidate)).take(5).count()
        } else if self.queue_source_yt || self.queue_source_sc {
            self.recommendations.iter().filter(|candidate| {
                self.yandex_ready() || !sc_radio::yandex_metadata_only(candidate, self.overrides.binding(&candidate.id).is_some())
            }).take(5).count()
        } else {
            self.recommendations.len()
        };
        // Если дальше только треки отключенных сервисов, длина очереди не должна блокировать автоплей.
        let needs_next = looking_ahead && self.queue.autoplay() && suggestions == 0;
        if !force && !needs_next && !queue::should_replenish_suggestions(
            self.queue.len(), self.queue.current_index(), suggestions, context, looking_ahead,
        ) {
            return Task::none();
        }
        let advance = needs_next && !self.wave_autoplay_pending && self.wave_start.is_none();
        if !force && self.recommendations_loading {
            if advance { self.suggested_advance = Some(self.generation); }
            return Task::none();
        }
        let track = track.clone();
        let task = self.request_recommendations(Some(track.id.clone()), context.map(str::to_owned), Some(track), force, looking_ahead);
        if advance && self.recommendations_loading {
            self.suggested_advance = Some(self.generation);
        }
        task
    }

    fn request_recommendations(
        &mut self,
        video_id: Option<String>,
        playlist_id: Option<String>,
        seed: Option<Track>,
        force: bool,
        looking_ahead: bool,
    ) -> Task<Message> {
        if video_id.is_none() && playlist_id.is_none() {
            return Task::none();
        }
        let station_request = video_id.is_none() && playlist_id.is_some();
        let force_youtube = station_request || playlist_id.as_deref() == Some("MLCT");
        let yandex = !force_youtube && self.prefs.yandex_enabled && self.yandex_connected
            && (self.queue_source_ya || seed.as_ref().is_some_and(|track| sc_radio::Source::from_track(track) == sc_radio::Source::Yandex));
        if !force_youtube && !yandex && self.queue_source_ya && !self.queue_source_yt && !self.queue_source_sc {
            if force {
                self.invalidate_recommendations();
                self.wave_autoplay_pending = false;
                self.show_toast(ui::ToastKind::Info, match self.prefs.appearance.language {
                    Language::En => "Connect Yandex Music to get its recommendations.",
                    Language::Ru => "Подключите Яндекс Музыку, чтобы получать ее рекомендации.",
                });
            }
            return Task::none();
        }
        let mut sources = if force_youtube {
            sc_radio::Sources { youtube: true, soundcloud: false }
        } else {
            sc_radio::Sources::new(
                self.queue_source_yt,
                self.queue_source_sc,
                seed.as_ref(),
                self.prefs.soundcloud_enabled,
            )
        };
        if yandex && !self.queue_source_yt { sources.youtube = false; }
        if force && !self.wave_autoplay_pending {
            self.recommendations.retain(|candidate| match sc_radio::Source::from_track(candidate) {
                sc_radio::Source::YouTube => sources.youtube,
                sc_radio::Source::SoundCloud => sources.soundcloud,
                sc_radio::Source::Yandex => yandex,
            });
        }
        let key = format!(
            "{}|{}|{}{}{}|{}",
            video_id.as_deref().unwrap_or_default(),
            playlist_id.as_deref().unwrap_or_default(),
            u8::from(sources.youtube),
            u8::from(sources.soundcloud),
            u8::from(yandex),
            u8::from(looking_ahead),
        );
        if !self.wave_autoplay_pending && self.recommendations_for.as_deref() == Some(key.as_str())
            && (self.recommendations_loading || !force) {
            return Task::none();
        }
        self.cancel_pending_recommendations();
        self.recommendations_for = Some(key);
        self.recommendations_loading = true;
        let seq = self.recommendations_seq;
        let replace = force || self.wave_autoplay_pending || self.recommendations.is_empty();
        let providers = sources.iter().chain(yandex.then_some(sc_radio::Source::Yandex));
        let request = SuggestedRequest::new(providers, replace, if replace { 200 } else { 150 });
        let jobs = request.pending.iter().map(|(source, call)| {
            let source = *source;
            let call = call.clone();
            let video_id = video_id.clone();
            let playlist_id = playlist_id.clone();
            let seed = seed.clone();
            let connected = source == sc_radio::Source::SoundCloud && self.sc_connected;
            Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || {
                        sc_radio::fetch_source(sc_radio::RadioRequest {
                            video_id, playlist_id, seed,
                            soundcloud_token: soundcloud_request_token(connected),
                        }, source, &call)
                    })
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|result| result)
                },
                move |result| Message::RecommendationsLoaded(seq, source, result),
            )
        }).collect::<Vec<_>>();
        self.suggested_request = Some(request);
        Task::batch(jobs)
    }

    fn lyrics_panel_is_open(&self) -> bool {
        self.right_panel_visible && self.right_panel == RightPanel::Lyrics
            && self.lyrics_mode != lyrics_view::LyricsMode::Comments
    }

    fn cancel_lyrics_request(&mut self) {
        if let Some(call) = self.lyrics_call.take() {
            call.cancel();
            self.lyrics_seq = self.lyrics_seq.wrapping_add(1).max(1);
            self.lyrics_for_id = None;
            // При закрытии оставляем прежний кадр до конца анимации панели.
            self.lyrics_loading = !self.right_panel_visible;
        }
    }

    fn fetch_lyrics(&mut self, force: bool) -> Task<Message> {
        if !self.right_panel_visible || self.right_panel != RightPanel::Lyrics {
            return Task::none();
        }
        if self.lyrics_mode == lyrics_view::LyricsMode::Comments {
            return self.fetch_comments(None, force);
        }
        let Some(track) = self.track() else {
            self.cancel_lyrics_request();
            self.lyrics = None;
            self.lyrics_loading = false;
            self.lyrics_error = None;
            self.lyrics_for_id = None;
            return Task::none();
        };
        let track_id = track.id.clone();
        let catalog_id = track.needs_catalog().then(|| track.id.clone());
        let title = track.title.clone();
        let artist = track.artist.clone();
        let duration = seek::display_duration(None, track.duration.as_deref())
            .filter(|seconds| *seconds <= f64::from(u32::MAX))
            .map(|seconds| seconds as u32);
        if !force && self.lyrics_for_id.as_deref() == Some(track_id.as_str()) {
            return Task::none();
        }
        self.cancel_lyrics_request();
        let call = CatalogCall::new();
        self.lyrics_call = Some(call.clone());
        self.lyrics_for_id = Some(track_id.clone());
        self.lyrics_seq = self.lyrics_seq.wrapping_add(1).max(1);
        let seq = self.lyrics_seq;
        self.lyrics = None;
        self.lyrics_loading = true;
        self.lyrics_error = None;
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    catalog::get_lyrics(catalog_id, title, artist, duration, call)
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r)
            },
            move |res| Message::LyricsLoaded(seq, track_id.clone(), res),
        )
    }

    fn reset_comments(&mut self) {
        if let Some(call) = self.comments_call.take() {
            call.cancel();
        }
        self.comments = None;
        self.comments_error = None;
        self.comments_for_id = None;
        self.comments_cursors.clear();
        self.lyrics_desc_expanded = false;
    }

    fn fetch_comments(&mut self, continuation: Option<String>, force: bool) -> Task<Message> {
        let Some(track_id) = self.track().filter(|t| t.needs_catalog()).map(|t| t.id.clone()) else {
            self.reset_comments();
            return Task::none();
        };
        let append = continuation.is_some();
        let same_track = self.comments_for_id.as_deref() == Some(track_id.as_str());
        if append {
            if !same_track || self.comments_call.is_some()
                || self.comments.as_ref().and_then(|p| p.continuation.as_ref()) != continuation.as_ref()
            {
                return Task::none();
            }
        } else {
            if same_track && (!force || self.comments_call.is_some()) {
                return Task::none();
            }
            self.reset_comments();
            self.comments_for_id = Some(track_id.clone());
        }
        self.comments_seq = self.comments_seq.wrapping_add(1).max(1);
        let seq = self.comments_seq;
        let call = CatalogCall::new();
        self.comments_call = Some(call.clone());
        self.comments_error = None;
        let vid = track_id.clone();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    catalog::get_comments(vid, continuation, call)
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r)
            },
            move |res| Message::CommentsLoaded(seq, track_id.clone(), append, res),
        )
    }

    fn sync_from_electron_task(&self, startup: bool) -> Task<Message> {
        let local_folder_revision = self.local_folder_revision;
        let youtube_generation = self.yt_auth_epoch.load(Ordering::Relaxed);
        let epoch = Arc::clone(&self.electron_sync_epoch);
        let generation = epoch.load(Ordering::Relaxed);
        let ids: Vec<_> = self.overrides.local_bindings().take(1024)
            .map(|(id, _, _)| id.to_owned()).collect();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    if startup {
                        catalog::retry_startup_read(
                            || epoch.load(Ordering::Relaxed) == generation,
                            |call| catalog::import_electron_data(ids.clone(), call),
                        )
                    } else {
                        catalog::import_electron_data(ids, CatalogCall::new())
                    }
                })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r)
            },
            move |result| Message::ElectronSyncLoaded(generation, local_folder_revision, youtube_generation, startup, result),
        )
    }

    fn yandex_auth_status_task(&self) -> Task<Message> {
        let revision = self.yandex_auth_revision;
        Task::perform(
            async move {
                tokio::task::spawn_blocking(|| catalog::yandex_auth_status(CatalogCall::new()))
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r)
            },
            move |result| Message::YandexAuthStatusLoaded(revision, result),
        )
    }

    fn focus_browser(&mut self, forward: bool, tab: bool) -> Task<Message> {
        let Some(picker) = &mut self.browser_picker else { return Task::none() };
        picker.step(forward, tab);
        self.reveal_browser_focus()
    }

    fn reveal_browser_focus(&self) -> Task<Message> {
        let Some(picker) = &self.browser_picker else { return Task::none() };
        let index = picker.focus;
        let focus = operation::focus(browser::row_id(index));
        if index >= picker.entries.as_ref().map_or(0, Vec::len) { return focus; }
        let max_height = (self.height - 185.0).clamp(72.0, 360.0);
        let y = (index as f32 * 58.0 + 27.0 - max_height / 2.0).max(0.0);
        operation::scroll_to(iced::widget::Id::new(browser::LIST_ID), operation::AbsoluteOffset { x: 0.0, y }).chain(focus)
    }

    fn soundcloud_default_browser_task() -> Task<Message> {
        Task::perform(async {
            tokio::task::spawn_blocking(|| {
                sc_oauth::enabled();
                browser::choices()
            }).await.unwrap_or((browser::DefaultChoice::Unavailable, None))
        }, Message::SoundCloudDefaultBrowser)
    }

    fn sc_uses_external_browser(&self) -> bool {
        !sc_oauth::enabled() && self.prefs.sc_browser.as_deref().map_or_else(
            || self.sc_default_browser.is_some_and(browser::DefaultChoice::external),
            browser::external,
        )
    }

    fn can_enter_sc_session(&self) -> bool {
        self.page == Page::Settings && self.prefs.soundcloud_enabled && !self.sc_sign_in.busy() && !self.sc_connected
            && self.browser_picker.is_none() && self.settings_confirm.is_none()
    }

    fn check_sc_token_task(&mut self, login: sc_auth::Login) -> Task<Message> {
        use sc_auth::{Login, SignInIssue};
        let save_on_ok = !matches!(login, Login::Restore(_));
        if self.sc_sign_in.busy() || self.sc_refreshing {
            return Task::none();
        }
        let browser_sign_in = matches!(login, Login::Browser(_));
        self.sc_browser_attempt = browser_sign_in.then(browser::LoginAttempt::default);
        let attempt = self.sc_browser_attempt.clone();
        let launch_attempt = attempt.clone();
        let manual = matches!(login, Login::Manual(_));
        self.sc_sign_in = if browser_sign_in {
            sc_auth::SignInState::WaitingForBrowser
        } else {
            sc_auth::SignInState::Verifying
        };
        let scripted = self.qa.is_some();
        #[cfg(windows)]
        let bounds = windows::soundcloud_login_bounds(self.native_hwnd);
        #[cfg(not(windows))]
        let bounds = None;
        let prepare = Task::future(async move {
            tokio::task::spawn_blocking(move || match login {
                Login::Restore(token) => sc_auth::Session::new(token, None).map(Some).map_err(|_| SignInIssue::Invalid),
                Login::Browser(browser) => {
                    let attempt = launch_attempt.ok_or(SignInIssue::Browser)?;
                    if attempt.cancelled() { return Err(SignInIssue::Closed); }
                    let route = if scripted && browser.is_none() {
                        browser::Route::Integrated(None)
                    } else {
                        browser::route(browser)
                    };
                    if attempt.cancelled() { return Err(SignInIssue::Closed); }
                    match route {
                        browser::Route::Integrated(Some(path)) | browser::Route::External(path)
                            if !scripted && sc_oauth::enabled() => sc_oauth::login(&path, &attempt).map(Some),
                        _ if sc_oauth::enabled() => Err(SignInIssue::Browser),
                        browser::Route::Integrated(path) => catalog::sc_browser_login(path, bounds, &attempt.call).map(Some),
                        browser::Route::External(path) if scripted || browser::open_site(path.clone()) => Ok(None),
                        _ => Err(SignInIssue::Browser),
                    }
                }
                Login::Manual(draft) => draft.into_session().map(Some).map_err(|_| SignInIssue::Invalid),
            })
            .await
            .unwrap_or(Err(SignInIssue::Verification))
        });

        prepare.then(move |result| {
            let mut session = match result {
                Ok(Some(session)) => session,
                Ok(None) => return Task::done(Message::SoundCloudSiteOpened),
                Err(issue) => return Task::done(Message::SoundCloudTokenChecked(Err(issue), save_on_ok)),
            };
            let attempt = attempt.clone();
            let check = Task::perform(async move {
                tokio::task::spawn_blocking(move || {
                    if attempt.as_ref().is_some_and(browser::LoginAttempt::cancelled) {
                        return Err(SignInIssue::Closed);
                    }
                    let restoring = !save_on_ok && sc_auth::token().is_some();
                    let status = if restoring {
                        sc_auth::check_profile(&session.access).map_err(|e| SignInIssue::from_profile(&e, false))?
                    } else if manual {
                        sc_auth::check_manual(&mut session)?
                    } else {
                        let call = attempt.as_ref().map_or_else(CatalogCall::new, |attempt| attempt.call.clone());
                        match catalog::sc_me(session.access.clone(), call) {
                            Ok(status) => status,
                            Err(error) => {
                                // Сбой проверки профиля после входа не должен терять браузерную сессию.
                                if browser_sign_in && session.oauth.is_none() && error != sc_auth::UNAUTHORIZED && sc_auth::token().is_none() {
                                    if attempt.as_ref().is_some_and(|attempt| !attempt.begin_save()) {
                                        return Err(SignInIssue::Closed);
                                    }
                                    sc_auth::save(session).map_err(|_| SignInIssue::Storage)?;
                                }
                                return Err(SignInIssue::from_profile(&error, false));
                            }
                        }
                    };
                    if !status.connected || status.account_id.is_none() {
                        return Err(SignInIssue::Verification);
                    }
                    if !restoring {
                        if attempt.as_ref().is_some_and(|attempt| !attempt.begin_save()) {
                            return Err(SignInIssue::Closed);
                        }
                        session.account_id = status.account_id.clone();
                        sc_auth::save(session).map_err(|_| SignInIssue::Storage)?;
                        #[cfg(windows)]
                        clear_service_token("sc_token.txt");
                    } else if let Some(account) = status.account_id.as_deref() {
                        sc_auth::confirm_account(account).map_err(|e| SignInIssue::from_profile(&e, false))?;
                    }
                    Ok(status)
                })
                .await
                .unwrap_or(Err(SignInIssue::Verification))
            }, move |res| Message::SoundCloudTokenChecked(res, save_on_ok));
            if browser_sign_in {
                Task::done(Message::SoundCloudVerifying).chain(check)
            } else {
                check
            }
        })
    }

    fn track_picture(cache: &mut pictures::Cache, track: &Track, want_cover: bool) -> (Option<Task<Message>>, Option<Instant>) {
        let artwork_url = track_artwork_url(track);
        let artwork = artwork_url.as_deref();
        let request = match (artwork, track.local.as_ref()) {
            (Some(url), None) if !want_cover => cache.request_variant(&track.id, Some(url), pictures::ArtworkSize::Row, false, false),
            (Some(url), _) => cache.request_with_url(&track.id, url, want_cover),
            (_, Some(_)) => cache.request_with_cover(&track.id, want_cover),
            _ => return (None, None),
        };
        if request {
            let mut track = track.clone();
            track.artwork = artwork.map(str::to_owned);
            (Some(Self::picture_keyed(cache.batch(), track.id.clone(), track, false, false, false, pictures::ArtworkSize::from_cover(want_cover))), None)
        } else {
            (None, cache.source_retry_at(&track.id, artwork))
        }
    }

    fn ambient_source(&self) -> Option<(&Handle, pictures::AmbientBlur)> {
        if !self.prefs.ambient {
            return None;
        }
        let picture = self.cache.get(&self.track()?.id)?;
        if !picture.has_cover {
            return None;
        }
        let blur = pictures::AmbientBlur::for_viewport(&picture.cover, self.width, self.height)?;
        Some((&picture.cover, blur))
    }

    fn prepare_album_blur(&mut self) -> Task<Message> {
        let Some(id) = self.entity.current_album_id().filter(|_| animations_enabled()) else {
            return Task::none();
        };
        if self.album_blur.as_ref().is_some_and(|(key, _)| key == id) {
            return Task::none();
        }
        let Some(picture) = self.cache.get(id).filter(|p| p.has_cover) else {
            return Task::none();
        };
        let cover = picture.cover.clone();
        let id = id.to_owned();
        self.album_blur = Some((id.clone(), None));
        let cache_epoch = self.cache_epoch;
        Task::perform(
            async move { tokio::task::spawn_blocking(move || album_blur::AlbumBlur::render(cover)).await.ok().flatten() },
            move |blur| Message::AlbumBlurReady(cache_epoch, id.clone(), blur),
        )
    }

    fn refresh_ambient(&mut self) -> Task<Message> {
        if self.ambient_rendering {
            return Task::none();
        }
        let Some((cover, blur)) = self.ambient_source() else {
            return Task::none();
        };
        let revision = self.ambient_source_revision;
        if self.ambient_rendered == Some((revision, blur))
            || self.ambient_failed == Some(((revision, blur), 2))
        {
            return Task::none();
        }
        let cover = cover.clone();
        self.ambient_rendering = true;
        Task::perform(
            async move { tokio::task::spawn_blocking(move || blur.render(cover)).await.ok().flatten() },
            move |image| Message::AmbientReady(revision, blur, image),
        )
    }

    fn finish_ambient_wait(&mut self, ready: bool) {
        if std::mem::take(&mut self.ambient_waiting) || ready {
            if self.prefs.ambient && self.motion && (ready || self.ambient_prev.is_some()) {
                self.ambient_fade = 0.0;
            } else {
                self.ambient_fade = 1.0;
                self.ambient_prev = None;
            }
        }
    }

    fn picture_keyed(
        batch: pictures::ArtworkBatch,
        cache_key: String,
        track: Track,
        want_ambient: bool,
        is_artist: bool,
        is_banner: bool,
        size: pictures::ArtworkSize,
    ) -> Task<Message> {
        let work = batch.clone();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    pictures::load(&work, track, want_ambient, is_artist, is_banner, size)
                })
                .await
                .ok()
                .flatten()
            },
            move |art| Message::Picture(batch.clone(), cache_key.clone(), art, size == pictures::ArtworkSize::Full),
        )
    }

    fn avatar_picture(batch: pictures::ArtworkBatch, url: String) -> Task<Message> {
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    let bytes = catalog::artwork(url).ok()?;
                    let handle = pictures::decode_avatar(&bytes)?;
                    Some(pictures::Picture {
                        cover: handle.clone(),
                        thumbnail: handle,
                        ambient: Handle::from_rgba(1, 1, vec![0, 0, 0, 0]),
                        has_cover: false,
                        cover_rgb: None,
                    })
                })
                .await
                .ok()
                .flatten()
            },
            move |art| Message::Picture(batch.clone(), USER_AVATAR_KEY.to_owned(), art, false),
        )
    }

    fn override_badge(&self, id: &str) -> bool {
        self.overrides.binding(id).is_some_and(|(path, _)| {
            self.override_availability.contains(id, path, Instant::now())
        })
    }

    fn refresh_override_badges(&mut self, force: bool) -> Task<Message> {
        self.refresh_override_badges_at(Instant::now(), force)
    }

    fn refresh_override_badges_at(&mut self, started_at: Instant, force: bool) -> Task<Message> {
        let limit = 3_usize.saturating_sub(self.override_availability.pending());
        if limit == 0 || self.overrides.is_empty() || self.minimized || self.hidden_to_tray {
            return Task::none();
        }
        let mut candidates = Vec::new();
        let mut seen = HashSet::new();
        let mut add = |id: &str| {
            if let Some((path, _)) = self.overrides.binding(id) {
                if seen.insert(id.to_owned()) {
                    candidates.push((id.to_owned(), path.to_owned()));
                }
            }
        };
        if let Some(track) = self.track() { add(&track.id); }
        if self.right_panel_visible && self.right_panel == RightPanel::Queue {
            let (queue, recommendations) = self.visible_queue_artwork();
            for track in queue.into_iter().filter_map(|index| self.queue.get_at(index).map(|(_, track)| track))
                .chain(recommendations.filter_map(|index| self.recommendations.get(index)))
            {
                add(&track.id);
            }
        }
        if matches!(self.page, Page::Entity | Page::Playlist | Page::LikedSongs) {
            self.entity.for_each_artwork(|item| {
                add(item.id);
                true
            });
        }
        let workers = &self.override_workers;
        Task::batch(candidates.into_iter().filter_map(|(id, path)| {
            self.override_availability.request(&id, &path, started_at, force)
        }).take(limit).map(|probe| {
            let workers = Arc::clone(workers);
            Task::perform(async move {
                let exists = overrides::check_path(probe.path.clone(), workers).await;
                (probe, exists)
            }, move |(probe, exists)| Message::OverrideBadgeChecked(probe, exists, started_at, force))
        }))
    }

    fn clear_artwork(&mut self) -> Task<Message> {
        let prior = self.cache.reset();
        self.ambient_prev = None;
        self.ambient_source_revision = self.ambient_source_revision.wrapping_add(1);
        self.ambient_failed = None;
        self.ambient_rendered = None;
        self.album_blur = None;
        self.track_picture_retry_at = None;
        Task::perform(
            async {
                tokio::task::spawn_blocking(move || {
                    let artwork = prior.retire_and_clear();
                    catalog::clear_native_streams().is_ok() && artwork.is_ok()
                }).await.unwrap_or(false)
            },
            Message::CacheCleared,
        )
    }

    fn fetch_pictures(&mut self) -> Task<Message> {
        if self.clearing_cache {
            return Task::none();
        }
        use pictures::ArtworkSize;
        let pixel_scale = self.prefs.appearance.interface_scale.factor();
        #[cfg(windows)]
        let pixel_scale = pixel_scale * {
            use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
            let dpi = unsafe { GetDpiForWindow(self.native_hwnd as _) };
            if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
        };
        let tile = ArtworkSize::tile(home_view::CARD_ART, pixel_scale);
        let mut tile_budget = pictures::TILE_CACHE_BYTES;
        let chart_artist_ids = if self.page == Page::History && self.discovery.history_charts_open {
            discovery_view::history_chart_artist_ids(&self.discovery, self.prefs.appearance.language)
        } else {
            Vec::new()
        };
        let portraits = self.discovery.history_chart_portraits.start(&chart_artist_ids);
        let portrait_job = Task::batch(portraits.into_iter().map(|id| {
            let request_id = id.clone();
            Task::perform(async move {
                tokio::task::spawn_blocking(move || {
                    use catalog::ArtistProfile;
                    match entity_state::load_artist_profile(request_id, true, CatalogCall::new()).ok()? {
                        ArtistProfile::Artist(artist) => artist.artwork,
                        ArtistProfile::Channel(channel) => channel.artwork,
                    }
                }).await.ok().flatten()
            }, move |url| Message::ChartArtistPortraitLoaded(id.clone(), url))
        }));
        let ambient_job = Task::batch([
            self.refresh_ambient(), self.prepare_album_blur(), self.refresh_override_badges(false),
            portrait_job,
        ]);
        if !self.cache.available() {
            return ambient_job;
        }
        let results = self.range(List::Results);
        let (queue_tracks, suggested_tracks) = if self.right_panel_visible && self.right_panel == RightPanel::Queue {
            self.visible_queue_artwork()
        } else { (Vec::new(), 0..0) };
        let current_id = self.queue.current().map(|(_, track)| track.id.as_str());
        let cache = &mut self.cache;
        let mut jobs = vec![ambient_job];
        let mut considered = 0;
        let now = Instant::now();
        let mut track_retry = None;
        let mut priority_ids = HashSet::new();

        let queue_budget = cache.remaining_slots().saturating_sub(2)
            .max(usize::from(self.queue_picture_turn));
        let visible = queue_tracks.into_iter().filter_map(|index| self.queue.get_at(index).map(|(_, track)| track))
            .chain(suggested_tracks.filter_map(|index| self.recommendations.get(index)))
            .take(PICTURE_WORKING_SET / 2);
        let mut queue_jobs = 0;
        let mut request_track = |track: &Track, cover: bool| {
            if considered >= PICTURE_WORKING_SET || !cache.available()
                || (track.local.is_none() && track.artwork.as_deref().is_none_or(|url| url.trim().is_empty())
                    && !youtube_cover_fallback(track))
                || !priority_ids.insert(track.id.clone())
            {
                return false;
            }
            considered += 1;
            let (job, retry) = Self::track_picture(cache, track, cover);
            if let Some(retry) = retry.filter(|at| *at > now) {
                track_retry = Some(track_retry.map_or(retry, |earliest: Instant| earliest.min(retry)));
            }
            if let Some(job) = job {
                jobs.push(job);
                return true;
            }
            false
        };
        if let Some((_, track)) = self.queue.current() {
            request_track(track, true);
        }
        for track in visible {
            if queue_jobs >= queue_budget { break; }
            if request_track(track, false) {
                queue_jobs += 1;
            }
        }
        self.queue_picture_turn = queue_jobs == 0;
        if let Some(retry_at) = track_retry.filter(|time| {
            self.track_picture_retry_at.is_none_or(|pending| *time < pending)
        }) {
            self.track_picture_retry_at = Some(retry_at);
            jobs.push(Task::perform(async move {
                tokio::time::sleep(retry_at.saturating_duration_since(Instant::now())).await;
                retry_at
            }, Message::RetryTrackPictures));
        }

        // 2. Аватар пользователя
        if let Some(url) = self.user.as_ref().and_then(|u| u.thumb_url.as_deref()) {
            if considered < PICTURE_WORKING_SET && cache.available() {
                considered += 1;
                if cache.request_with_url(USER_AVATAR_KEY, url, false) {
                    jobs.push(Self::avatar_picture(cache.batch(), url.to_owned()));
                }
            }
        }

        if matches!(self.page, Page::Home | Page::Equalizer) {
            let mut first_retry: Option<Instant> = None;
            let mut home_picture_ids = HashSet::new();
            'shelves: for (index, section) in self.home.page.sections.iter().enumerate() {
                if !self.home.shelf_is_visible(index) { continue; }
                let size = if section.category.eq_ignore_ascii_case("song") { ArtworkSize::Row } else { tile };
                for item in &section.items[self.home.artwork_range(index)] {
                    if considered >= PICTURE_WORKING_SET || !cache.available() { break 'shelves; }
                    let Some(url) = item.thumb_url.as_deref() else { continue; };
                    if Some(item.id.as_str()) == current_id { continue; }
                    considered += 1;
                    let is_artist = item.item_type == "artist";
                    let key = if is_artist { format!("artist-circle:{}", item.id) } else { item.id.clone() };
                    if !home_picture_ids.insert((key.clone(), size.cover())) { continue; }
                    let Some(remaining) = tile_budget.checked_sub(size.tile_bytes()) else { break 'shelves; };
                    tile_budget = remaining;
                    if cache.request_variant(&key, Some(url), size, is_artist, false) {
                        let mut track = Track::from_saved_catalog(item.id.clone(), String::new(), String::new());
                        track.artwork = Some(url.to_owned());
                        jobs.push(Self::picture_keyed(cache.batch(), key, track, false, is_artist, false, size));
                    } else if let Some(retry_at) = cache.retry_at(&key, url).filter(|time| *time > now) {
                        first_retry = Some(first_retry.map_or(retry_at, |earliest| earliest.min(retry_at)));
                    }
                }
            }
            if let Some(at) = first_retry.filter(|at| self.home.arm_artwork_retry(self.page_instance, *at)) {
                jobs.push(center_artwork_retry_task(self.page_instance, at));
            }
        }

        let mut request_sized = |cache_key: &str, url: Option<&str>, local: Option<&std::path::Path>, is_artist: bool, is_banner: bool, size: ArtworkSize| {
            if (url.is_none() && local.is_none()) || priority_ids.contains(cache_key) {
                return true;
            }
            if considered >= PICTURE_WORKING_SET || !cache.available() {
                return false;
            }
            considered += 1;
            let Some(remaining) = tile_budget.checked_sub(size.tile_bytes()) else { return false; };
            tile_budget = remaining;
            let request = if local.is_none() {
                cache.request_variant(cache_key, url, size, is_artist, is_banner)
            } else if let Some(url) = url {
                cache.request_with_url(cache_key, url, size.cover())
            } else {
                cache.request_with_cover(cache_key, size.cover())
            };
            if request {
                let mut track = local.map_or_else(
                    || Track::from_saved_catalog(cache_key.to_owned(), String::new(), String::new()),
                    |path| Track::local_path(path.to_owned()),
                );
                track.artwork = url.map(str::to_owned);
                jobs.push(Self::picture_keyed(
                    cache.batch(),
                    cache_key.to_owned(),
                    track,
                    false,
                    is_artist,
                    is_banner,
                    size,
                ));
            }
            true
        };
        macro_rules! request {
            ($art:expr) => {{
                let art = $art;
                request_sized(art.id, art.url, art.local, false, false, ArtworkSize::Row)
            }};
            ($art:expr, cover) => {{
                let art = $art;
                request_sized(art.id, art.url, art.local, false, false, ArtworkSize::Full)
            }};
            ($art:expr, $size:expr) => {{
                let art = $art;
                request_sized(art.id, art.url, art.local, false, false, $size)
            }};
        }

        // 4. Плейлисты в сайдбаре COLLECTION
        for pl in self.playlists.iter().take(16) {
            let url = pl.thumb_url.as_deref().or(pl.artwork.as_deref());
            if url.is_some() {
                if !request!(entity_state::Artwork::new(&pl.id, &pl.title, "", url)) {
                    return Task::batch(jobs);
                }
            }
        }

        // 5. Обложки активной центральной страницы
        match self.page {
            Page::NewReleases => {
                let size = ArtworkSize::tile(discovery_view::release_artwork_edge(&self.discovery, self.page_instance, self.width), pixel_scale);
                let mut first_retry: Option<Instant> = None;
                let mut seen = HashSet::new();
                for item in discovery_view::visible_releases_artwork(&self.discovery, self.page_instance, self.width, self.height) {
                    if considered >= PICTURE_WORKING_SET || !cache.available() { break; }
                    if priority_ids.contains(&item.id) { continue; }
                    let direct = item.thumb_url.is_none().then(|| item.to_track()).flatten();
                    let fallback = direct.as_ref().and_then(track_artwork_url);
                    let Some(url) = item.thumb_url.as_deref().or(fallback.as_deref()) else { continue; };
                    if !seen.insert(item.id.as_str()) { continue; }
                    let Some(remaining) = tile_budget.checked_sub(size.tile_bytes()) else { break; };
                    considered += 1;
                    tile_budget = remaining;
                    if cache.request_variant(&item.id, Some(url), size, false, false) {
                        let mut track = Track::from_saved_catalog(item.id.clone(), String::new(), String::new());
                        track.artwork = Some(url.to_owned());
                        jobs.push(Self::picture_keyed(cache.batch(), item.id.clone(), track, false, false, false, size));
                    } else if let Some(at) = cache.retry_at(&item.id, url).filter(|at| *at > now) {
                        first_retry = Some(first_retry.map_or(at, |earliest| earliest.min(at)));
                    }
                }
                if let Some(at) = first_retry.filter(|at| self.home.arm_artwork_retry(self.page_instance, *at)) {
                    jobs.push(center_artwork_retry_task(self.page_instance, at));
                }
            }
            Page::MyWave => {
                for (id, url) in &self.discovery.wave_station_artwork {
                    if !request!(entity_state::Artwork::new(
                        id,
                        "",
                        "",
                        Some(url),
                    )) {
                        return Task::batch(jobs);
                    }
                }
            }
            Page::History => {
                if self.discovery.history_charts_open {
                    for id in &chart_artist_ids {
                        let Some(url) = self.discovery.history_chart_portraits.url(id) else { continue; };
                        let key = discovery_view::chart_portrait_key(id);
                        if !request_sized(&key, Some(url), None, false, false, ArtworkSize::Row) {
                            return Task::batch(jobs);
                        }
                    }
                    for track in discovery_view::history_chart_artwork(&self.discovery, self.prefs.appearance.language) {
                        if !request!(entity_state::Artwork::track(track)) {
                            return Task::batch(jobs);
                        }
                    }
                }
                for entry in discovery_view::visible_history_artwork(&self.discovery, &self.liked_index, self.prefs.appearance.language) {
                    if !request!(entity_state::Artwork::track(&entry.track.track)) {
                        return Task::batch(jobs);
                    }
                }
            }
            Page::Library => {
                let range = self.discovery.library_range(self.width, self.height);
                let songs = self.discovery.library_view_tab == discovery_view::LibraryViewTab::Songs;
                for i in range.clone().filter(|_| songs) {
                    let song = &self.discovery.library_songs[self.discovery.library_index(i)];
                    if !request!(entity_state::Artwork::track(&song.track)) {
                        return Task::batch(jobs);
                    }
                }
                for i in range.filter(|_| !songs) {
                    let item = &self.discovery.library_items[self.discovery.library_index(i)];
                    if item.item_type == "artist" {
                        let key = format!("artist-circle:{}", item.id);
                        if !request_sized(&key, item.thumb_url.as_deref(), None, true, false, tile) {
                            return Task::batch(jobs);
                        }
                    } else if !request!(
                        entity_state::Artwork::new(
                            &item.id,
                            &item.title,
                            "",
                            item.thumb_url.as_deref(),
                        ),
                        tile
                    ) {
                        return Task::batch(jobs);
                    }
                }
            }
            Page::Local => {
                let range = self.discovery.local_rows_in_view(self.page_instance, self.height);
                let tracks = &self.discovery.local_tracks;
                if let Some(first) = tracks.first() {
                    let art = entity_state::Artwork::track(first);
                    if !request!(art, cover) {
                        return Task::batch(jobs);
                    }
                }
                for track in tracks.iter().take(range.end).skip(range.start.max(1)) {
                    let art = entity_state::Artwork::track(track);
                    if !request!(art) {
                        return Task::batch(jobs);
                    }
                }
            }
            Page::Catalog | Page::Playlist | Page::LikedSongs | Page::Entity => {
                if self.entity.is_open() {
                    if let Some(model) = self.entity.model() {
                        match model.page {
                            Some(entity_view::Page::Artist(artist_page)) => {
                                let banner_key = format!("artist-banner:{}", artist_page.id);
                                if !request_sized(
                                    &banner_key,
                                    artist_page.detail.artwork.as_deref(),
                                    None,
                                    false,
                                    true,
                                    ArtworkSize::Full,
                                ) {
                                    return Task::batch(jobs);
                                }
                                for rel in artist_page.detail.related.iter().take(12) {
                                    let ckey = format!("artist-circle:{}", rel.id);
                                    if !request_sized(&ckey, rel.artwork.as_deref(), None, true, false, tile) {
                                        return Task::batch(jobs);
                                    }
                                }
                            }
                            Some(entity_view::Page::Album(album_page)) => {
                                if !request_sized(
                                    &album_page.id,
                                    album_page.artwork.as_deref(),
                                    None,
                                    false,
                                    false,
                                    ArtworkSize::Full,
                                ) {
                                    return Task::batch(jobs);
                                }
                            }
                            Some(entity_view::Page::Playlist(pl_page)) => {
                                if !request_sized(
                                    &pl_page.page.id,
                                    pl_page.page.thumb_url.as_deref(),
                                    None,
                                    false,
                                    false,
                                    ArtworkSize::Full,
                                ) {
                                    return Task::batch(jobs);
                                }
                            }
                            Some(entity_view::Page::LikedSongs(liked)) => {
                                if let Some(url) = liked.page.thumb_url.as_deref() {
                                    if !request_sized(&liked.page.id, Some(url), None, false, false, ArtworkSize::Full) {
                                        return Task::batch(jobs);
                                    }
                                }
                            }
                            Some(entity_view::Page::Channel(channel)) => {
                                let ckey = format!("artist-circle:{}", channel.channel_id);
                                if !request_sized(&ckey, channel.artwork.as_deref(), None, true, false, ArtworkSize::Full) {
                                    return Task::batch(jobs);
                                }
                            }
                            _ => {}
                        }
                    }
                    self.entity.for_each_artwork(|art| request!(art));
                    return Task::batch(jobs);
                } else {
                    if let Some(track) = self.search.top_track() {
                        if Some(track.id.as_str()) != current_id {
                            request!(entity_state::Artwork::track(track), cover);
                        }
                    }
                    for index in results.take(14) {
                        let requested = match self.search.visible_track(index) {
                            Some(search::SearchTrack::YouTube(track)) if Some(track.id.as_str()) != current_id => {
                                request!(entity_state::Artwork::track(track))
                            }
                            Some(search::SearchTrack::SoundCloud(track)) if Some(track.url.as_str()) != current_id => {
                                request_sized(&track.url, track.artwork.as_deref(), None, false, false, ArtworkSize::Row)
                            }
                            _ => true,
                        };
                        if !requested { return Task::batch(jobs); }
                    }
                    let start = self.offsets[List::Results as usize].saturating_sub(1);
                    let visible_count = ((self.height / ROW).ceil() as usize + 6).clamp(12, 32);
                    let extra = &self.search.soundcloud_extra;
                    let entity_sets = match self.search.tab {
                        Tab::All => [extra.artists.as_slice(), extra.albums.as_slice()],
                        Tab::Artists => [extra.artists.as_slice(), &[]],
                        Tab::Albums => [extra.albums.as_slice(), &[]],
                        _ => [&[][..], &[]],
                    };
                    for entity in entity_sets.into_iter().flatten() {
                        if !request_sized(&entity.url, entity.artwork.as_deref(), None, false, false, tile) {
                            return Task::batch(jobs);
                        }
                    }
                    match self.search.tab {
                        Tab::All => {
                            match self.search.results.top.as_ref() {
                                Some(catalog::SearchResult::Artist(artist)) => {
                                    let ckey = format!("artist-circle:{}", artist.id);
                                    request_sized(&ckey, artist.artwork.as_deref(), None, true, false, tile);
                                }
                                Some(catalog::SearchResult::Album(album)) => {
                                    request!(
                                        entity_state::Artwork::new(
                                            &album.id,
                                            &album.title,
                                            &album.artist,
                                            album.artwork.as_deref(),
                                        ),
                                        tile
                                    );
                                }
                                _ => {}
                            }
                            for artist in &self.search.results.artists {
                                let ckey = format!("artist-circle:{}", artist.id);
                                if !request_sized(&ckey, artist.artwork.as_deref(), None, true, false, tile) {
                                    return Task::batch(jobs);
                                }
                            }
                            for album in &self.search.results.albums {
                                if !request!(
                                    entity_state::Artwork::new(
                                        &album.id,
                                        &album.title,
                                        &album.artist,
                                        album.artwork.as_deref(),
                                    ),
                                    tile
                                ) {
                                    return Task::batch(jobs);
                                }
                            }
                        }
                        Tab::Artists => {
                            for artist in self
                                .search
                                .visible_artists()
                                .iter()
                                .skip(start)
                                .take(visible_count)
                            {
                                let ckey = format!("artist-circle:{}", artist.id);
                                if !request_sized(&ckey, artist.artwork.as_deref(), None, true, false, tile) {
                                    return Task::batch(jobs);
                                }
                            }
                        }
                        Tab::Albums => {
                            for album in self
                                .search
                                .visible_albums()
                                .iter()
                                .skip(start)
                                .take(visible_count)
                            {
                                if !request!(
                                    entity_state::Artwork::new(
                                        &album.id,
                                        &album.title,
                                        &album.artist,
                                        album.artwork.as_deref(),
                                    ),
                                    tile
                                ) {
                                    return Task::batch(jobs);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            Page::Home | Page::Settings | Page::Equalizer => {}
        }

        Task::batch(jobs)
    }

    fn begin(&mut self, id: QueueEntryId) -> Task<Message> {
        self.begin_at(id, 0.0)
    }

    fn begin_at(&mut self, id: QueueEntryId, position: f64) -> Task<Message> {
        self.start_entry(id, position, FailureStreak::default())
    }

    fn continue_queue(&mut self, id: QueueEntryId) -> Task<Message> {
        self.start_entry(id, 0.0, self.consecutive_failures)
    }

    fn start_entry(&mut self, id: QueueEntryId, position: f64, failures: FailureStreak) -> Task<Message> {
        if qa_driver::live_soundcloud() { return Task::none(); }
        self.suggested_advance = None;
        if !self.wave_start_matches(WaveStartPhase::Playback(self.generation + 1)) {
            self.cancel_wave_start();
        }
        self.soundcloud_station_loading = false;
        let previous_art = self.track().and_then(|track| self.cache.get_ambient(&track.id)).cloned();
        if !self.queue.select(id) {
            return Task::none();
        }
        if self.lyrics_for_id.as_deref() != self.track().map(|track| track.id.as_str()) {
            self.cancel_lyrics_request();
        }
        self.consecutive_failures = failures;
        self.finish_yandex_station_track(false);
        self.clear_yandex_station_advance();
        if self.discovery.wave_selected_id.as_deref() == Some(wave_curate::STATION_ID)
            && self.queue.source_id() != Some(wave_curate::SOURCE_ID)
        {
            self.discovery.wave_active = false;
        }
        if self.discovery.wave_curate_building {
            self.cancel_curated_mix();
        }
        self.cancel_collection();
        self.queue_hover = ui::QueueHover::default();
        let next_has_ambient = self.track().is_some_and(|track| self.cache.get_ambient(&track.id).is_some());
        let next_can_load_art = self.track().is_some_and(|track| {
            let artwork = track_artwork_url(track);
            (track.local.is_some() || artwork.is_some())
                && self.cache.can_prepare_cover(&track.id, artwork.as_deref(), Instant::now())
        });
        (self.ambient_prev, self.ambient_fade, self.ambient_waiting) = ambient_handoff(
            previous_art, self.ambient_prev.take(), self.prefs.ambient && self.motion,
            next_can_load_art && !next_has_ambient,
        );
        self.remote_resolves.cancel_current();
        self.generation += 1;
        self.pending_generation = Some(self.generation);
        self.prefetched_targets.clear();
        if self.prepared_target.as_deref() != self.track().map(|track| track.id.as_str()) {
            self.discard_prepared();
        } else {
            self.prepared_target = None;
        }
        self.resolve_retried = false;
        self.stream_retried = None;
        self.active_origin = None;
        self.retry_paused = false;
        self.ambient_source_revision = self.ambient_source_revision.wrapping_add(1);
        self.save_listening();
        self.history_recorded_gen = None;
        self.history_clock = Default::default();
        self.history_started_key = None;
        self.phase = Phase::Loading;
        self.position = position;
        self.duration = None;
        self.preview = None;
        self.seek_hover = None;
        self.sample_time = Instant::now();
        self.loop_range = None;
        self.seeking = false;
        if let Some(qa) = self.qa.as_mut() {
            qa.seek_started = None;
            qa.last_seek_ms = None;
        }
        self.seek_nonce = self.seek_nonce.wrapping_add(1);
        self.reset_spectrum();
        self.frame = 0;
        self.notice = None;
        self.revision += 1;
        self.buffered = None;
        let gen = self.generation;
        self.transport.send(Command::Switch(gen, self.seek_nonce));
        let stream = self.resolve(false);
        if self.pending_generation.is_none() {
            self.keep_forward_prefetch();
        }
        // Не строим снимок тысяч строк до выдачи звука или на каждом быстром переключении.
        // При закрытии save_profile всегда сохраняет последнее состояние без задержки.
        let save_queue = if self.qa.is_none() {
            self.pending_queue_save = Some(gen);
            Task::perform(async { tokio::time::sleep(Duration::from_millis(450)).await },
                move |_| Message::QueueSaveDue(gen))
        } else { Task::none() };
        self.sync_media(true);

        let lyrics_task = if self.right_panel_visible && self.right_panel == RightPanel::Lyrics {
            if self.lyrics_mode == lyrics_view::LyricsMode::Comments {
                self.lyrics_for_id = None;
                self.fetch_comments(None, false)
            } else {
                self.reset_comments();
                self.fetch_lyrics(false)
            }
        } else {
            self.lyrics_for_id = None;
            self.reset_comments();
            Task::none()
        };
        let recs_task = self.fetch_recommendations(false);
        let ambient_timeout = if self.ambient_waiting {
            let generation = self.generation;
            Task::perform(async { tokio::time::sleep(Duration::from_secs(8)).await },
                move |_| Message::AmbientWaitExpired(generation))
        } else {
            Task::none()
        };
        self.focus_current_queue_track();
        Task::batch([
            stream,
            save_queue,
            self.fetch_pictures(),
            ambient_timeout,
            lyrics_task,
            recs_task,
        ])
    }

    fn append(&mut self, tracks: impl IntoIterator<Item = Track>) -> Task<Message> {
        let start = self.queue.current_id().is_none() || self.phase == Phase::Ended;
        let mut first = None;
        for track in tracks {
            self.recommendations.retain(|candidate| candidate.id != track.id);
            let id = self.queue.append(track);
            if first.is_none() {
                first = Some(id);
            }
        }
        let Some(first) = first else { return Task::none() };
        self.revision += 1;
        if start {
            return self.begin(first);
        }
        self.save_queue();
        self.fetch_pictures()
    }

    fn play_single(&mut self, track: Track) -> Task<Message> {
        if !self.playable_source(&track) { return Task::none(); }
        self.install_playback_collection(vec![track], 0, None)
    }

    fn play_station_seed(&mut self, first: Track) -> Task<Message> {
        // Ответы остальных источников этой же станции должны дополнить Suggested.
        let Some(id) = self.replace_queue(vec![first], 0, None) else { return Task::none() };
        self.begin(id)
    }

    fn start_radio(&mut self, track: Track) -> Task<Message> {
        self.start_radio_at(track, None)
    }

    fn start_radio_at(&mut self, track: Track, position: Option<f64>) -> Task<Message> {
        if !track.needs_catalog() || !self.playable_source(&track) || qa_driver::live_soundcloud() {
            return Task::none();
        }
        let current = self.track().filter(|t| t.id == track.id && matches!(
            self.phase, Phase::Playing | Phase::Paused | Phase::Loading
        )).cloned();
        let keep_position = position.is_none() && current.is_some();
        self.cancel_wave_start();
        self.cancel_collection();
        let radio = (sc_radio::Source::from_track(&track) == sc_radio::Source::YouTube)
            .then(|| format!("RDAMVM{}", track.id));
        let Some(id) = self.replace_queue(vec![current.unwrap_or(track)], 0, radio) else { return Task::none() };
        self.invalidate_recommendations();
        self.wave_autoplay_pending = false;
        if !keep_position { return self.begin_at(id, position.unwrap_or(0.0)); }
        // Текущий декодер и позиция остаются на месте, меняется только окружение трека.
        self.queue.select(id);
        self.revision += 1;
        self.queue_hover = ui::QueueHover::default();
        self.focus_current_queue_track();
        self.save_queue();
        self.fetch_recommendations(true)
    }

    fn load_stream(&mut self, generation: u64, stream: ResolvedStream) {
        self.active_origin = stream.origin;
        if let Some(probe) = self.qa.as_mut().and_then(|qa| qa.playback_probe.as_mut())
            .filter(|p| p.generation == generation && p.first_audio_ms.is_none() && !p.rejected)
        {
            probe.loopback = Some(stream.url.starts_with("http://127.0.0.1:"));
        }
        let _ = self.finish_wave_start(WaveStartPhase::Playback(generation));
        let kind = if stream.url.ends_with(".yt.m3u8") {
            "yt_hls"
        } else if stream.url.ends_with(".sc.m3u8") {
            "sc_hls"
        } else if stream.url.ends_with(".sc.audio") {
            "sc_audio"
        } else if audio::is_loopback_proxy_url(&stream.url) {
            "loopback"
        } else if stream.url.starts_with("https://") || stream.url.starts_with("http://") {
            "direct"
        } else {
            "local"
        };
        let track_id = self.track().map(|t| t.id.as_str()).unwrap_or("-");
        diag_log::info(
            "playback",
            &format!("load gen={generation} id={track_id} kind={kind} pos={:.2}", self.position),
        );
        self.transport.send(Command::Loudness(generation, stream.loudness));
        self.transport.send(Command::RepeatOne(self.repeat_one_enabled()));
        self.transport.send(Command::Load(generation, stream.url, self.position, !self.retry_paused, self.duration));
    }

    fn nearby_tracks(&self) -> [Option<&Track>; 3] {
        let Some(index) = self.queue.current_index() else { return [None; 3] };
        let next = self.queue.next_matching(true, |track| self.playable_source(track))
            .and_then(|entry| self.queue.get(entry))
            .or_else(|| self.queue.autoplay().then(|| self.recommendations.iter()
                .find(|track| self.track().is_none_or(|t| t.id != track.id) && self.playable_source(track))).flatten());
        let at = |i| self.queue.get_at(i).map(|(_, track)| track);
        let previous = (0..index).rev().filter_map(at).find(|track| self.playable_source(track));
        let second = (index + 1..self.queue.len()).filter_map(at)
            .filter(|track| self.playable_source(track)).nth(1);
        [next, previous, second]
    }

    fn discard_prepared(&mut self) {
        if self.prepared_target.take().is_some() {
            self.transport.send(Command::DiscardPrepared);
        }
    }

    fn remaining_playback(&self) -> Option<f64> {
        self.duration.filter(|&d| d > 0.0).map(|d| d - self.position)
    }

    fn prepare_transition(&mut self) {
        let ending = self.duration.is_some_and(|d| d - self.position <= 5.0);
        if self.queue.is_shuffled() || self.queue.repeat() == Repeat::One || self.loop_range.is_some() {
            self.discard_prepared();
            return;
        }
        let Some(next) = self.nearby_tracks()[0].filter(|next| self.track().is_none_or(|t| t.id != next.id))
        else { self.discard_prepared(); return; };
        let short_link = yandex_collection::is_yandex_id(&next.id)
            && next.needs_catalog() && self.overrides.binding(&next.id).is_none();
        if short_link && !yandex_prefetch_due(0, self.remaining_playback()) {
            self.discard_prepared();
            return;
        }
        if !ending && self.prepared_target.as_deref() == Some(&next.id)
            && (!short_link || self.stream_cache.contains_fresh(&next.id)) { return; }
        // Транспорт повторно проверяет срок и состояние подготовленного декодера.
        // В частности, пауза могла продлиться дольше срока его хранения.
        let source = if let Some(path) = &next.local {
            path.to_str().map(|s| ResolvedStream::new(s.to_owned(), None))
        } else if let Some((path, gain)) = self.overrides.binding(&next.id) {
            path.to_str().map(|s| ResolvedStream::new(s.to_owned(), gain))
        } else {
            self.stream_cache.get(&next.id)
        };
        let target = next.id.clone();
        if let Some(source) = source.filter(|s| ending || audio::is_loopback_proxy_url(&s.url)) {
            self.transport.send(Command::Prepare { next: source, early: !ending });
            self.prepared_target = Some(target);
        } else {
            self.discard_prepared();
        }
    }

    fn start_next_stream_prefetch(&mut self) -> Task<Message> {
        if !self.stream_prefetch_enabled() { return Task::none(); }
        if self.phase == Phase::Playing { self.prepare_transition(); }
        self.dispatch_stream_prefetch()
    }

    fn stream_prefetch_enabled(&self) -> bool {
        !self.clearing_cache && !qa_driver::live_soundcloud()
            && (self.qa.is_none() || std::env::var("GOYMUSIC_QA_PREFETCH").as_deref() == Ok("1"))
    }

    fn youtube_prefetch_ready(&self) -> bool {
        !self.yt_auth_pending && (self.user.is_some() || (self.yt_disconnected && stream_disk::enabled()))
    }

    fn can_prefetch_stream(&self, track: &Track) -> bool {
        track.needs_catalog() && self.track().is_none_or(|current| current.id != track.id)
            && self.overrides.binding(&track.id).is_none() && !self.stream_cache.contains_fresh(&track.id)
            && if yandex_collection::is_yandex_id(&track.id) {
                self.yandex_ready() && yandex_collection::track_id(&track.id).is_some()
            } else if sc_likes::is_track_id(&track.id) {
                self.sc_connected && self.prefs.soundcloud_enabled
            } else {
                self.youtube_prefetch_ready() && catalog::youtube_video_id(&track.id)
            }
    }

    fn set_stream_hover(&mut self, key: StreamHoverKey, entered: bool) -> Task<Message> {
        if !entered {
            if self.stream_hover.as_ref().is_some_and(|hover| hover.key == key) { self.stream_hover = None; }
            return Task::none();
        }
        let page = self.center_page();
        if self.stream_hover.as_ref().is_some_and(|hover| hover.key == key && hover.page == page) {
            return Task::none();
        }
        self.stream_hover = None;
        if !self.stream_prefetch_enabled() { return Task::none(); }
        let started = !self.stream_hover_track(&key).is_some_and(|track| self.can_prefetch_stream(&track));
        let deadline = Instant::now() + Duration::from_millis(150);
        self.stream_hover = Some(StreamHover { key, page, cache_epoch: self.cache_epoch,
            auth_epoch: self.yt_auth_epoch.load(Ordering::Relaxed), sc_epoch: self.sc_likes.account_epoch,
            deadline, started });
        if started { Task::none() } else { self.arm_stream_hover(deadline) }
    }

    fn arm_stream_hover(&mut self, deadline: Instant) -> Task<Message> {
        if self.stream_hover_timer { return Task::none(); }
        self.stream_hover_timer = true;
        Task::perform(async move { tokio::time::sleep_until(deadline.into()).await }, |_| Message::StreamHoverDue)
    }

    fn stream_hover_track(&self, key: &StreamHoverKey) -> Option<std::borrow::Cow<'_, Track>> {
        use std::borrow::Cow;
        match key {
            StreamHoverKey::Entity(key) => {
                let (list, index, id) = entity_stream_hover_key(key)?;
                let row = self.entity.entity_track(list, index)?;
                (row.track.id == id).then_some(Cow::Borrowed(&row.track))
            }
            StreamHoverKey::Queue(key) => {
                if let Some(raw) = key.strip_prefix("q:") {
                    let id = raw.parse::<u64>().ok()?;
                    return self.queue.iter().find_map(|(entry, track)| (entry.as_u64() == id).then_some(Cow::Borrowed(track)));
                }
                let id = key.strip_prefix("r:")?;
                self.recommendations.iter().find(|track| track.id == id).map(Cow::Borrowed)
            }
            StreamHoverKey::Home(slot) => {
                if self.home.hovered_song != Some(*slot) { return None; }
                let (item, _) = self.home.menu_card(*slot)?;
                item.to_track().map(Cow::Owned)
            }
        }
    }

    fn dispatch_stream_prefetch(&mut self) -> Task<Message> {
        use StreamPrefetchKind::{Hover, Nearby, TwoAhead};
        if !self.stream_prefetch_enabled() || self.phase == Phase::Loading { return Task::none(); }
        let hover = self.stream_hover.as_ref().filter(|hover| {
            !hover.started && hover.deadline <= Instant::now() && hover.page == self.center_page()
                && hover.cache_epoch == self.cache_epoch && hover.auth_epoch == self.yt_auth_epoch.load(Ordering::Relaxed)
                && hover.sc_epoch == self.sc_likes.account_epoch
        }).and_then(|hover| self.stream_hover_track(&hover.key)).filter(|track| self.can_prefetch_stream(track));
        if let Some(job) = &self.next_stream_prefetch {
            if job.kind == TwoAhead && !job.cancelled && job.requested_by.is_none()
                && hover.as_ref().is_some_and(|track| track.id != job.target)
            {
                self.prefetched_targets.retain(|id| id != &job.target);
                self.cancel_stream_prefetch();
            }
            return Task::none();
        }
        let nearby = if self.phase == Phase::Playing && self.loop_range.is_none() && self.queue.repeat() != Repeat::One {
            let nearby = self.nearby_tracks();
            let remaining = self.remaining_playback();
            std::array::from_fn(|index| nearby[index].filter(|track| {
                (!yandex_collection::is_yandex_id(&track.id) || yandex_prefetch_due(index, remaining))
                    && self.can_prefetch_stream(track) && !self.prefetched_targets.contains(&track.id)
            }))
        } else {
            [None; 3]
        };
        let Some((track, kind)) = nearby[0].map(|track| (std::borrow::Cow::Borrowed(track), Nearby))
            .or_else(|| hover.map(|track| (track, Hover)))
            .or_else(|| nearby[1].map(|track| (std::borrow::Cow::Borrowed(track), Nearby)))
            .or_else(|| nearby[2].map(|track| (std::borrow::Cow::Borrowed(track), TwoAhead)))
        else { return Task::none(); };
        let track = track.into_owned();
        if !self.remote_resolves.start_prefetch() { return Task::none(); }
        let target = track.id.clone();
        let guest = self.user.is_none();
        if kind == Hover {
            if let Some(hover) = &mut self.stream_hover { hover.started = true; }
        } else {
            if self.prefetched_targets.len() >= 3 { self.prefetched_targets.remove(0); }
            self.prefetched_targets.push(target.clone());
        }
        let call = CatalogCall::new();
        self.next_stream_prefetch = Some(NextStreamPrefetch {
            started_at: Instant::now(),
            generation: self.generation,
            requested_by: None,
            cache_epoch: self.cache_epoch,
            auth_epoch: self.yt_auth_epoch.load(Ordering::Relaxed),
            target: target.clone(),
            kind,
            call: call.clone(),
            cancelled: false,
        });
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    if sc_likes::is_track_id(&target) || yandex_collection::is_yandex_id(&target) {
                        catalog::resolve_with_options(track, false, None, &call)
                    } else {
                        catalog::prefetch_youtube(target, guest, &call)
                    }
                })
                    .await.ok().and_then(Result::ok)
            },
            Message::NextStreamPrefetched,
        )
    }

    fn clear_sc_prefetch(&mut self) {
        if self.next_stream_prefetch.as_ref().is_some_and(|job| sc_likes::is_track_id(&job.target)) {
            self.cancel_stream_prefetch();
        }
        if self.prepared_target.as_deref().is_some_and(sc_likes::is_track_id) { self.discard_prepared(); }
        self.prefetched_targets.retain(|id| !sc_likes::is_track_id(id));
        self.stream_cache.clear_soundcloud();
    }

    fn cancel_stream_prefetch(&mut self) {
        if let Some(prefetch) = self.next_stream_prefetch.as_mut().filter(|job| !job.cancelled) {
            prefetch.cancelled = true;
            prefetch.call.cancel_playback();
        }
    }

    fn prefetch_session_matches(&self, job: &NextStreamPrefetch) -> bool {
        !job.cancelled && !self.clearing_cache && job.cache_epoch == self.cache_epoch
            && if yandex_collection::is_yandex_id(&job.target) {
                self.yandex_ready()
            } else if sc_likes::is_track_id(&job.target) {
                self.sc_connected && self.prefs.soundcloud_enabled
            } else {
                self.youtube_prefetch_ready() && job.auth_epoch == self.yt_auth_epoch.load(Ordering::Relaxed)
            }
    }

    fn keep_forward_prefetch(&mut self) {
        let Some(job) = &self.next_stream_prefetch else { return };
        if job.requested_by.is_some() || job.kind == StreamPrefetchKind::Hover
            || job.generation.checked_add(1) != Some(self.generation)
            || self.queue.repeat() == Repeat::One || self.loop_range.is_some()
            || yandex_collection::is_yandex_id(&job.target) || !self.prefetch_session_matches(job)
        {
            return;
        }

        // При старте из кеша второй трек впереди мог стать ближайшим. Сохраняем
        // уже начатый запрос только пока он остается первым нужным по ходу очереди.
        let [next, _, second] = self.nearby_tracks();
        let wanted = |track: &&Track| self.can_prefetch_stream(track);
        let Some(kind) = forward_prefetch_kind(
            &job.target,
            next.filter(wanted).map(|t| t.id.as_str()),
            second.filter(wanted).map(|t| t.id.as_str()),
        ) else { return };

        let job = self.next_stream_prefetch.as_mut().unwrap();
        job.kind = kind;
        job.generation = self.generation;
        self.prefetched_targets.push(job.target.clone());
    }

    fn stream_prefetch_is_current(&self, job: &NextStreamPrefetch) -> bool {
        self.prefetch_session_matches(job) && match job.requested_by {
            Some(gen) => self.generation == gen && self.pending_generation == Some(gen)
                && self.track().is_some_and(|track| track.id == job.target),
            None => self.generation == job.generation && (job.kind == StreamPrefetchKind::Hover
                || self.ready() || (self.phase == Phase::Loading && self.pending_generation.is_none())),
        }
    }

    fn resolve(&mut self, skip_fast: bool) -> Task<Message> {
        if self.pending_generation != Some(self.generation) {
            return Task::none();
        }
        let Some(track) = self.track().cloned() else {
            return Task::none();
        };
        let gen = self.generation;

        if self.override_playback == Some((gen, OverridePlayback::Checking)) {
            return Task::none();
        }
        if track.local.is_none() && !self.override_playback.is_some_and(|(id, _)| id == gen) {
            if let Some((path, _)) = self.overrides.binding(&track.id) {
                self.override_playback = Some((gen, OverridePlayback::Checking));
                let id = track.id;
                let path = path.to_owned();
                let workers = Arc::clone(&self.override_workers);
                return Task::perform(async move {
                    let checked_at = Instant::now();
                    let exists = overrides::check_path(path.clone(), workers).await;
                    Message::OverrideStreamChecked { generation: gen, id, path, checked_at, exists, skip_fast }
                }, |message| message);
            }
        }

        let yandex = yandex_collection::is_yandex_id(&track.id);
        if track.needs_catalog() && yandex && !self.yandex_ready() {
            self.fail(match self.prefs.appearance.language {
                Language::En => "Connect Yandex Music in Settings to play this track",
                Language::Ru => "Для воспроизведения подключите Яндекс Музыку в настройках",
            }.into());
            return Task::none();
        }
        let soundcloud = sc_likes::is_track_id(&track.id);
        if soundcloud && track.needs_catalog() && !(self.sc_connected && self.prefs.soundcloud_enabled) {
            self.fail(tr(self.prefs.appearance.language, "settings.sc_required").into());
            return Task::none();
        }
        if !skip_fast && track.needs_catalog() {
            if let Some(cached) = self.stream_cache.get(&track.id) {
                self.pending_generation = None;
                self.load_stream(gen, cached);
                return Task::none();
            }
            // Если фоновый ответ уже в пути, используем его при запуске этого трека.
            if self.next_stream_prefetch.as_ref().is_some_and(|job|
                self.prefetch_session_matches(job) && job.target == track.id
                    && job.requested_by.is_none_or(|id| id == gen))
            {
                let job = self.next_stream_prefetch.as_mut().unwrap();
                if job.requested_by.is_some() { return Task::none(); }
                job.requested_by = Some(gen);
                let wait = prefetch_wait(job.started_at.elapsed());
                return Task::perform(async move { tokio::time::sleep(wait).await },
                    move |_| Message::PrefetchWaitExpired(gen));
            }
        }

        let remote = track.needs_catalog();
        if remote {
            match self.remote_resolves.request(gen, Instant::now()) {
                stream_resolve::Dispatch::Start => {}
                stream_resolve::Dispatch::Wait => return Task::none(),
                stream_resolve::Dispatch::WakeAt(deadline) => return Task::perform(
                    async move { tokio::time::sleep_until(deadline.into()).await },
                    |_| Message::ResolveRemoteWake,
                ),
            }
        }
        let call = catalog::CatalogCall::new();
        if remote {
            self.remote_resolves.track_call(gen, call.clone());
        }
        let cache_epoch = self.cache_epoch;
        let auth_epoch = self.yt_auth_epoch.load(Ordering::Relaxed);
        let sc_epoch = self.sc_likes.account_epoch;
        let failed = if skip_fast { self.active_origin.take() } else { None };
        let primer = (cfg!(windows) && remote && !yandex && !soundcloud && !skip_fast
            && !self.clearing_cache && !self.yt_auth_pending && self.position == 0.0 && !self.retry_paused)
            .then(|| self.transport.selection_primer(gen));
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    let stream = catalog::resolve_with_options(track, skip_fast, failed.as_deref(), &call)?;
                    if let Some(prime) = primer { prime(&stream); }
                    Ok(stream)
                })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r)
            },
            move |r| Message::Resolved(gen, remote, cache_epoch, auth_epoch, sc_epoch, r),
        )
    }

    fn retry_stream(&mut self, gen: u64) -> Option<Task<Message>> {
        let track = self.track().filter(|track| track.needs_catalog())?;
        let track_id = track.id.clone();
        self.stream_cache.invalidate(&track_id);
        if self.next_stream_prefetch.as_ref().is_some_and(|job| job.target == track_id) {
            self.cancel_stream_prefetch();
        }
        if self.stream_retried == Some(gen) { return None; }
        // Отказавший адрес больше не используем. Предзагрузка могла уже сохранить новый.
        diag_log::warn(
            "playback",
            &format!("retry_stream gen={gen} id={track_id} pos={:.2}", self.position),
        );
        self.stream_retried = Some(gen);
        let skip_fast = true;
        if self.phase != Phase::Loading { self.retry_paused = self.phase == Phase::Paused; }
        self.pending_generation = Some(gen);
        self.seeking = false;
        self.phase = Phase::Loading;
        self.notice = None;
        Some(self.resolve(skip_fast))
    }

    fn record_history_if_needed(&mut self, gen: u64) -> bool {
        if !self.prefs.privacy.history || self.history_recorded_gen == Some(gen) {
            return false;
        }
        let Some(track) = self.track().cloned() else {
            return false;
        };
        let duration = self
            .duration
            .filter(|d| d.is_finite() && *d > 0.0)
            .map(format_duration_clock)
            .or_else(|| track.duration.clone());
        self.history_recorded_gen = Some(gen);
        let source = history_store::provider(&track.id, track.local.is_some(), track.needs_catalog());
        let played_at_secs = now_secs();
        let (artists, artist_ids) = self.track_credits_for(&track)
            .map(|(names, ids)| (names.to_vec(), ids.to_vec())).unwrap_or_default();
        let recorded = self.history_store.record(StoredHistoryEntry {
            info: history_store::PlayInfo {
                listened_seconds: 0,
                album: track.album.clone(),
                album_id: self.current_album_id(),
                artists,
                artist_ids,
            },
            id: track.id.clone(),
            title: track.title.clone(),
            artist: track.artist.clone(),
            artwork: track.artwork.clone(),
            duration,
            played_at_secs,
            source: source.map(str::to_owned),
        });
        let entry = self.history_store.entries().first();
        self.history_started_key = entry.map(|entry| entry.key());
        if let Some(entry) = entry.filter(|_| recorded && self.discovery.history_materialized) {
            let today = played_at_secs / SECONDS_PER_DAY;
            if self.discovery.history.first().is_some_and(|row|
                !row.played_today || row.played_at_ms / (1000 * SECONDS_PER_DAY) != today)
            {
                for row in &mut self.discovery.history {
                    row.played_today = row.played_at_ms / (1000 * SECONDS_PER_DAY) == today;
                }
            }
            self.discovery.history.insert(0, project_history_entry(entry, today, history_entity_track(entry)));
            self.discovery.history.truncate(history_store::MAX_ENTRIES);
            self.discovery.history_rows_changed();
        }

        if self.qa.is_none() && source == Some("youtube") && !self.yt_disconnected && !self.yt_auth_pending {
            let vid = track.id;
            let epoch = Arc::clone(&self.yt_auth_epoch);
            let generation = epoch.load(Ordering::Relaxed);
            std::thread::spawn(move || {
                if epoch.load(Ordering::Relaxed) == generation {
                    let _ = catalog::add_history_item(vid, CatalogCall::new());
                }
            });
        }
        true
    }

    fn open_entity_page(&mut self, req: Option<entity_state::Request>, page: Page) -> Task<Message> {
        let Some(request) = req else {
            return Task::none();
        };
        self.set_page(page);
        if page == Page::Playlist {
            self.active_playlist_id = self
                .entity
                .current_playlist()
                .map(|p| p.id.clone())
                .or(self.active_playlist_id.clone());
        }
        let likes = if page == Page::LikedSongs {
            self.sync_sc_likes_visibility();
            self.refresh_sc_likes()
        } else {
            Task::none()
        };
        Task::batch([self.load_entity(request), self.fetch_pictures(), likes])
    }

    fn shuffle_queue(&mut self) {
        self.queue.shuffle(shuffle_index());
    }

    fn play_discovery_rows(
        &mut self, rows: Option<Vec<EntityTrack>>, selected: Option<usize>, source: Option<&str>,
    ) -> Task<Message> {
        let playable = |track: &Track| self.playable_source(track);
        let plan = if let Some(items) = rows.as_deref() {
            playable_rows(items, selected, playable)
        } else {
            let indices = 0..self.discovery.library_songs.len();
            playable_rows(
                indices.map(|i| &self.discovery.library_songs[self.discovery.library_index(i)]),
                selected,
                playable,
            )
        };
        let Some((filtered, start)) = plan else {
            return Task::none();
        };
        if selected.is_some() && self.collection_matches_queue(filtered.iter().map(|row| &row.track), source) {
            if let Some((id, _)) = self.queue.get_at(start) {
                self.wave_autoplay_pending = false;
                return self.begin(id);
            }
        }
        for row in &filtered {
            Self::store_collection_metadata(&mut self.track_artist_credits, &mut self.track_artist_ids, &mut self.track_album_ids, row);
        }
        let mut tracks: Vec<_> = if let Some(rows) = rows {
            rows.into_iter().filter(|row| row.is_available != Some(false) && self.playable_source(&row.track))
                .map(EntityTrack::into_track).collect()
        } else {
            filtered.into_iter().map(|row| row.track.clone()).collect()
        };
        if selected.is_none() {
            let mut choose = shuffle_index();
            for i in (1..tracks.len()).rev() { tracks.swap(i, choose(i)); }
        }
        self.install_playback_collection(tracks, start, source.map(str::to_owned))
    }

    fn play_collection(&mut self, tracks: Vec<Track>, start: usize, source: Option<String>) -> Task<Message> {
        if start >= tracks.len() || qa_driver::live_soundcloud() { return Task::none(); }
        if self.collection_matches_queue(tracks.iter(), source.as_deref()) {
            if let Some((selected, _)) = self.queue.get_at(start) {
                self.wave_autoplay_pending = false;
                return self.begin(selected);
            }
        }
        self.install_playback_collection(tracks, start, source)
    }

    fn prune_replaced_queue_links(&mut self, replacement: &[Track]) {
        if self.queue.len() < QUEUE_LINK_PRUNE_THRESHOLD
            // Состав скрытых результатов и коллекций недоступен до возврата на страницу.
            || self.nav_history.iter().any(|entry| match entry.page {
                Page::Catalog => Some(entry.instance) != self.search_instance,
                Page::Entity | Page::Playlist => self.entity.is_parked(entry.instance),
                _ => false,
            })
        {
            return;
        }

        let mut discarded: HashSet<_> = self.queue.iter().map(|(_, track)| track.id.as_str()).collect();
        let curated = self.discovery.wave_curated.iter().flat_map(|mix| &mix.tracks);
        for track in replacement.iter().chain(&self.recommendations).chain(curated) {
            discarded.remove(track.id.as_str());
        }
        if discarded.is_empty() { return; }
        for entry in self.history_store.entries() {
            discarded.remove(entry.id.as_str());
        }
        for row in &self.discovery.library_songs {
            discarded.remove(row.track.id.as_str());
        }
        if let Some(list) = current_credit_list(&self.entity) {
            for row in self.entity.current_entity_tracks(list) {
                discarded.remove(row.track.id.as_str());
            }
            if list == entity_view::TrackList::TopSongs {
                for row in self.entity.current_entity_tracks(entity_view::TrackList::ArtistVideos) {
                    discarded.remove(row.track.id.as_str());
                }
            }
        }
        if self.nav_history.iter().any(|entry| entry.page == Page::LikedSongs && self.entity.is_parked(entry.instance)) {
            // Back восстанавливает фактический снимок, даже пока догружаются лайки из сети.
            let (Some(liked), _) = self.entity.liked_projection() else { return; };
            for row in &liked.tracks {
                let id = row.track.id.as_str();
                let credits_preserved = self.track_artist_credits.get(id).is_none_or(|credits| {
                    credits.names == row.artists && credits.ids == row.artist_ids
                });
                let artist_preserved = !self.track_artist_ids.contains_key(id);
                let album_preserved = self.track_album_ids.get(id).is_none_or(|saved| row.album_id.as_ref() == Some(saved));
                if !credits_preserved || !artist_preserved || !album_preserved {
                    discarded.remove(id);
                }
            }
        }
        let home = self.home.page.sections.iter().flat_map(|section| &section.items);
        for item in home.chain(discovery_view::release_slices(&self.discovery).flatten()).chain(&self.discovery.library_items) {
            discarded.remove(item.id.as_str());
        }
        protect_search_track_links(&mut discarded, &self.search);
        if let Some(search) = self.outgoing_search.as_deref() {
            protect_search_track_links(&mut discarded, search);
        }
        prune_discarded_track_links(&mut self.track_artist_credits, &discarded);
        prune_discarded_track_links(&mut self.track_artist_ids, &discarded);
        prune_discarded_track_links(&mut self.track_album_ids, &discarded);
    }

    fn replace_queue(&mut self, tracks: Vec<Track>, start: usize, source: Option<String>) -> Option<QueueEntryId> {
        if start >= tracks.len() || qa_driver::live_soundcloud() { return None; }
        self.finish_yandex_station_track(false);
        self.leave_yandex_station(false);
        self.prune_replaced_queue_links(&tracks);
        let autoplay = self.queue.autoplay();
        let shuffled = self.queue.is_shuffled();
        sc_radio::install_station(&mut self.queue, tracks);
        self.queue.set_autoplay(autoplay);
        self.queue.set_source_id(source);
        let selected = self.queue.get_at(start)?.0;
        if shuffled {
            self.queue.select(selected);
            self.shuffle_queue();
        }
        Some(selected)
    }

    fn install_playback_collection(&mut self, tracks: Vec<Track>, start: usize, source: Option<String>) -> Task<Message> {
        let Some(selected) = self.replace_queue(tracks, start, source) else { return Task::none() };
        self.invalidate_recommendations();
        self.wave_autoplay_pending = false;
        self.begin(selected)
    }

    fn collection_matches_queue<'a>(&self, tracks: impl ExactSizeIterator<Item = &'a Track>, source: Option<&str>) -> bool {
        source.is_some() && self.queue.source_id() == source && !self.queue.is_shuffled()
            && self.queue.len() == tracks.len()
            && self.queue.iter().zip(tracks).all(|((_, current), next)| same_collection_track(current, next))
    }

    fn collection_track_playable(&self, track: &Track) -> bool {
        self.playable_source(track)
    }

    fn liked_collection_matches_queue(&self) -> bool {
        if self.queue.source_id() != Some("LM") || self.queue.is_shuffled() {
            return false;
        }
        let mut tracks = self.entity.current_liked_rows()
            .map(|row| &row.track).filter(|track| self.collection_track_playable(track));
        self.queue.iter().all(|(_, current)| tracks.next().is_some_and(|next| same_collection_track(current, next)))
            && tracks.next().is_none()
    }

    fn extend_active_liked_collection(&mut self) {
        let soundcloud = self.sc_connected && self.prefs.soundcloud_enabled;
        let overrides = &self.overrides;
        let yandex = self.yandex_ready();
        let mut rows = self.entity.current_liked_rows().filter(|row| {
            Self::can_play_source(&row.track, soundcloud, yandex, overrides)
        }).peekable();
        if !self.queue.iter().all(|(_, current)| rows.next().is_some_and(|next| same_collection_track(current, &next.track)))
            || rows.peek().is_none()
        {
            return;
        }
        for row in rows {
            Self::store_collection_metadata(&mut self.track_artist_credits, &mut self.track_artist_ids, &mut self.track_album_ids, row);
            self.queue.append(row.track.clone());
        }
        self.save_queue();
    }

    fn cancel_collection(&mut self) {
        if let Some(call) = self.collection_call.take() {
            self.collection_seq = self.collection_seq.wrapping_add(1);
            self.home.loading_card_id = None;
            call.cancel();
        }
    }

    fn load_collection(&mut self, card_id: String, id: String, playlist: bool) -> Task<Message> {
        if self.home.loading_card_id.as_ref() == Some(&card_id) || qa_driver::live_soundcloud()
            || yandex_collection::is_yandex_id(&id) {
            return Task::none();
        }
        self.cancel_collection();
        self.collection_seq = self.collection_seq.wrapping_add(1);
        let revision = self.collection_seq;
        let generation = self.generation;
        let call = CatalogCall::new();
        self.collection_call = Some(call.clone());
        self.home.loading_card_id = Some(card_id);
        let source = id.clone();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    use catalog::SoundCloudEntityKind;
                    if playlist && id == "MLCT" {
                        return catalog::shuffle_library_songs(call);
                    }
                    if playlist {
                        let page = if let Some(url) = catalog::soundcloud_entity_url(&id, SoundCloudEntityKind::Playlist) {
                            catalog::get_soundcloud_playlist(url, call)?
                        } else {
                            catalog::get_playlist_tracks(id, None, None, call)?
                        };
                        return Ok(page.tracks);
                    }
                    let mut album = if let Some(url) = catalog::soundcloud_entity_url(&id, SoundCloudEntityKind::Album) {
                        catalog::get_soundcloud_album(url, call)?
                    } else {
                        catalog::get_album(id, call)?
                    };
                    for row in &mut album.tracks {
                        row.album_id.get_or_insert_with(|| album.id.clone());
                    }
                    Ok(album.tracks)
                }).await.map_err(|error| error.to_string())?
            },
            move |result| Message::CollectionLoaded(revision, generation, source.clone(), result),
        )
    }

    fn open_home_item(&mut self, item: HomeItem, play_first: bool) -> Task<Message> {
        if item.is_yandex() && item.item_type == "genre" {
            return self.open_yandex_genre(item);
        }
        if yandex_collection::is_yandex_item(&item) {
            if !self.prefs.yandex_enabled { return Task::none(); }
            let page = if item.item_type == "playlist" { Page::Playlist } else { Page::Entity };
            if let Some(request) = self.entity.open_yandex_collection(item) {
                return self.open_entity_page(Some(request), page);
            }
            return Task::none();
        }
        if play_first {
            if let Some((id, playlist)) = home_view::collection_play_target(&item) {
                if qa_driver::live_soundcloud() { return Task::none(); }
                let source = self.queue.source_id();
                if self.track().is_some() {
                    if let Some(playing) = collection_card_toggle(&item, source, self.phase) {
                        self.cancel_collection();
                        return self.update(Message::SetPlaying(playing));
                    }
                    if self.phase == Phase::Loading && home_view::collection_card_matches_source(&item, source) {
                        self.cancel_collection();
                        return Task::none();
                    }
                }
                let id = id.to_owned();
                return self.load_collection(item.id, id, playlist);
            }
        }
        if let Some(track) = item.to_track() {
            if play_first && self.track().is_some_and(|current| current.id == track.id) {
                if self.ready() {
                    self.cancel_collection();
                    return self.update(Message::Toggle);
                }
                if self.phase == Phase::Loading { return Task::none(); }
            }
            self.record_track_credits(&track, &item.artists, &item.artist_ids);
            self.record_album_id(&track.id, item.album_id.as_deref());
            if play_first || !matches!(item.item_type.as_str(), "album" | "artist" | "playlist") {
                return self.update(Message::PlaySingle(track));
            }
        }
        match item.item_type.as_str() {
            "album" | "single" | "ep" => {
                let Some((id, _)) = home_view::collection_play_target(&item) else { return Task::none(); };
                let req = self.entity.open_album(id.to_owned());
                self.open_entity_page(req, Page::Entity)
            }
            "artist" => {
                let req = self.entity.open_artist(item.id);
                self.open_entity_page(req, Page::Entity)
            }
            "playlist" => {
                let Some((id, _)) = home_view::collection_play_target(&item) else { return Task::none(); };
                let id = id.to_owned();
                self.active_playlist_id = Some(id.clone());
                let page = if matches!(id.as_str(), "LM" | "VLLM") {
                    Page::LikedSongs
                } else {
                    Page::Playlist
                };
                let req = self.entity.open_playlist(id, item.title);
                self.open_entity_page(req, page)
            }
            _ => {
                if let Some(pl) = item.playlist_id {
                    self.active_playlist_id = Some(pl.clone());
                    let req = self.entity.open_playlist(pl, item.title);
                    self.open_entity_page(req, Page::Playlist)
                } else if let Some(al) = item.album_id {
                    let req = self.entity.open_album(al);
                    self.open_entity_page(req, Page::Entity)
                } else {
                    Task::none()
                }
            }
        }
    }

    fn load_search_page(&mut self, tab: Tab) -> Task<Message> {
        let Some((id, query, offset, filter, call)) = self.search.begin_page(tab) else {
            return Task::none();
        };
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || catalog::search_more(query, offset, filter, call))
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r)
            },
            move |result| Message::Paged(id, tab, result),
        )
    }

    fn resume_search_requests(&mut self) -> Task<Message> {
        let paused = self.search.take_paused();
        let mut tasks: Vec<_> = paused.pages.into_iter().map(|tab| self.load_search_page(tab)).collect();
        let soundcloud = self.prefs.soundcloud_enabled && paused.soundcloud;
        let extra = self.prefs.soundcloud_enabled && paused.extra;
        if paused.youtube || soundcloud || extra {
            let query = self.search.submitted.clone();
            let direct = self.search.soundcloud_only.then(|| catalog::soundcloud_track_url(&query)).flatten();
            let (id, youtube) = self.search.resume_root(paused.youtube);
            tasks.push(self.search_provider_tasks(id, query, direct, youtube, soundcloud, extra, false));
        }
        Task::batch(tasks)
    }

    fn search_provider_tasks(
        &mut self,
        id: u64,
        query: String,
        soundcloud_url: Option<String>,
        youtube_call: Option<CatalogCall>,
        load_soundcloud: bool,
        load_extra: bool,
        open_resolved_entity: bool,
    ) -> Task<Message> {
        let youtube = youtube_call.map_or_else(Task::none, |call| {
            let query = query.clone();
            Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || catalog::search_results(query, call))
                        .await.map_err(|e| e.to_string()).and_then(|r| r)
                },
                move |result| Message::Searched(id, result),
            )
        });
        if catalog::youtube_video_link(&query).is_some() { return youtube; }
        let soundcloud_call = (load_soundcloud || soundcloud_url.is_some()).then(|| {
            self.search.begin_soundcloud(id, soundcloud_url.as_deref(), load_soundcloud, Instant::now())
        }).flatten();
        let extra = if load_extra {
            let query = query.clone();
            self.search.begin_soundcloud_extra(id, Instant::now()).map_or_else(Task::none, |call| {
                Self::soundcloud_search_task(call, move |call| catalog::search_soundcloud_extra(query, call),
                    move |result| Message::SoundCloudExtraSearched(id, result))
            })
        } else {
            Task::none()
        };
        let soundcloud = soundcloud_call.map_or_else(Task::none, |call| {
            Self::soundcloud_search_task(
                call,
                move |call| match soundcloud_url {
                    Some(url) => catalog::resolve_soundcloud_link(url, call),
                    None => catalog::search_soundcloud(query, call).map(catalog::SoundCloudResolution::Tracks),
                },
                move |result| {
                    let result = match result {
                        Ok(catalog::SoundCloudResolution::Entity(_, _)) if !open_resolved_entity => {
                            Err(catalog::CANCELLED.to_owned())
                        }
                        result => result,
                    };
                    Message::SoundCloudSearched(id, result)
                },
            )
        });
        Task::batch([youtube, soundcloud, extra])
    }

    fn load_entity(&mut self, request: entity_state::Request) -> Task<Message> {
        if let Some(response) = disconnected_liked_response(self.yt_disconnected, &request) {
            return Task::done(Message::EntityLoaded(response));
        }
        let identity = request.identity();
        if let entity_state::Request::LikedSongs { continuation: None, refresh, .. } = &request {
            if let Some((_, snapshot, authoritative)) = self.liked_hydration.cached() {
                if !*refresh && self.liked_hydration.is_fresh() {
                    let response = if authoritative {
                        entity_state::Response::liked(identity, Ok(snapshot.clone()))
                    } else {
                        entity_state::Response::recovered_liked(identity, snapshot.clone())
                    };
                    return Task::done(Message::EntityLoaded(response));
                }
                let preview = if authoritative { Arc::clone(snapshot) } else {
                    self.entity.recovered_youtube_liked_projection(Arc::clone(snapshot))
                };
                self.entity.preview_liked_songs(identity, preview, true);
            } else if let Some(preview) = &self.liked_hydration.first_preview {
                self.entity.preview_liked_songs(identity, Arc::clone(preview), false);
            }
            self.liked_hydration.force |= *refresh;
            self.liked_hydration.waiting = Some(identity);
            if self.yt_auth_pending {
                return Task::none();
            }
            return self.start_liked_hydration();
        }
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || request.execute())
                    .await
                    .unwrap_or_else(|error| entity_state::Response::error(identity, error.to_string()))
            },
            Message::EntityLoaded,
        )
    }

    fn start_liked_hydration(&mut self) -> Task<Message> {
        if self.liked_hydration.call.is_some()
            || (self.liked_hydration.waiting.is_none() && self.liked_hydration.is_fresh())
        {
            return Task::none();
        }
        self.refresh_liked_library()
    }

    fn youtube_files(&self) -> Option<liked_mirror::Files> {
        if self.liked_hydration.mirror_unreadable { return None; }
        if self.qa.is_some() && std::env::var_os("GOYMUSIC_QA_MIRROR_TEST").is_none() {
            return None;
        }
        self.user.as_ref()?.channel_id.as_deref().and_then(liked_mirror::Files::for_account)
    }

    fn forget_youtube_progress(&mut self) {
        self.liked_hydration.pending = None;
        if let Some(files) = self.youtube_files() {
            self.write_profile(profile_writer::Kind::YoutubeProgress, false, move || liked_mirror::remove(&files.partial));
        }
    }

    fn persist_liked_ids(&mut self) {
        if self.skip_likes_import { return; }
        let Some(path) = liked_cache_path() else { return; };
        let ids = self.liked_ids_cache.clone();
        let skip = self.skip_likes_import;
        self.write_profile(profile_writer::Kind::YoutubeIds, false, move || {
            library_db::save_ids(path.parent().ok_or(std::io::ErrorKind::InvalidInput)?, &ids, skip)
        });
    }

    fn persist_imported_likes(&mut self) {
        if self.skip_likes_import || !self.prefs.privacy.mirror_likes { return; }
        let Some(files) = self.youtube_files() else { return; };
        let Some(page) = self.liked_hydration.canonical.clone().or_else(|| self.entity.youtube_liked_seed()) else { return; };
        let dates = self.entity.youtube_liked_dates().clone();
        // Импорт может завершиться в середине сетевого чтения. Не сбрасываем сохраненный курсор.
        self.write_profile(profile_writer::Kind::ImportedLikes, false, move || {
            liked_mirror::store_import(&files.complete, page, dates)
        });
    }

    fn save_youtube_library(&mut self, page: Arc<catalog::PlaylistPage>) {
        if !self.prefs.privacy.mirror_likes || self.skip_likes_import { return; }
        let Some(files) = self.youtube_files() else { return; };
        let stamp = self.liked_hydration.stamp.clone();
        let authoritative = self.liked_hydration.canonical_complete;
        let dates = self.entity.youtube_liked_dates().clone();
        let aliases = self.liked_hydration.aliases.clone();
        let ids = (authoritative && self.qa.is_none()).then(|| self.liked_ids_cache.clone());
        self.liked_hydration.pending = None;
        self.write_profile(profile_writer::Kind::YoutubeLibrary, false, move || {
            let saved = liked_mirror::Saved { authoritative, dates, aliases, page: Arc::unwrap_or_clone(page), stamp, progress: None };
            liked_mirror::commit(&files, saved, ids.as_ref())
        });
    }

    fn save_youtube_progress(&mut self, cursor: &str) {
        if !self.prefs.privacy.mirror_likes || self.skip_likes_import { return; }
        let Some(files) = self.youtube_files() else { return; };
        let state = &mut self.liked_hydration;
        if state.changed_during_read || state.counts.unparsed != 0 { return; }
        let (Some(head), Some(page)) = (state.head.as_ref(), state.page.as_ref()) else { return; };
        let count = page.tracks.len();
        let pairs = std::mem::take(&mut state.last_pairs);
        if let Some((start, previous_cursor)) = state.checkpoint.replace((count, cursor.to_owned())) {
            let delta = liked_mirror::PageDelta {
                previous_cursor, start, rows: page.tracks[start..].to_vec(), pairs, cursor: cursor.to_owned(),
                unavailable: page.unavailable_count, rpc_rows: state.counts.rpc_rows,
                pages: state.counts.pages, checked: now_secs(),
            };
            self.write_profile(profile_writer::Kind::YoutubeProgress, false, move || {
                liked_mirror::append(&files.partial, delta)
            });
        } else {
            let progress = liked_mirror::Progress {
                native_browse: state.call.as_ref().is_some_and(CatalogCall::native_liked_cursor),
                cursor: cursor.to_owned(), pages: state.counts.pages,
                targets: Vec::new(), rpc_rows: state.counts.rpc_rows };
            let stamp = liked_mirror::Stamp { head: head.clone(), checked: now_secs(), count };
            let saved = liked_mirror::Saved { authoritative: false, page: page.clone(), stamp: Some(stamp),
                progress: Some(progress), dates: Default::default(), aliases: pairs };
            self.write_profile(profile_writer::Kind::YoutubeProgress, false, move || {
                liked_mirror::write(&files.partial, saved)
            });
        }
    }

    fn apply_youtube_library(&mut self, page: &Arc<catalog::PlaylistPage>, authoritative: bool) {
        self.liked_hydration.canonical = Some(Arc::clone(page));
        self.liked_hydration.canonical_complete = authoritative;
        self.entity.remember_youtube_liked_snapshot(Arc::clone(page), authoritative);
        self.liked_index.hydrate_recovered_ids(std::iter::empty());
        let projected = self.entity.confirmed_youtube_liked_projection(Arc::clone(page));
        let mut ids: HashSet<_> = projected.tracks.iter().map(|row| row.track.id.clone()).collect();
        ids.extend(self.liked_hydration.aliases.iter().map(|(_,target)| target.clone()));
        if !authoritative { ids.extend(self.liked_ids_cache.iter().cloned()); }
        if self.liked_ids_cache != ids {
            self.liked_ids_cache = ids;
            self.liked_index.hydrate_ids(self.liked_ids_cache.iter().cloned());
            self.entity.sync_artist_likes(&self.liked_index);
            self.revision += 1;
        }
    }

    fn refresh_liked_library(&mut self) -> Task<Message> {
        if let Some(call) = self.liked_hydration.supplement.take() { call.cancel(); }
        self.liked_hydration.head = None;
        self.liked_hydration.resumed = false;
        self.liked_hydration.page = None;
        self.liked_hydration.first_preview = None;
        self.liked_hydration.cursors.clear();
        self.liked_hydration.ids.clear();
        self.liked_hydration.targets.clear();
        self.liked_hydration.incoming_aliases.clear();
        self.liked_hydration.checkpoint = None;
        self.liked_hydration.changed_during_read = false;
        self.liked_hydration.counts = LikedHydrationCounts::default();
        self.liked_hydration.call = Some(CatalogCall::new());
        self.load_liked_hydration_page(None)
    }

    fn load_liked_hydration_page(&self, cursor: Option<String>) -> Task<Message> {
        let Some(call) = self.liked_hydration.call.clone() else { return Task::none(); };
        let generation = self.yt_auth_epoch.load(Ordering::Relaxed);
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || catalog::get_liked_songs_counted(None, cursor, call))
                    .await.map_err(|error| error.to_string()).and_then(|result| result)
            },
            move |result| Message::LikedHydrated(generation, result),
        )
    }

    fn finish_liked_hydration(&mut self, generation: u64, result: Result<catalog::LikedPageRead, String>) -> Task<Message> {
        if generation != self.yt_auth_epoch.load(Ordering::Relaxed) || self.liked_hydration.call.is_none() {
            return Task::none();
        }
        // Только неверный сохраненный курсор требует нового обхода. Сетевой сбой оставляет прогресс.
        if std::mem::take(&mut self.liked_hydration.resumed)
            && result.as_ref().is_err_and(|reason| reason == catalog::INVALID_LIKED_CURSOR)
        {
            self.forget_youtube_progress();
            return self.refresh_liked_library();
        }
        if self.liked_hydration.counts.pages == 0 {
            let state = &mut self.liked_hydration;
            let force = std::mem::take(&mut state.force);
            if let Ok(read) = &result {
                let head = liked_mirror::Head::from(read);
                if force { state.pending = None; }
                if let Some(cursor) = state.resume(&head) {
                    state.counts.reported = read.reported;
                    state.head = Some(head);
                    return self.load_liked_hydration_page(Some(cursor));
                }
                if !force && !state.changed_during_read {
                    if let Some((_, page, authoritative)) = state.cached() {
                        if state.stamp.as_ref().is_some_and(|s| s.matches(&head, page.tracks.len(), now_secs())) {
                            let page = Arc::clone(page);
                            state.call = None;
                            state.counts.pages = 1;
                            state.counts.reported = read.reported;
                            state.counts.committed = authoritative;
                            state.counts.recovered = !authoritative;
                            state.cache_snapshot(Arc::clone(&page), authoritative);
                            return if authoritative {
                                self.reply_liked_hydration(Ok(page))
                            } else {
                                self.reply_recovered_likes(page)
                            };
                        }
                    }
                }
                state.head = Some(head);
            }
        }
        let first_visible = self.liked_hydration.page.as_ref().is_none_or(|page| page.tracks.is_empty());
        let terminal = match result.and_then(|page| self.liked_hydration.append_page(page)) {
            Ok(Some(cursor)) => {
                self.save_youtube_progress(&cursor);
                let mut pictures = Task::none();
                if first_visible && self.liked_hydration.cached().is_none() {
                    if let Some(page) = self.liked_hydration.page.as_ref().filter(|page| !page.tracks.is_empty()) {
                        let preview = Arc::new(page.clone());
                        if let Some(identity) = self.liked_hydration.waiting {
                            self.entity.preview_liked_songs(identity, Arc::clone(&preview), false);
                            pictures = self.fetch_pictures();
                        }
                        self.liked_hydration.first_preview = Some(preview);
                    }
                }
                return Task::batch([self.load_liked_hydration_page(Some(cursor)), pictures]);
            }
            Ok(None) => None,
            Err(error) => Some(error),
        };
        let prior = self.liked_hydration.cached().map(|(_, page, _)| Arc::clone(page));
        let baseline = prior.as_ref().map_or(0, |page| page.tracks.len())
            .max(self.entity.liked_diagnostic_counts().0);
        let snapshot = self.liked_hydration.take_snapshot(baseline, terminal.is_none());
        self.liked_hydration.call = None;
        self.liked_hydration.first_preview = None;
        self.liked_hydration.cursors = HashSet::new();
        self.liked_hydration.ids = HashSet::new();
        self.liked_hydration.targets = HashSet::new();
        self.liked_hydration.counts.committed = snapshot.as_ref().is_some_and(|(_, authoritative)| *authoritative);
        self.liked_hydration.counts.recovered = snapshot.as_ref().is_some_and(|(_, authoritative)| !*authoritative);
        self.liked_hydration.counts.failed = snapshot.is_none();
        let Some((page, authoritative)) = snapshot else {
            if let Some(page) = prior {
                return self.reply_recovered_likes(page);
            }
            return self.reply_liked_hydration(Err(terminal.unwrap_or_else(|| "Liked Songs returned no usable snapshot".into())));
        };
        // Если цепочка закончилась раньше счетчика, отсутствие строки не доказывает снятие лайка.
        let merged_chain = terminal.is_none() && !self.liked_hydration.changed_during_read
            && self.liked_hydration.counts.pages > 1 && self.liked_hydration.counts.unparsed == 0
            && self.liked_hydration.counts.reported.is_some();
        if authoritative || merged_chain {
            // Восстановление пропусков в неполном снимке само по себе не означает новый лайк.
            if let (Some(stamp), Some(head)) = (&self.liked_hydration.stamp, &self.liked_hydration.head) {
                let added = head.added_prefix(&stamp.head);
                if !added.is_empty() {
                    let at = like_time_ms();
                    self.entity.merge_youtube_liked_dates(added.iter()
                        .filter(|id| !self.liked_ids_cache.contains(*id)).map(|id| (id.clone(), at)));
                }
            }
            let state = &mut self.liked_hydration;
            if authoritative { state.aliases.clear(); }
            state.aliases.append(&mut state.incoming_aliases);
            state.aliases.sort_unstable();
            state.aliases.dedup();
        }
        self.liked_hydration.changed_during_read = false;
        if authoritative {
            self.entity.reconcile_confirmed_youtube_ratings(&page);
            let projected = self.entity.confirmed_youtube_liked_projection(Arc::clone(&page));
            self.apply_youtube_library(&page, true);
            self.liked_hydration.stamp = self.liked_hydration.head.take().map(|head| liked_mirror::Stamp {
                head, checked: now_secs(), count: projected.tracks.len(),
            });
            self.save_youtube_library(projected);
            self.liked_hydration.cache_snapshot(Arc::clone(&page), true);
            return self.reply_liked_hydration(Ok(page));
        }
        let recovered = entity_state::preserve_youtube_liked_rows(page, prior.as_deref());
        if merged_chain {
            let merged = self.entity.recovered_youtube_liked_projection(Arc::clone(&recovered));
            self.apply_youtube_library(&merged, false);
            self.liked_hydration.stamp = self.liked_hydration.head.take().map(|head| liked_mirror::Stamp {
                head, checked: now_secs(), count: merged.tracks.len(),
            });
            self.save_youtube_library(Arc::clone(&merged));
            self.liked_hydration.cache_snapshot(Arc::clone(&merged), false);
            let supplement = if self.liked_hydration.counts.reported.is_some_and(|total|
                self.liked_hydration.counts.unique_targets + self.liked_hydration.counts.unavailable < total)
            {
                let base = Arc::downgrade(&merged);
                let snapshot = Arc::clone(&merged);
                let mut known: Vec<_> = self.liked_hydration.aliases.iter().map(|(_, target)| target.clone()).collect();
                let call = CatalogCall::new();
                self.liked_hydration.supplement = Some(call.clone());
                Task::perform(async move {
                    tokio::task::spawn_blocking(move || {
                        known.extend(snapshot.tracks.iter().map(|t| t.track.id.clone()));
                        drop(snapshot);
                        catalog::library_confirmed_likes(known, &call)
                    }).await.ok().and_then(Result::ok).unwrap_or_default()
                }, move |rows| Message::LibraryLikesChecked(generation, base.clone(), rows))
            } else { Task::none() };
            return Task::batch([self.reply_recovered_likes(merged), supplement]);
        }
        self.entity.remember_youtube_liked_snapshot(Arc::clone(&recovered), false);
        self.liked_index.hydrate_recovered_ids(recovered.tracks.iter().map(|row| row.track.id.as_str()));
        self.entity.sync_artist_likes(&self.liked_index);
        self.revision += 1;
        self.liked_hydration.cache_snapshot(Arc::clone(&recovered), false);
        self.reply_recovered_likes(recovered)
    }

    fn reply_recovered_likes(&mut self, recovered: Arc<catalog::PlaylistPage>) -> Task<Message> {
        self.liked_hydration.waiting.take().map_or_else(Task::none, |identity|
            Task::done(Message::EntityLoaded(entity_state::Response::recovered_liked(identity, recovered))))
    }

    fn reply_liked_hydration(&mut self, result: Result<Arc<catalog::PlaylistPage>, String>) -> Task<Message> {
        self.liked_hydration.waiting.take().map_or_else(Task::none, |identity|
            Task::done(Message::EntityLoaded(entity_state::Response::liked(identity, result)))
        )
    }

    fn results_reset(&mut self) {
        self.revision += 1;
        self.offsets[List::Results as usize] = 0;
    }

    fn restore_search_scroll(&self) -> Task<Message> {
        operation::snap_to(
            ui::list_id(List::Results),
            operation::RelativeOffset {
                x: 0.0,
                y: self.search.scroll,
            },
        )
    }

    fn restore_entity_scroll(&self) -> Task<Message> {
        self.entity
            .scroll_target()
            .map_or_else(Task::none, |(id, offset)| {
                operation::scroll_to(id, operation::AbsoluteOffset { x: 0.0, y: offset })
            })
    }

    fn next_entry(&mut self, skipping: bool) -> Option<QueueEntryId> {
        if let Some(next) = self.queue.next_matching(false, |track| self.playable_source(track)) {
            if !skipping || Some(next) != self.queue.current_id() {
                return Some(next);
            }
        }
        if !self.queue.autoplay() { return None; }
        let current = self.track().map(|track| track.id.as_str());
        let index = self.recommendations.iter().position(|track|
            (!skipping || Some(track.id.as_str()) != current) && self.playable_source(track))?;
        let next = self.recommendations.remove(index);
        self.recommendations.retain(|track| track.id != next.id);
        Some(self.queue.append(next))
    }

    fn fail_track(&mut self, error: String) -> Task<Message> {
        let active = self.phase == Phase::Playing || (self.phase == Phase::Loading && !self.retry_paused);
        let blocked = stream_resolve::blocks_advance(&error);
        let track_id = self.track().map(|t| t.id.as_str()).unwrap_or("-");
        diag_log::error(
            "playback",
            &format!("fail_track id={track_id} pos={:.2} blocked={blocked} err={error}", self.position),
        );
        let lang = self.prefs.appearance.language;
        let error = if error == "rate_limited" {
            match lang {
                Language::En => "Request limit reached. Try again later.",
                Language::Ru => "Слишком много запросов. Попробуйте позже.",
            }.to_owned()
        } else { error };
        self.fail(error);
        if !active || blocked || self.discovery.wave_curate_building || self.wave_start.is_some() {
            return Task::none();
        }
        // Считаем треки после всех повторов. Ответ с URL еще не означает, что звук пошел.
        let advance = self.consecutive_failures.allow_skip();
        let next = if advance { self.next_entry(true) } else { None };
        let suggestions = if advance && next.is_none() && self.queue.autoplay() {
            self.finish_yandex_station_track(false);
            self.fetch_queue_recommendations(false, true)
        } else { Task::none() };
        let skipping = next.is_some() || self.suggested_advance == Some(self.generation) || self.yandex_station_waiting();
        if let Some(track) = self.track() {
            let title = &track.title;
            let toast = match (lang, skipping) {
                (Language::En, true) => format!("Track \"{title}\" is unavailable, skipping to next"),
                (Language::En, false) => format!("Could not play \"{title}\""),
                (Language::Ru, true) => format!("Трек «{title}» недоступен, включаем следующий"),
                (Language::Ru, false) => format!("Не удалось воспроизвести «{title}»"),
            };
            self.show_toast(ui::ToastKind::Error, toast);
        }
        if let Some(next) = next { return self.continue_queue(next); }
        suggestions
    }

    fn fail(&mut self, error: String) {
        self.suggested_advance = None;
        self.clear_yandex_station_advance();
        let _ = self.finish_wave_start(WaveStartPhase::Playback(self.generation));
        self.save_listening();
        self.pending_generation = None;
        self.phase = Phase::Failed;
        self.buffered = None;
        self.reset_spectrum();
        self.notice = Some(error);
        self.sync_media(false);
    }

    fn volume(&mut self, value: f32) {
        if self.qa.is_some() {
            self.prefs.volume = 0.0;
            self.transport.send(Command::Volume(0.0));
            return;
        }
        self.prefs.volume = value.clamp(0.0, 1.0);
        if self.volume_input_open && !self.volume_input_edited {
            self.volume_input_text = ((self.prefs.volume * 100.0).round() as u32).to_string();
        }
        self.transport.send(Command::Volume(self.prefs.volume));
        if self.prefs.volume > 0.0 {
            self.last_volume = self.prefs.volume;
        }
    }

    fn show_toast(&mut self, kind: ui::ToastKind, message: impl Into<String>) {
        self.toast = Some(ui::ToastState {
            message: message.into(),
            kind,
        });
        self.toast_anim = 0.0;
        self.toast_until = Some(Instant::now() + TOAST_LIFETIME);
    }

    fn target_sidebar_width(&self) -> f32 {
        self.prefs
            .appearance
            .metrics(self.width, self.sidebar_collapsed)
            .sidebar_width
    }

    fn poll_spectrum(&mut self) {
        if !(self.eq_open || self.page == Page::Equalizer)
            || self.phase != Phase::Playing
            || self.minimized
            || self.hidden_to_tray
        {
            return;
        }
        let frame = self.transport.spectrum();
        let key = (frame.generation(), frame.revision());
        if frame.seek() == self.seek_nonce {
            if frame.sample_rate() != 0 {
                self.spectrum_rate = frame.sample_rate();
            }
            if self.spectrum_key != Some(key) {
                self.spectrum_key = Some(key);
                self.spectrum.clear();
                self.spectrum.extend_from_slice(frame.bins());
            }
        }
        drop(frame);
    }

    fn needs_smooth_animation(&self) -> bool {
        if self.minimized || self.hidden_to_tray {
            return false;
        }
        let sidebar_moving = self.sidebar_anim_width != self.target_sidebar_width();
        let ambient_fading = !self.ambient_waiting && self.ambient_fade < 1.0;
        let right_target = if self.right_panel_visible { 1.0 } else { 0.0 };
        let home_toggle_target = if self.home.source == HomeSource::Yandex { 1.0 } else { 0.0 };
        let rel_toggle_target = if self.discovery.releases_source == HomeSource::Yandex { 1.0 } else { 0.0 };
        let transitions = self.title_motion.running || self.route_slide.is_some() || self.album_reveal.is_some()
            || ((self.user_menu_open || self.creating_playlist) && self.sidebar_overlay_anim < 1.0)
            || self.right_panel_anim != right_target
            || (self.eq_open && self.eq_anim < 1.0)
            || (self.cover_viewer.is_some() && self.cover_viewer_anim < 1.0)
            || (self.context_menu.is_some()
                && (self.context_menu_anim < 1.0
                    || self.context_submenu_anim != f32::from(self.context_menu_playlists_open)))
            || (self.toast.is_some() && self.toast_anim < 1.0)
            || (self.home.source_toggle_t - home_toggle_target).abs() > 0.002
            || (self.discovery.releases_toggle_t - rel_toggle_target).abs() > 0.002;
        let page_loading = match self.page {
            Page::Home | Page::Equalizer => self.home.loading || self.home.updating || self.home.loading_card_id.is_some(),
            Page::Entity => self.home.loading_card_id.is_some() || self.entity.is_loading_visible(),
            Page::Playlist | Page::LikedSongs => self.entity.is_loading_visible(),
            Page::History => (self.discovery.history_loading && self.discovery.history.is_empty())
                || (self.focused && self.motion && (self.liked_index.has_pending_ratings() || self.sc_likes.has_pending_ratings())),
            Page::NewReleases => self.discovery.releases_loading || self.home.loading_card_id.is_some(),
            Page::MyWave => (self.discovery.wave_loading && self.discovery.wave_stations.is_empty()
                && self.discovery.wave_curated.is_none())
                || self.wave_start.is_some() || self.discovery.wave_curate_building || self.soundcloud_station_loading,
            Page::Library => self.discovery.library_loading,
            Page::Local => self.discovery.local_scanning,
            Page::Catalog => self.search.searching || self.search.soundcloud_loading || self.search.soundcloud_entities_loading(),
            Page::Settings => self.electron_syncing || self.runtime_downloading,
        };
        let panel_loading = self.right_panel_visible && match self.right_panel {
            RightPanel::Queue => self.recommendations_loading || (self.focused && self.motion
                && (self.liked_index.has_pending_ratings() || self.sc_likes.has_pending_ratings())),
            RightPanel::Lyrics if self.track().is_none() => false,
            RightPanel::Lyrics if self.lyrics_mode == lyrics_view::LyricsMode::Comments => self.comments_call.is_some(),
            RightPanel::Lyrics => self.lyrics_loading,
        };
        let loading_any = self.phase == Phase::Loading || self.seeking
            || page_loading || panel_loading || self.search.suggestions_loading
            || self.browser_picker.as_ref().is_some_and(|picker| picker.entries.is_none())
            || (self.runtime_downloading && !self.runtime_status.all_ready() && !self.runtime_banner_dismissed);
        let shelf_gliding = !self.shelf_glides.is_empty()
            || (self.page == Page::Entity && self.entity.artist_carousel_moving());
        sidebar_moving || ambient_fading || transitions || loading_any
            || shelf_gliding || self.queue_scroll.is_moving() || self.queue_hover.is_moving()
            || self.track_hover.is_moving()
    }

    fn view_timed(&self) -> iced::Element<'_, Message> {
        if self.qa.is_none() { return self.view(); }
        let start = Instant::now();
        let el = self.view();
        let elapsed_us = start.elapsed().as_micros().min(u32::MAX as u128) as u32;
        if let Ok(mut buf) = self.view_times_us.try_borrow_mut() {
            if buf.len() >= 256 {
                buf.pop_front();
            }
            buf.push_back(elapsed_us);
        }
        el
    }

    fn write_perf_report(&self, path: &Path) -> Result<(), String> {
        let mut samples: Vec<f32> = self.frame_times_ms.iter().copied().collect();
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let count = samples.len();
        let median = if count == 0 {
            0.0
        } else {
            samples[count / 2]
        };
        let p95 = if count == 0 {
            0.0
        } else {
            samples[qa_driver::p95_index(count)]
        };
        let max_ms = samples.last().copied().unwrap_or(0.0);

        let mut view_samples: Vec<u32> = self.view_times_us.borrow().iter().copied().collect();
        view_samples.sort_unstable();
        let vc = view_samples.len();
        let view_median_us = if vc == 0 { 0 } else { view_samples[vc / 2] };
        let view_p95_us = if vc == 0 {
            0
        } else {
            view_samples[qa_driver::p95_index(vc)]
        };
        let view_max_us = view_samples.last().copied().unwrap_or(0);

        let backend = std::env::var("ICED_BACKEND").unwrap_or_else(|_| {
            let driver = std::env::var("WGPU_BACKEND").unwrap_or_else(|_| "auto".into());
            format!("wgpu ({driver}, tiny-skia fallback)")
        });
        let mut json = serde_json::json!({
            "renderer": backend,
            "yt_connected": self.user.is_some(),
            "library_count": self.playlists.len(),
            "buffered": self.buffered,
            "seek_nonce": self.seek_nonce,
            "last_seek_ms": self.qa.as_ref().and_then(|qa| qa.last_seek_ms),
            "linked_artists": self.track().and_then(|track| self.track_credits_for(track))
                .map_or(0, |(_, ids)| ids.iter().flatten().count()),
            "sc_connected": self.sc_connected,
            "sc_sign_in_status": self.sc_sign_in.notice(self.sc_recheck_at.is_some()).map(|(key, _)| key),
            "sc_retry_scheduled": self.sc_recheck_at.is_some(),
            "sc_refreshing": self.sc_refreshing,
            "sc_refreshable": sc_auth::refreshable(),
            "sc_rotations": sc_auth::rotations(),
            "sc_needs_login": sc_auth::needs_login(),
            "sc_likes_loaded": self.sc_likes.loaded,
            "sc_import_count": self.sc_import.len(),
            "sc_likes_count": self.sc_likes.rows.len(),
            "sc_reading": self.sc_likes.reading,
            "sc_search_count": self.search.results.soundcloud.len(),
            "sc_search_error": self.search.soundcloud_error,
            "sc_stations": self.discovery.wave_stations.iter().filter(|row| row.source == "soundcloud").count(),
            "sc_artist_count": self.search.soundcloud_extra.artists.len(),
            "sc_album_count": self.search.soundcloud_extra.albums.len(),
            "entity_count": self.entity.liked_diagnostic_counts().1
                .map_or_else(|| self.entity.active_playable_tracks().len(), |(rows, disabled)| rows - disabled),
            "liked_snapshot": self.liked_snapshot_diagnostics(),
            "queue_count": self.queue.len(),
            "sample": "window_redraw_intervals",
            "frame_count": count,
            "over_16ms": samples.iter().filter(|ms| **ms > 1000.0 / 60.0).count(),
            "median_ms": median,
            "p95_ms": p95,
            "max_ms": max_ms,
            "view_build_samples": vc,
            "view_build_median_us": view_median_us,
            "view_build_p95_us": view_p95_us,
            "view_build_max_us": view_max_us,
            "window_w": self.width.round() as u32,
            "window_h": self.height.round() as u32,
            "volume": self.prefs.volume,
            "sidebar_collapsed": self.sidebar_collapsed,
            "page": format!("{:?}", self.page),
        });
        json["interaction"] = serde_json::json!({
            "queue_offset": self.queue_scroll.offset,
            "entity_offset": self.entity.scroll_target().map(|(_, offset)| offset),
            "collection_pin": self.collection_pin_state(),
            "suggested_pending": self.recommendations_loading,
            "suggested_sources": self.recommendations.iter()
                .map(|track| match sc_radio::Source::from_track(track) {
                    sc_radio::Source::YouTube => "yt",
                    sc_radio::Source::SoundCloud => "sc",
                    sc_radio::Source::Yandex => "ya",
                }).collect::<Vec<_>>(),
            "loop_range": self.loop_range,
        });
        json["queue_links"] = serde_json::json!({
            "credits": self.track_artist_credits.len(),
            "artists": self.track_artist_ids.len(),
            "albums": self.track_album_ids.len(),
            "capacity": self.track_artist_credits.capacity() + self.track_artist_ids.capacity() + self.track_album_ids.capacity(),
        });
        json["art_cache"] = self.cache.diagnostics();
        json["cache_epoch"] = self.cache_epoch.into();
        json["clearing_cache"] = self.clearing_cache.into();
        json["nyan_frame"] = self.frame.into();
        json["focused"] = self.focused.into();
        json["normalization_measured_db"] = serde_json::json!(self.transport.measured_loudness());
        json["playback"] = serde_json::json!({
            "queue_context": self.queue.source_id().map(|source| match source {
                "history" | "LOCAL" | "LM" | "library-songs" | "MLCT" => source,
                _ => "other",
            }),
            "queue_shuffled": self.queue.is_shuffled(),
            "queue_revision": self.queue.structure_key().1,
            "radio": self.queue.source_id().is_some_and(|id| id.starts_with("RDAMVM")),
            "phase": match self.phase {
                Phase::Playing => "playing", Phase::Paused => "paused", Phase::Loading => "loading",
                Phase::Failed => "failed", _ => "idle",
            },
            "generation": self.generation,
            "gapless_repeats": self.qa.as_ref().map(|qa| qa.gapless_repeats),
            "repeat_one": self.repeat_one_enabled(),
            "position": self.position,
            "probe": self.qa.as_ref().and_then(|qa| qa.playback_probe.as_ref()).map(|p| serde_json::json!({
                "generation": p.generation, "first_audio_ms": p.first_audio_ms, "loopback": p.loopback,
                "rejected": p.rejected, "ready": p.ready(self.generation),
            })),
            "index": self.queue.current_index(),
        });
        json["catalog"] = serde_json::json!({
            "album_blur": self.album_blur.as_ref().is_some_and(|(_, frames)| frames.is_some()),
            "home_sections": self.home.page.sections.len(),
            "home_pages": self.home_pages_loaded,
            "home_append_failed": self.home.append_failed,
            "home_offset": self.home.shelf_viewports.get(&0).map(|v| v.offset),
            "home_shelf_offsets": (0..self.home.page.sections.len())
                .map(|index| self.home.shelf_viewports.get(&index).map(|viewport| viewport.offset))
                .collect::<Vec<_>>(),
            "local_tracks": self.discovery.local_tracks.len(),
            "local_metadata": self.local_track_metadata.len(),
            "local_art_urls": self.discovery.local_tracks.iter().filter(|row| row.artwork.is_some()).count(),
            "local_art_ready": self.discovery.local_tracks.iter().filter(|row| self.cache.get(&row.id).is_some()).count(),
            "local_overrides": self.overrides.len(),
            "history_count": self.history_store.len(),
            "history_materialized": self.discovery.history_materialized,
            "history_listened_count": self.history_store.entries().iter().filter(|e| e.info.listened_seconds > 0).count(),
            "history_albums": self.history_store.entries().iter().filter(|e| e.info.album.is_some()).count(),
            "likes_mirrored": self.liked_ids_cache.len(),
            "liked_network": self.entity.current_network_liked_playlist().is_some(),
            "wave_stations": self.discovery.wave_stations.len(),
        });
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(path, serde_json::to_string_pretty(&json).unwrap_or_default())
            .map_err(|e| e.to_string())
    }

    fn write_equalizer(state: &EqualizerState) -> Result<(), String> {
        preferences::equalizer_path()
            .ok_or_else(|| "Equalizer profile folder is unavailable".to_owned())
            .and_then(|path| state.save(&path).map_err(|e| e.to_string()))
    }

    fn flush_equalizer(&mut self) {
        if self.equalizer_saved_revision == self.equalizer_revision {
            return;
        }
        match Self::write_equalizer(&self.equalizer) {
            Ok(()) => self.equalizer_saved_revision = self.equalizer_revision,
            Err(error) => self.notice = Some(format!("Could not save equalizer: {error}")),
        }
    }

    fn schedule_equalizer_save(&mut self) -> Task<Message> {
        self.equalizer_revision = self.equalizer_revision.wrapping_add(1);
        let deadline = Instant::now() + EQUALIZER_SAVE_DELAY;
        if self.equalizer_save_due.replace(deadline).is_some() { return Task::none(); }
        Self::equalizer_timer(deadline)
    }

    fn equalizer_timer(deadline: Instant) -> Task<Message> {
        Task::perform(async move { tokio::time::sleep_until(deadline.into()).await }, |_| Message::SaveEqualizer)
    }

    fn set_equalizer_band(
        &mut self,
        index: usize,
        gain: f64,
        frequency: Option<f64>,
        kind: Option<BandType>,
        q: Option<f64>,
    ) -> bool {
        let Some(previous) = self.equalizer.bands.get(index).copied() else {
            return false;
        };
        self.equalizer.set_band(index, gain, frequency, kind, q);
        self.equalizer.bands.get(index).is_some_and(|band| *band != previous)
    }

    fn update_equalizer(&mut self, msg: EqualizerMessage) -> Task<Message> {
        let apply = match msg {
            EqualizerMessage::SelectBand(index) => {
                self.equalizer_view.selected_band =
                    (index < self.equalizer.bands.len()).then_some(index);
                false
            }
            EqualizerMessage::DragBand {
                index,
                frequency,
                gain,
            } => self.set_equalizer_band(index, gain, Some(frequency), None, None),
            EqualizerMessage::SetQ { index, q } => {
                let Some(band) = self.equalizer.bands.get(index) else {
                    return Task::none();
                };
                let gain = band.gain;
                self.set_equalizer_band(index, gain, None, None, Some(q))
            }
            EqualizerMessage::SetBandType { index, kind } => {
                let Some(band) = self.equalizer.bands.get(index) else {
                    return Task::none();
                };
                let gain = band.gain;
                self.set_equalizer_band(index, gain, None, Some(kind), None)
            }
            EqualizerMessage::AddBand { frequency, gain } => {
                let previous_len = self.equalizer.bands.len();
                self.equalizer.add_band(frequency, gain);
                self.equalizer.bands.len() != previous_len
            }
            EqualizerMessage::RemoveBand(index) => {
                if index >= self.equalizer.bands.len() {
                    return Task::none();
                }
                self.equalizer.remove_band(index);
                self.equalizer_view.selected_band = match self.equalizer_view.selected_band {
                    Some(selected) if selected == index => None,
                    Some(selected) if selected > index => Some(selected - 1),
                    selected => selected,
                };
                true
            }
            EqualizerMessage::ApplyPreset(id) => {
                let preset = builtin_presets()
                    .iter()
                    .chain(self.equalizer.saved.iter())
                    .find(|preset| preset.id == id)
                    .cloned();
                let Some(preset) = preset else {
                    return Task::none();
                };
                self.equalizer_view.selected_band = None;
                if self.equalizer.active_id.as_deref() == Some(preset.id.as_str())
                    && self.equalizer.bands.as_slice() == preset.bands.as_slice()
                {
                    false
                } else {
                    self.equalizer.apply_preset(&preset);
                    self.equalizer.active_id.as_deref() == Some(preset.id.as_str())
                        && self.equalizer.bands.as_slice() == preset.bands.as_slice()
                }
            }
            EqualizerMessage::DeletePreset(id) => {
                let previous_len = self.equalizer.saved.len();
                self.equalizer.delete_preset(&id);
                return if self.equalizer.saved.len() == previous_len {
                    Task::none()
                } else {
                    self.schedule_equalizer_save()
                };
            }
            EqualizerMessage::BeginSavePreset => {
                self.equalizer_view.saving_preset = true;
                self.equalizer_view.preset_name.clear();
                false
            }
            EqualizerMessage::CancelSavePreset => {
                self.equalizer_view.saving_preset = false;
                self.equalizer_view.preset_name.clear();
                false
            }
            EqualizerMessage::PresetNameChanged(name) => {
                self.equalizer_view.preset_name = name;
                false
            }
            EqualizerMessage::SavePreset(name) => {
                if self.equalizer.save_preset(&name) {
                    self.equalizer_view.saving_preset = false;
                    self.equalizer_view.preset_name.clear();
                    return self.schedule_equalizer_save();
                }
                false
            }
            EqualizerMessage::Reset => {
                let preset = flat_preset();
                self.equalizer_view.selected_band = None;
                if self.equalizer.active_id.as_deref() == Some(preset.id.as_str())
                    && self.equalizer.bands.as_slice() == preset.bands.as_slice()
                {
                    false
                } else {
                    self.equalizer.apply_preset(preset);
                    true
                }
            }
        };
        if apply {
            self.transport.send(Command::Equalizer(self.equalizer.bands.clone()));
            self.schedule_equalizer_save()
        } else {
            Task::none()
        }
    }

    #[cfg(windows)]
    fn capture_window(&mut self) {
        if let Some(window) = windows::capture(self.native_hwnd, self.prefs.window) {
            self.prefs.window = window;
        }
    }

    fn save(&mut self) {
        if self.qa.is_some() {
            return;
        }
        #[cfg(windows)]
        self.capture_window();
        if self.prefs != self.saved {
            self.transport.send(Command::Save(self.prefs.clone()));
            self.saved = self.prefs.clone();
        }
    }

    fn save_queue(&mut self) {
        self.pending_queue_save = None;
        // Не перезаписываем недоступный или несовместимый снимок пустой очередью при выходе.
        if self.qa.is_some() || self.queue_load_failed { return; }
        let Some(path) = queue_root() else {
            self.notice = Some("Queue profile folder is unavailable".to_owned());
            return;
        };
        let snapshot = self.queue.snapshot(|track| {
            (track.local.is_some() || track.needs_catalog()).then(|| (
                std::sync::Arc::clone(track), self.matching_track_artist_id(track).map(str::to_owned),
                self.track_album_ids.get(&track.id).cloned(),
            ))
        });
        self.write_profile(profile_writer::Kind::Queue, false, move || snapshot.save_filtered_sql(&path, |entry| {
            let (track, artist_id, album_id) = entry.as_ref()?;
            SavedTrack::project(track, artist_id.as_deref(), album_id.as_deref())
        }));
    }

    fn liked_snapshot_diagnostics(&self) -> serde_json::Value {
        let (seed, visible) = self.entity.liked_diagnostic_counts();
        let counts = &self.liked_hydration.counts;
        serde_json::json!({
            "seed_rows": seed,
            "visible_rows": visible.map(|(rows, _)| rows),
            "visible_disabled": visible.map(|(_, disabled)| disabled),
            "pages": counts.pages,
            "rpc_rows": counts.rpc_rows,
            "unparsed": counts.unparsed,
            "duplicate": counts.duplicate,
            "unique_targets": counts.unique_targets,
            "disabled": counts.disabled,
            "unavailable": counts.unavailable,
            "reported": counts.reported,
            "committed": counts.committed,
            "recovered": counts.recovered,
            "failed": counts.failed,
        })
    }

    fn save_listening(&mut self) {
        if self.listening_dirty {
            self.save_history(false);
        }
    }

    fn save_history(&mut self, confirm_clear: bool) {
        self.listening_dirty = false;
        self.history_clock.mark_saved();
        if self.qa.is_some() {
            if confirm_clear { self.profile_write_completed(profile_writer::Completion::HistoryCleared); }
            return;
        }
        if self.history_store.load_issue().is_some() { return; }
        let snapshot = self.history_store.clone();
        self.write_profile(profile_writer::Kind::History, confirm_clear, move || snapshot.save());
    }

    fn write_profile(&mut self, kind: profile_writer::Kind, confirm_clear: bool,
        job: impl FnOnce() -> std::io::Result<()> + Send + 'static,
    ) {
        if let Some(writer) = &self.profile_writer {
            writer.enqueue(kind, confirm_clear, job);
        } else {
            match job() {
                Err(error) => self.profile_write_completed(profile_writer::Completion::Failed(profile_writer::Failure { kind, error: error.to_string() })),
                Ok(()) if confirm_clear => self.profile_write_completed(profile_writer::Completion::HistoryCleared),
                Ok(()) => {}
            }
        }
    }

    fn profile_write_completed(&mut self, completion: profile_writer::Completion) {
        match completion {
            profile_writer::Completion::Failed(failure) => match failure.kind {
                profile_writer::Kind::Queue => self.notice = Some(format!("Could not save queue: {}", failure.error)),
                profile_writer::Kind::History | profile_writer::Kind::ImportedSoundCloud | profile_writer::Kind::ImportedLikes | profile_writer::Kind::YoutubeIds | profile_writer::Kind::YoutubeLibrary | profile_writer::Kind::YoutubeProgress => self.show_toast(ui::ToastKind::Error,
                    i18n::tr(self.prefs.appearance.language, "privacy.failed")),
            },
            profile_writer::Completion::HistoryCleared => self.show_toast(ui::ToastKind::Success,
                i18n::tr(self.prefs.appearance.language, "privacy.cleared")),
        }
    }

    fn fill_current_artist_durations(&mut self) {
        let queue = self.queue.iter().filter_map(|(_, track)| Some((track.id.as_str(), track.duration.as_deref()?)));
        let history = self.history_store.entries().iter()
            .filter_map(|entry| Some((entry.id.as_str(), entry.duration.as_deref()?)));
        self.entity.fill_current_artist_durations(queue.chain(history));
    }

    fn cleanup_history(&mut self) {
        if self.history_store.expire(self.prefs.privacy, now_secs()) > 0 {
            self.discovery.update_materialized_history(|| project_history(&self.history_store));
            self.save_history(false);
        }
    }

    fn reset_history_scroll(&mut self) -> Task<Message> {
        self.discovery.history_filter_revision = self.discovery.history_filter_revision.wrapping_add(1);
        self.discovery.history_viewports.clear();
        self.fetch_pictures()
    }

    fn save_profile(&mut self) {
        if self.qa.is_some() || self.profile_shutdown_saved { return; }
        self.profile_shutdown_saved = true;
        self.save();
        self.save_queue();
        self.save_history(false);
        self.flush_equalizer();
        let _ = self.overrides.save();
        if let Some(writer) = &self.profile_writer { writer.flush(); }
    }

    fn shutdown_cleanup(&mut self) {
        diag_log::info("shutdown", "shutdown_cleanup");
        if let Some(job) = self.update_job.take() { job.cancel(); }
        self.cancel_lyrics_request();
        #[cfg(windows)]
        if self.handoff_window_registered {
            if let Some(root) = queue_root() {
                windows::unregister_handoff_window(self.native_hwnd, &root);
                electron_handoff::reset_link_mailbox(&root);
            }
            self.handoff_window_registered = false;
        }
        self.remote_resolves.cancel_current();
        self.cancel_curated_mix();
        self.cancel_sc_local_sync();
        self.save_profile();
        catalog::shutdown();
    }

    fn sync_media(&mut self, metadata: bool) {
        #[cfg(windows)]
        if let Some(media) = &mut self.media {
            if metadata {
                if let Some((_, track)) = self.queue.current() {
                    media.metadata(track, self.duration);
                }
            }
            media.playback(self.phase, self.position);
        }
        #[cfg(not(windows))]
        let _ = metadata;
    }

    fn handle_rate(&mut self, id: String, status: LikeStatus) -> Task<Message> {
        if yandex_collection::is_yandex_id(&id) { return self.rate_yandex_track(id, status); }
        if sc_likes::is_track_id(&id) {
            return self.rate_soundcloud_track(id, status);
        }
        let Some(seq) = self.liked_index.begin_rating(&id, status) else { return Task::none(); };
        self.entity.sync_artist_likes(&self.liked_index);
        self.revision += 1;
        let id_for_msg = id.clone();
        let row = (status == LikeStatus::Like).then(|| self.liked_rating_row(&id)).flatten().map(Box::new);
        let epoch = Arc::clone(&self.yt_auth_epoch);
        let generation = epoch.load(Ordering::Relaxed);
        let rate = Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    if epoch.load(Ordering::Relaxed) != generation {
                        return Err("YouTube Music account changed".into());
                    }
                    catalog::rate_song(id, status, CatalogCall::new())
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r)
            },
            move |result| Message::Rated(LikedRatingResult { id: id_for_msg.clone(), generation, seq, status, row: row.clone(), result }),
        );
        if self.page == Page::History && self.discovery.history_liked_only {
            Task::batch([rate, self.fetch_pictures()])
        } else {
            rate
        }
    }

    fn liked_rating_row(&self, id: &str) -> Option<EntityTrack> {
        if let Some(row) = self.entity.rating_track(id) {
            return Some(row.clone());
        }
        if let Some(entry) = self.history_store.entries().iter().find(|entry| history_matches_track_id(entry, id)) {
            return Some(history_entity_track(entry));
        }
        let track = self.queue.iter().map(|(_, track)| track)
            .chain(self.search.results.tracks.iter())
            .chain(self.search.results.top.iter().filter_map(|row| match row {
                catalog::SearchResult::Song(track) | catalog::SearchResult::Video(track) => Some(track),
                _ => None,
            }))
            .find(|track| track.id == id)
            .cloned()
            .or_else(|| self.home.page.sections.iter().flat_map(|section| &section.items)
                .find(|item| item.id == id).and_then(HomeItem::to_track))?;
        let (artists, artist_ids) = self.track_credits_for(&track)
            .map(|(names, ids)| (names.to_vec(), ids.to_vec())).unwrap_or_default();
        Some(EntityTrack::new(crate::catalog::EntityTrackData {
            album: track.album.clone(), duration: track.duration.clone(),
            album_id: self.track_album_ids.get(id).cloned(),
            track, artists, artist_ids, playlist_id: None, audio_playlist_id: None, views: None,
            is_popular: false, like_status: Some("LIKE".into()), is_available: Some(true),
        }))
    }

    fn pending_rating_button(&self, id: &str) -> Option<LikeStatus> {
        if sc_likes::is_track_id(id) {
            self.sc_likes.requested_rating(id).map(|_| LikeStatus::Like)
        } else if self.yandex_like_pending(id) {
            Some(LikeStatus::Like)
        } else {
            self.liked_index.pending_rating_button(id)
        }
    }

    fn history_rating_controls(&self, entry: &discovery_view::HistoryEntry) -> discovery_view::HistoryRatingControls {
        let track = &entry.track.track;
        let id = &track.id;
        let available = track.needs_catalog() && entry.track.is_available != Some(false);
        let (like, dislike, provider_epoch) = if yandex_collection::track_id(id).is_some() {
            let ready = available && self.yandex_ready() && !self.yandex_updating && !qa_driver::live_soundcloud();
            (true, false, ready.then_some(self.yandex_auth_revision))
        } else if sc_likes::is_track_id(id) {
            let ready = available && self.qa.is_none() && self.sc_connected && self.prefs.soundcloud_enabled
                && self.sc_local_sync.is_none() && !sc_auth::needs_login()
                && (!self.prefs.sc_local_likes || self.sc_local_owner().is_some());
            (true, false, ready.then_some(self.sc_likes.account_epoch))
        } else if catalog::youtube_video_id(id) {
            let ready = available && !self.yt_auth_pending && self.user.is_some();
            (true, true, ready.then(|| self.yt_auth_epoch.load(Ordering::Relaxed)))
        } else {
            (false, false, None)
        };
        discovery_view::HistoryRatingControls {
            rating: self.requested_like_status(id),
            pending: self.pending_rating_button(id),
            provider_epoch, like, dislike,
        }
    }

    fn sync_sc_likes_visibility(&mut self) {
        self.entity.set_liked_source_availability(self.prefs.soundcloud_enabled, self.prefs.yandex_enabled);
        let signed_in = self.sc_connected || (!sc_auth::needs_login() && sc_auth::account_id().is_some());
        let imported = self.prefs.soundcloud_enabled && !signed_in && !self.sc_import.is_empty()
            && sc_auth::token().is_none();
        let visible = self.prefs.soundcloud_enabled && (signed_in || imported);
        self.entity.set_sc_import_visible(imported);
        let account_rows = if visible && !imported { self.sc_likes.visible_rows() } else { std::borrow::Cow::Borrowed(&[] as &[sc_likes::LikedTrack]) };
        let rows = if imported {
            self.sc_import.as_slice()
        } else if visible {
            account_rows.as_ref()
        } else {
            &[]
        };
        self.liked_index.hydrate_soundcloud(rows);
        self.entity.set_soundcloud_likes(
            (visible && (self.sc_likes.loaded || !rows.is_empty())).then_some(rows),
        );
        self.sync_yandex_likes();
        self.revision += 1;
    }

    fn reset_sc_likes(&mut self) {
        self.clear_sc_prefetch();
        self.cancel_sc_local_sync();
        self.sc_cache_loading = false;
        self.sc_local_cache_error = false;
        self.sc_likes.disconnect();
        self.sync_sc_likes_visibility();
    }

    fn read_sc_cache(&mut self, account: Option<&str>) -> Task<Message> {
        self.sc_likes.invalidate_read();
        let Some(profile) = preferences::equalizer_path() else { return Task::none() };
        let Some(job) = account.zip(profile.parent())
            .and_then(|(id, dir)| self.sc_likes.load_account(id, dir).ok())
        else { return Task::none() };
        self.sc_cache_loading = true;
        self.sc_local_cache_error = false;
        let epoch = self.sc_likes.account_epoch;
        Task::perform(async move {
            tokio::task::spawn_blocking(move || job.read()).await
                .map_err(|_| "Could not read the SoundCloud library cache".to_owned())?
        }, move |snapshot| Message::SoundCloudCacheRead(epoch, snapshot))
    }

    fn write_sc_cache(&self) -> Task<Message> {
        let Some(job) = self.sc_likes.cache_write() else { return Task::none() };
        Task::perform(async move {
            matches!(tokio::task::spawn_blocking(move || job.write()).await, Ok(Ok(())))
        }, Message::SoundCloudCacheWritten)
    }

    fn refresh_sc_likes(&mut self) -> Task<Message> {
        if !self.prefs.soundcloud_enabled || !self.sc_connected
            || self.sc_cache_loading || self.sc_likes.reading || self.sc_local_sync.is_some() || self.sc_likes.has_pending_ratings() || (self.qa.is_some() && !qa_driver::live_soundcloud())
        {
            return Task::none();
        }
        let Some(token) = load_service_token("sc_token.txt") else { return Task::none() };
        self.sc_likes.reading = true;
        let epoch = self.sc_likes.epoch;
        let cached = if std::env::var_os("GOYMUSIC_RESYNC_LIBRARY").is_some() { None }
            else { self.sc_likes.likes_fingerprint() };
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || sc_likes::fetch(&token, cached))
                    .await.map_err(|_| "Could not load SoundCloud likes".to_owned())?
            },
            move |result| Message::SoundCloudLikesLoaded(epoch, result),
        )
    }

    fn rate_soundcloud_track(&mut self, id: String, status: LikeStatus) -> Task<Message> {
        if self.qa.is_some() {
            return Task::none();
        }
        if status == LikeStatus::Dislike {
            self.notice = Some(match self.prefs.appearance.language {
                Language::En => "SoundCloud supports likes only.",
                Language::Ru => "В SoundCloud доступны только лайки.",
            }.into());
            return Task::none();
        }
        let liked = status == LikeStatus::Like;
        if self.sc_local_sync.is_some() {
            return Task::none();
        }
        if self.prefs.sc_local_likes || (!liked && self.sc_likes.is_local(&id)) {
            let lang = self.prefs.appearance.language;
            if self.sc_local_owner().is_none() {
                self.show_toast(ui::ToastKind::Info, tr(lang, "settings.sc_local_sign_in"));
                return Task::none();
            }
            let known = self.queue.iter().find(|(_, track)| track.id == id).map(|(_, track)| track.clone())
                .or_else(|| self.search.results.soundcloud.iter().find(|track| track.url == id).map(|track| track.to_track()));
            return match self.sc_likes.change_local(&id, liked, known.as_ref()) {
                Ok(true) => {
                    self.sync_sc_likes_visibility();
                    self.fetch_pictures()
                }
                Ok(false) => {
                    if !liked && self.sc_likes.entry(&id).is_some() {
                        self.show_toast(ui::ToastKind::Info, tr(lang, "settings.sc_local_remote_unchanged"));
                    }
                    Task::none()
                }
                Err(_) => {
                    self.show_toast(ui::ToastKind::Error, tr(lang, "settings.sc_local_failed"));
                    Task::none()
                }
            };
        }
        let token = (self.prefs.soundcloud_enabled && self.sc_connected)
            .then(|| load_service_token("sc_token.txt")).flatten();
        let Some(token) = token else {
            self.notice = Some(match self.prefs.appearance.language {
                Language::En => "Connect SoundCloud in Settings to like tracks.",
                Language::Ru => "Подключите SoundCloud в настройках, чтобы ставить лайки.",
            }.into());
            return Task::none();
        };
        let previous = self.sc_likes.requested_rating(&id);
        let request = self.sc_likes.queue_rating(&id, liked);
        if self.sc_likes.requested_rating(&id) != previous {
            self.revision += 1;
        }
        let Some(request) = request else {
            return Task::none();
        };
        self.start_sc_rating(token, request)
    }

    fn sc_local_owner(&self) -> Option<String> {
        if self.sc_connected && self.prefs.soundcloud_enabled && !sc_auth::needs_login() {
            return sc_auth::account_id().filter(|account| self.sc_likes.owns_local_likes(account));
        }
        None
    }

    fn cancel_sc_local_sync(&mut self) {
        if let Some(cancelled) = self.sc_local_sync.take() {
            cancelled.store(true, Ordering::Release);
        }
    }

    fn sync_sc_local_likes(&mut self, epoch: u64) -> Task<Message> {
        if self.qa.is_some() || self.page != Page::Settings || epoch != self.sc_likes.account_epoch
            || self.sc_local_sync.is_some() || self.sc_likes.has_pending_ratings()
        {
            return Task::none();
        }
        let Some(account) = self.sc_local_owner() else { return Task::none(); };
        let Some(token) = sc_auth::token() else { return Task::none(); };
        let ids = self.sc_likes.local_sync_batch(&account);
        let attempted = ids.len();
        if attempted == 0 { return Task::none(); }
        let cancelled = Arc::new(AtomicBool::new(false));
        self.sc_local_sync = Some(cancelled.clone());
        self.sc_likes.invalidate_read();
        let completion = cancelled.clone();
        Task::perform(async move {
            tokio::task::spawn_blocking(move || {
                let mut successful: Vec<(String, sc_likes::LikedTrack)> = Vec::new();
                let mut skipped = Vec::new();
                for id in ids {
                    if cancelled.load(Ordering::Acquire) || sc_auth::account_id().as_deref() != Some(account.as_str()) {
                        break;
                    }
                    if let Some((_, track)) = successful.iter().find(|(_, track)| sc_likes::local_sync_matches(track, &id)) {
                        successful.push((id, track.clone()));
                        continue;
                    }
                    match sc_likes::rate_local_like(&token, &id) {
                        Ok(track) => successful.push((id, track)),
                        Err(sc_likes::LocalSyncError::TrackUnavailable) => skipped.push(id),
                        Err(sc_likes::LocalSyncError::Stop) => break,
                    }
                }
                (successful, skipped)
            }).await.unwrap_or_default()
        }, move |(successful, skipped)| {
            Message::SoundCloudLocalSyncFinished(epoch, completion.clone(), attempted, successful, skipped)
        })
    }

    fn start_sc_rating(&self, token: String, request: sc_likes::RatingRequest) -> Task<Message> {
        let account_epoch = self.sc_likes.account_epoch;
        let work = request.clone();
        let browser = self.prefs.sc_browser.clone();
        #[cfg(windows)]
        let bounds = windows::soundcloud_login_bounds(self.native_hwnd);
        #[cfg(not(windows))]
        let bounds = None;
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    sc_likes::rate_interactive(&token, &work.id, work.liked, browser, bounds)
                })
                .await
                .map_err(|_| "Could not update the SoundCloud like".to_owned())?
            },
            move |result| Message::SoundCloudTrackRated(account_epoch, request.clone(), result),
        )
    }

    fn open_rename_playlist(&mut self, id: String, title: String) -> Task<Message> {
        if !catalog::renamable_playlist_id(&id) || self.playlist_renames_pending.contains(&id) {
            return Task::none();
        }
        self.close_context_menu();
        self.user_menu_open = false;
        self.creating_playlist = true;
        self.new_playlist_name = title.clone();
        self.renaming_playlist = Some((id, title));
        self.sidebar_overlay_anim = if self.motion { 0.0 } else { 1.0 };
        operation::focus(ui::playlist_dialog_input_id())
    }

    fn trigger_create_playlist(&mut self, title: String) -> Task<Message> {
        let trimmed = title.trim().to_owned();
        if trimmed.is_empty() {
            return Task::none();
        }
        self.creating_playlist = false;
        self.renaming_playlist = None;
        self.new_playlist_name.clear();
        self.discovery.creating_playlist = false;
        self.discovery.new_playlist_title.clear();
        let display_title = trimmed.clone();
        self.youtube_write(
            move |call| catalog::create_playlist(trimmed, call),
            move |result| Message::PlaylistCreated(display_title, result),
        )
    }

    fn handle_qa_command(&mut self, cmd: qa_driver::QaCommand) -> Task<Message> {
        use qa_driver::{QaCommand, QaLyricsMode, QaPage, QaPanel, QaSidebar};
        match cmd {
            QaCommand::Wait(_) | QaCommand::WaitHome(_) | QaCommand::WaitPlaying(_) | QaCommand::WaitSoundCloud => Task::none(),
            QaCommand::Page(page) => {
                let target = match page {
                    QaPage::Home => Page::Home,
                    QaPage::NewReleases => Page::NewReleases,
                    QaPage::Liked => Page::LikedSongs,
                    QaPage::Local => Page::Local,
                    QaPage::MyWave => Page::MyWave,
                    QaPage::History => Page::History,
                    QaPage::Library => Page::Library,
                    QaPage::Settings => Page::Settings,
                    QaPage::Equalizer => Page::Equalizer,
                };
                self.update(Message::Page(target))
            }
            QaCommand::Panel(panel) => match panel {
                QaPanel::Lyrics => {
                    self.right_panel_visible = true;
                    self.right_panel = RightPanel::Lyrics;
                    self.fetch_lyrics(false)
                }
                QaPanel::Queue => {
                    self.right_panel_visible = true;
                    self.right_panel = RightPanel::Queue;
                    self.focus_current_queue_track();
                    self.fetch_pictures()
                }
                QaPanel::Close => {
                    self.right_panel_visible = false;
                    Task::none()
                }
            },
            QaCommand::LyricsMode(mode) => match mode {
                QaLyricsMode::Synced => {
                    self.lyrics_mode = lyrics_view::LyricsMode::Synced;
                    self.fetch_lyrics(false)
                }
                QaLyricsMode::Static => {
                    self.lyrics_mode = lyrics_view::LyricsMode::Static;
                    self.fetch_lyrics(false)
                }
                QaLyricsMode::Comments => {
                    self.lyrics_mode = lyrics_view::LyricsMode::Comments;
                    self.fetch_comments(None, false)
                }
            },
            QaCommand::HoverCard(opt) => {
                self.home.hovered_card = opt.and_then(|index| self.home.indexed_hover_slot(index, false));
                Task::none()
            }
            QaCommand::HoverSong(opt) => {
                self.home.hovered_song = opt.and_then(|index| self.home.indexed_hover_slot(index, true));
                if let Some(slot) = self.home.hovered_song {
                    return self.set_stream_hover(StreamHoverKey::Home(slot), true);
                }
                if self.stream_hover.as_ref().is_some_and(|hover| matches!(hover.key, StreamHoverKey::Home(_))) {
                    self.stream_hover = None;
                }
                Task::none()
            }
            QaCommand::HoverShelf(opt) => {
                self.home.hovered_section = opt;
                Task::none()
            }
            QaCommand::HoverQueue(opt) => {
                let key = opt.and_then(|index| {
                    self.queue.get_at(index).map(|(id, _)| ui::queue_row_key(id)).or_else(|| {
                        let suggested_index = index.checked_sub(self.queue.len())?;
                        self.recommendations.get(suggested_index).map(ui::suggested_row_key)
                    })
                });
                self.queue_hover.set(key.clone(), Instant::now(), self.motion);
                if let Some(key) = key { return self.set_stream_hover(StreamHoverKey::Queue(key), true); }
                if self.stream_hover.as_ref().is_some_and(|hover| matches!(hover.key, StreamHoverKey::Queue(_))) {
                    self.stream_hover = None;
                }
                Task::none()
            }
            QaCommand::HoverTrack(opt) => {
                self.entity_hovered_row = opt;
                let key = opt.and_then(|index| {
                    let list = current_credit_list(&self.entity)?;
                    let row = self.entity.entity_track(list, index)?;
                    Some(format!("entity:{list:?}:{index}:{}", row.track.id))
                });
                if let Some(key) = key { return self.set_stream_hover(StreamHoverKey::Entity(key), true); }
                if self.stream_hover.as_ref().is_some_and(|hover| matches!(hover.key, StreamHoverKey::Entity(_))) {
                    self.stream_hover = None;
                }
                Task::none()
            }
            QaCommand::PlayYoutube(id) => {
                let track = Track::from_saved_catalog(id, "QA".into(), "YouTube".into());
                self.qa_play_track(Some(Message::PlaySingle(track)))
            }
            QaCommand::CycleRepeat => self.update(Message::CycleRepeat),
            QaCommand::PlayLocal(index) => {
                let action = self.discovery.local_tracks.get(index).map(|track|
                    Message::Discovery(discovery_view::Message::PlayLocal(index, track.id.clone())));
                self.qa_play_track(action)
            }
            QaCommand::PlayFirstSong => self.handle_qa_play_song_index(0),
            QaCommand::PlaySongIndex(index) => self.handle_qa_play_song_index(index),
            QaCommand::OpenFirstAlbum => {
                let found = self
                    .home
                    .page
                    .sections
                    .iter()
                    .flat_map(|s| s.items.iter())
                    .find(|item| item.item_type == "album" || item.album_id.is_some())
                    .cloned();
                if let Some(item) = found {
                    self.open_home_item(item, false)
                } else {
                    Task::none()
                }
            }
            QaCommand::OpenFirstPlaylist => {
                let found = self
                    .playlists
                    .iter()
                    .find(|pl| {
                        !matches!(pl.id.as_str(), "LM" | "SE")
                            && !matches!(
                                pl.title.trim(),
                                "Liked Music" | "Понравившаяся музыка"
                            )
                    })
                    .map(|pl| pl.id.clone());
                if let Some(id) = found {
                    self.update(Message::OpenPlaylist(id))
                } else {
                    Task::none()
                }
            }
            QaCommand::Sidebar(state) => {
                self.sidebar_collapsed = matches!(state, QaSidebar::Collapse);
                Task::none()
            }
            QaCommand::Lang(code) => {
                let lang = if code.eq_ignore_ascii_case("ru") {
                    Language::Ru
                } else {
                    Language::En
                };
                self.update(Message::Language(lang))
            }
            QaCommand::Resize { width, height } => self.window_id.map_or_else(Task::none, |id| {
                window::resize(id, Size::new(width as f32, height as f32))
            }),
            QaCommand::Screenshot(path) => self.window_id.map_or_else(
                || {
                    if let Some(qa) = self.qa.as_mut() {
                        qa.complete_screenshot();
                    }
                    Task::none()
                },
                |id| {
                    window::screenshot(id)
                        .map(move |shot| Message::QaScreenshot(path.clone(), shot))
                },
            ),
            QaCommand::SeekPercent(pct) => {
                if let Some(duration) = self.duration {
                    let target = duration * (pct.clamp(0.0, 100.0) as f64 / 100.0);
                    return self.update(Message::Seek(target));
                }
                Task::none()
            }
            QaCommand::Search(query) => {
                self.search.query = query;
                return self.update(Message::Search);
            }
            QaCommand::OpenFirstArtist => {
                let artist_id = self
                    .home
                    .page
                    .sections
                    .iter()
                    .flat_map(|s| s.items.iter())
                    .find_map(|item| {
                        if item.item_type == "artist" && !item.id.trim().is_empty() {
                            Some(item.id.clone())
                        } else {
                            item.artist_ids.iter().flatten().find(|s| !s.trim().is_empty()).cloned()
                        }
                    });
                if let Some(id) = artist_id {
                    let req = self.entity.open_artist(id);
                    return self.open_entity_page(req, Page::Entity);
                }
                Task::none()
            }
            QaCommand::ToggleEqualizer => self.update(Message::ToggleEqualizer),
            QaCommand::ToggleHistoryCharts => self.update(Message::Discovery(discovery_view::Message::ToggleHistoryCharts)),
            QaCommand::ScrollQueue(pixels) => operation::scroll_by(
                ui::list_id(List::Queue),
                operation::AbsoluteOffset { x: 0.0, y: pixels },
            ),
            QaCommand::Back => self.update(Message::GoBack),
            QaCommand::ScrollSettings(pixels) => operation::scroll_by(
                ui::settings_scroll_id(),
                operation::AbsoluteOffset { x: 0.0, y: pixels },
            ),
            QaCommand::ScrollHome(pixels) => operation::scroll_by(
                iced::widget::Id::new("home-feed"),
                operation::AbsoluteOffset { x: 0.0, y: pixels },
            ),
            QaCommand::SoundCloudArtist | QaCommand::SoundCloudAlbum | QaCommand::SoundCloudPlaylist => {
                let extra = &self.search.soundcloud_extra;
                let (entries, kind) = match cmd {
                    QaCommand::SoundCloudArtist => (&extra.artists, catalog::SoundCloudEntityKind::Artist),
                    QaCommand::SoundCloudAlbum => (&extra.albums, catalog::SoundCloudEntityKind::Album),
                    _ => (&extra.albums, catalog::SoundCloudEntityKind::Playlist),
                };
                let Some(entry) = entries.first() else { return Task::none() };
                self.update(Message::OpenSoundCloudEntity(entry.url.clone(), kind))
            }
            QaCommand::SoundCloudQueue => {
                self.update(Message::Entity(entity_view::Message::QueueAll(entity_view::TrackList::Playlist)))
            }
            QaCommand::SoundCloudStations => {
                self.update(Message::Discovery(discovery_view::Message::SelectWaveSource(WaveSource::SoundCloud)))
            }
            QaCommand::FocusSoundCloudAccess => operation::focus(iced::widget::Id::new("settings.sc_access")),
            QaCommand::FocusSoundCloudRefresh => operation::focus(iced::widget::Id::new("settings.sc_refresh")),
            QaCommand::SoundCloudLogin => {
                if qa_driver::live_soundcloud() && !self.sc_connected && sc_auth::token().is_none() {
                    self.update(Message::ConnectSoundCloud)
                } else { Task::none() }
            }
            QaCommand::SoundCloudRefresh => {
                if qa_driver::live_soundcloud() && self.sc_connected && sc_auth::refreshable() {
                    self.update(Message::CheckSoundCloudSession(true))
                } else { Task::none() }
            }
            QaCommand::QueueLiked => {
                self.update(Message::Entity(entity_view::Message::QueueAll(entity_view::TrackList::LikedSongs)))
            }
            QaCommand::PerfReset => {
                self.frame_times_ms.clear();
                self.view_times_us.get_mut().clear();
                self.last_anim_tick.set(None);
                Task::none()
            }
            QaCommand::PerfReport(path) => {
                if let Err(err) = self.write_perf_report(&path) {
                    eprintln!("QA perf_report error: {err}");
                }
                Task::none()
            }
            QaCommand::Quit => {
                self.force_quit = true;
                self.shutdown_cleanup();
                iced::exit()
            }
        }
    }

    fn qa_waiting_for_sc(&self) -> bool {
        qa_driver::live_soundcloud() && (self.sc_sign_in.busy() || self.sc_refreshing
            || (self.qa.as_ref().and_then(|qa| qa.peek()) == Some(&qa_driver::QaCommand::WaitSoundCloud)
                && (!self.sc_connected || self.sc_cache_loading || self.sc_likes.reading)))
    }

    fn qa_play_track(&mut self, action: Option<Message>) -> Task<Message> {
        let Some(qa) = self.qa.as_mut() else { return Task::none() };
        qa.playback_probe = Some(qa_driver::PlaybackProbe::new(self.generation + 1));
        self.queue.set_autoplay(false);
        let task = action.map_or_else(Task::none, |message| self.update(message));
        if let Some(probe) = self.qa.as_mut().and_then(|qa| qa.playback_probe.as_mut()) {
            probe.rejected = self.generation != probe.generation;
        }
        task
    }

    fn handle_qa_play_song_index(&mut self, index: usize) -> Task<Message> {
        if let Some(qa) = self.qa.as_mut() { qa.playback_probe = None; }
        let mut tracks = self
            .home
            .page
            .sections
            .iter()
            .flat_map(|s| s.items.iter())
            .filter_map(|item| {
                item.to_track()
                    .map(|track| (track, item.artists.clone(), item.artist_ids.clone()))
            });
        if let Some((track, artists, artist_ids)) = tracks.nth(index) {
            self.record_track_credits(&track, &artists, &artist_ids);
            return self.play_single(track);
        }
        if let Some(local) = self.discovery.local_tracks.get(index).cloned() {
            return self.play_single(local);
        }
        Task::none()
    }

    fn handle_tray_action(&mut self, action: TrayAction) -> Task<Message> {
        match action {
            TrayAction::Restore => {
                self.hidden_to_tray = false;
                self.sync_visibility();
                #[cfg(windows)]
                windows::restore_from_tray(self.native_hwnd);
                self.window_id.map_or_else(Task::none, |id| {
                    window::set_mode(id, window::Mode::Windowed).chain(window::gain_focus(id))
                })
            }
            TrayAction::TogglePlay => self.update(Message::Toggle),
            TrayAction::Next => self.update(Message::Next),
            TrayAction::Quit => {
                self.force_quit = true;
                self.shutdown_cleanup();
                iced::exit()
            }
        }
    }

    fn center_page(&self) -> CenterPage {
        CenterPage { page: self.page, instance: self.page_instance, entity: self.entity.route() }
    }

    fn repeat_one_enabled(&self) -> bool {
        self.queue.repeat() == Repeat::One && self.loop_range.is_none()
            && self.wave_start.is_none() && !self.discovery.wave_curate_building
    }

    fn update(&mut self, msg: Message) -> Task<Message> {
        if matches!(&msg, Message::Tab(_) | Message::EscapeOverlay { .. }
            | Message::Entity(entity_view::Message::SheetFromKeyboard(_)))
        {
            self.artist_keyboard_focus_visible = true;
        }
        let (msg, keyboard_sheet) = match msg {
            Message::Entity(entity_view::Message::SheetFromKeyboard(action)) =>
                (Message::Entity(entity_view::Message::Page(action)), true),
            msg => (msg, false),
        };
        let previous = self.center_page();
        let history_was_visible = previous.page == Page::History
            || self.route_slide.is_some_and(|slide| slide.outgoing.page == Page::History);
        let previous_kind = self.entity.current_kind();
        let back = matches!(msg, Message::GoBack
            | Message::Entity(entity_view::Message::Page(entity_view::PageAction::Back)));
        if back && self.route_slide.is_some_and(RouteSlide::closing_artist_sheet) {
            return Task::none();
        }
        let lyrics_were_open = self.lyrics_panel_is_open();
        let repeat_one = self.repeat_one_enabled();
        let mut task = self.handle_message(msg);
        if repeat_one != self.repeat_one_enabled() {
            self.transport.send(Command::RepeatOne(self.repeat_one_enabled()));
        }
        match (lyrics_were_open, self.lyrics_panel_is_open()) {
            (true, false) => self.cancel_lyrics_request(),
            (false, true) => task = Task::batch([task, self.fetch_lyrics(false)]),
            _ => {}
        }
        if self.next_stream_prefetch.as_ref().is_some_and(|job| !job.cancelled && !self.stream_prefetch_is_current(job)) {
            self.cancel_stream_prefetch();
        }
        self.update_title_motion();
        let current = self.center_page();
        if current != previous {
            if self.stream_hover.as_ref().is_some_and(|hover| hover.page != current) { self.stream_hover = None; }
            if let Some(call) = self.artist_credit_call.take() { call.cancel(); }
            // Вложенное действие (например, Escape -> GoBack) уже могло начать переход.
            if !self.route_slide.is_some_and(|slide| slide.outgoing == previous) {
                let next_kind = self.entity.current_kind();
                let artist_sheet = (previous.page == Page::Entity && current.page == Page::Entity)
                    .then(|| RouteSlide::artist_sheet_between(previous_kind, next_kind, back)).flatten();
                let edge_from = if back {
                    self.route_slide.filter(|slide| artist_sheet.is_some() && slide.artist_sheet == artist_sheet
                        && !slide.back && slide.outgoing == current).map_or(0.0, RouteSlide::edge_fraction)
                } else { 1.0 };
                let show = if artist_sheet.is_some() { self.motion && (f32::from(back) - edge_from).abs() > 0.0001 }
                    else { RouteSlide::begins(back, next_kind, self.motion) };
                self.route_slide = show.then(|| RouteSlide {
                    outgoing: previous,
                    back,
                    artist_sheet,
                    edge_from,
                    started: Instant::now(),
                    progress: 0.0,
                });
                if !show || !back {
                    self.entity.finish_slide();
                    self.outgoing_search = None;
                }
                if let Some(kind) = artist_sheet {
                    let focus = if !back && keyboard_sheet { Some(entity_view::focus_button::back_id()) }
                        else if back && !show { entity_view::focus_button::opener_id(kind) }
                        else { None };
                    if let Some(id) = focus {
                        task = Task::batch([task, operation::focus(id)]);
                    }
                }
            }
        }
        if history_was_visible {
            if previous != current { self.discovery.close_history_calendar(); }
            release_inactive_history(&mut self.discovery, current.page, self.route_slide);
        }
        task
    }

    fn handle_message(&mut self, msg: Message) -> Task<Message> {
        match msg {
            Message::YouTubeWriteDone(generation, result) => {
                if generation == self.yt_auth_epoch.load(Ordering::Relaxed) {
                    return self.handle_message(*result);
                }
            }
            Message::CheckHandoffLink => {
                #[cfg(windows)]
                if self.handoff_window_registered && windows::handoff_link_signaled(self.native_hwnd) {
                    if let Some(link) = queue_root().as_deref().and_then(electron_handoff::take_link) {
                        return self.handle_message(Message::SharedLink(Arc::new(link)));
                    }
                }
                if let Some((track, position, generation, deadline)) = self.pending_shared_track.take() {
                    if generation == self.generation && Instant::now() < deadline {
                        if self.playable_source(&track) { return self.start_radio_at(track, position); }
                        self.pending_shared_track = Some((track, position, generation, deadline));
                    }
                }
            }
            Message::SharedLink(link) => {
                if self.qa.is_some() { return Task::none(); }
                self.pending_shared_track = None;
                return match link.as_ref() {
                    links::ParsedDeepLink::Album { id } => self.update(Message::Entity(entity_view::Message::OpenAlbum { id: id.clone() })),
                    links::ParsedDeepLink::Track(link) => {
                        let mut track = Track::from_saved_catalog(link.sc_url.clone().unwrap_or_else(|| link.id.clone()),
                            link.title.clone(), link.artists.join(", "));
                        track.artwork = (!link.thumb_url.is_empty()).then(|| link.thumb_url.clone());
                        let position = link.start_time.map(|seconds| seconds as f64);
                        if self.playable_source(&track) { return self.start_radio_at(track, position); }
                        // При запуске восстановление сессии источника завершается асинхронно.
                        self.pending_shared_track = Some((track, position, self.generation, Instant::now() + Duration::from_secs(10)));
                        Task::none()
                    }
                };
            }
            Message::Entity(ref action) if self.entity.is_yandex_collection()
                && yandex_collection::blocks_collection_action(action) => return Task::none(),
            Message::Page(page) => {
                if page != self.page {
                    self.cache.allow_cooled_retries(Instant::now());
                }
                let is_entity_page = matches!(
                    page,
                    Page::Catalog | Page::Playlist | Page::LikedSongs | Page::Entity
                );
                if !is_entity_page || (page != self.page && matches!(page, Page::LikedSongs | Page::Catalog)) {
                    self.leave_collection();
                }
                self.set_page(page);
                let mut tasks = Vec::new();
                if page == Page::Settings {
                    tasks.push(Self::soundcloud_default_browser_task());
                }
                match page {
                    Page::Home => {
                        if self.home.page.sections.is_empty() && !self.home.loading {
                            tasks.push(self.fetch_home(self.home.source, None));
                        }
                    }
                    Page::NewReleases => {
                        if self.discovery.releases_sections.is_empty() && self.discovery.releases.is_empty() && !self.discovery.releases_loading {
                            tasks.push(self.fetch_releases());
                        }
                    }
                    Page::MyWave => {
                        if self.discovery.wave_stations.is_empty() && !self.discovery.wave_loading {
                            tasks.push(self.fetch_wave());
                        }
                    }
                    Page::Library => {
                        if self.discovery.library_items.is_empty() && self.discovery.library_songs.is_empty()
                            && !self.discovery.library_loading
                        {
                            tasks.push(self.fetch_library(self.discovery.library_view_tab));
                        } else {
                            tasks.push(self.more_library(false));
                        }
                    }
                    Page::LikedSongs => {
                        if self.entity.current_kind() != Some(entity_view::PageKind::LikedSongs) {
                            self.active_playlist_id = None;
                            if let Some(req) = self.entity.open_liked_songs() {
                                tasks.push(self.load_entity(req));
                            }
                        }
                        self.sync_sc_likes_visibility();
                        tasks.push(self.refresh_sc_likes());
                        tasks.push(self.refresh_yandex_likes(false));
                    }
                    Page::Catalog => {
                        tasks.push(self.restore_search_scroll());
                    }
                    Page::Local if !self.discovery.local_scanning => {
                        tasks.push(self.start_local_scan(self.discovery.local_folder.clone()));
                    }
                    _ => {}
                }
                tasks.push(self.fetch_pictures());
                return Task::batch(tasks);
            }
            Message::EscapeOverlay { captured } => {
                if self.browser_picker.is_some() { return self.update(Message::CloseBrowserPicker); }
                if self.page == Page::MyWave && self.discovery.wave_curate_open {
                    return self.close_curate_panel();
                }
                if self.discovery.history_charts_open {
                    return self.update(Message::Discovery(discovery_view::Message::ToggleHistoryCharts));
                }
                if self.settings_confirm.take().is_some() {
                    return Task::none();
                } else if self.context_menu.is_some() {
                    return self.update(Message::CloseContextMenu);
                } else if self.creating_playlist {
                    return self.update(Message::ToggleCreatePlaylist);
                } else if self.volume_input_open {
                    return self.update(Message::CloseVolumeInput);
                } else if self.title_suggestions_visible() {
                    self.title_suggestion_selected = None;
                    self.title_suggestions_dismissed = true;
                    return operation::focus(ui::search_id());
                } else if self.user_menu_open && !captured {
                    self.user_menu_open = false;
                    return operation::focus(iced::widget::Id::new("sidebar-profile"));
                } else if !captured {
                    return self.update(Message::GoBack);
                }
            }
            Message::GoBack => {
                if self.browser_picker.is_some() { return self.update(Message::CloseBrowserPicker); }
                if self.page == Page::MyWave && self.discovery.wave_curate_open {
                    return self.close_curate_panel();
                }
                if self.discovery.history_charts_open {
                    return self.update(Message::Discovery(discovery_view::Message::ToggleHistoryCharts));
                }
                if self.settings_confirm.take().is_some() {
                    return Task::none();
                }
                if self.creating_playlist {
                    return self.update(Message::ToggleCreatePlaylist);
                }
                if self.user_menu_open {
                    self.user_menu_open = false;
                    return Task::none();
                }
                if self.volume_input_open {
                    self.volume_input_open = false;
                    self.save();
                    return Task::none();
                }
                if self.context_menu.is_some() {
                    return self.update(Message::CloseContextMenu);
                }
                if self.cover_viewer.take().is_some() {
                    return Task::none();
                }
                if self.eq_open {
                    self.eq_open = false;
                    self.reset_spectrum();
                    self.transport.send(Command::Spectrum(false));
                    return Task::none();
                }
                let on_entity_page = matches!(
                    self.page,
                    Page::Catalog | Page::Playlist | Page::LikedSongs | Page::Entity
                );
                if on_entity_page && self.entity.is_open() {
                    let _ = self.entity.back();
                    if !self.entity.is_open() {
                        if matches!(self.page, Page::Playlist | Page::LikedSongs | Page::Entity) {
                            self.return_from_entity();
                        }
                        return Task::batch([self.restore_content(), self.fetch_pictures()]);
                    }
                    if let Some(page) = self.current_entity_page() {
                        self.set_page_inner(page, false);
                    }
                    return Task::batch([self.restore_content(), self.fetch_pictures()]);
                }
                if let Some(prev) = self.nav_history.pop() {
                    self.restore_navigation_entry(prev);
                    let restore = self.restore_content();
                    return Task::batch([restore, self.fetch_pictures()]);
                }
            }
            Message::HardReload => {
                if self.clearing_cache {
                    return Task::none();
                }
                self.clearing_cache = true;
                self.transport.send(Command::CancelSelection);
                self.cache_epoch = self.cache_epoch.wrapping_add(1);
                self.discard_prepared();
                self.prefetched_targets.clear();
                self.stream_cache.clear();
                progressive::clear();
                self.search.clear_response_cache();
                self.close_context_menu();
                self.show_toast(ui::ToastKind::Info, match self.prefs.appearance.language {
                    Language::Ru => "Очистка кеша и обновление...",
                    Language::En => "Clearing cache and reloading...",
                });
                let refresh = match self.page {
                    Page::Catalog if self.search.searched && !self.search.submitted.is_empty()
                        && self.search.submitted == self.search.query.trim() => {
                        self.search.begin_search().map_or_else(Task::none, |(id, query, call)| {
                            let url = catalog::soundcloud_track_url(&query);
                            let youtube = url.is_none();
                            let enabled = self.prefs.soundcloud_enabled;
                            self.results_reset();
                            self.search_provider_tasks(id, query, url, youtube.then_some(call),
                                enabled, enabled && youtube, false)
                        })
                    }
                    Page::Catalog | Page::Settings => Task::none(),
                    _ => self.update(Message::RefreshPage),
                };
                return Task::batch([refresh, self.clear_artwork()]);
            }
            Message::CacheCleared(ok) => {
                self.clearing_cache = false;
                let lang = self.prefs.appearance.language;
                if ok {
                    self.show_toast(ui::ToastKind::Success, match lang {
                        Language::Ru => "Кеш очищен",
                        Language::En => "Cache cleared",
                    });
                } else {
                    self.show_toast(ui::ToastKind::Error, match lang {
                        Language::Ru => "Не удалось полностью очистить кеш обложек",
                        Language::En => "Some cached artwork could not be removed",
                    });
                }
                return self.fetch_pictures();
            }
            Message::RefreshPage => {
                return match self.page {
                    Page::Home => self.fetch_home(self.home.source, None),
                    Page::NewReleases => self.fetch_releases(),
                    Page::MyWave => self.fetch_wave(),
                    Page::History => {
                        self.discovery.update_materialized_history(|| project_history(&self.history_store));
                        self.fetch_pictures()
                    }
                    Page::Library => self.fetch_library(self.discovery.library_view_tab),
                    Page::Local => {
                        let folder = self.discovery.local_folder.clone();
                        self.start_local_scan(folder)
                    }
                    Page::LikedSongs => Task::batch([
                        self.entity.refresh().map(|request| self.load_entity(request)).unwrap_or_else(Task::none),
                        self.refresh_sc_likes(),
                        self.refresh_yandex_likes(true),
                    ]),
                    Page::Playlist | Page::Entity => self
                        .entity
                        .refresh()
                        .map(|request| self.load_entity(request))
                        .unwrap_or_else(Task::none),
                    _ => self.update(Message::RefreshAuth),
                };
            }
            Message::ToggleEqualizer => {
                self.eq_open = !self.eq_open;
                self.eq_anim = 0.0;
                self.reset_spectrum();
                self.transport.send(Command::Spectrum(self.eq_open));
                return Task::none();
            }
            Message::LogoClick => {
                let now = Instant::now();
                self.logo_click_times
                    .retain(|t| now.duration_since(*t) < Duration::from_secs(1));
                self.logo_click_times.push(now);
                if self.page == Page::Home && self.logo_click_times.len() >= 4 {
                    self.logo_click_times.clear();
                    self.prefs.nyan = !self.prefs.nyan;
                    self.frame = 0;
                    self.save();
                    let label = if self.prefs.nyan {
                        "Nyan Cat unlocked!"
                    } else {
                        "Nyan Cat hidden"
                    };
                    self.show_toast(ui::ToastKind::Success, label);
                } else {
                    return self.update(Message::Page(Page::Home));
                }
            }
            Message::OpenContextMenu(target) => return self.open_context_menu(target),
            Message::ContextMenuSearchWasFocused(generation, focused) => {
                if self.context_menu.as_ref().is_some_and(|menu| menu.generation == generation) {
                    self.context_menu_restore_search_focus |= focused;
                    return iced::advanced::widget::operate(
                        iced::advanced::widget::operation::focusable::unfocus(),
                    );
                }
            }
            Message::CloseContextMenu => {
                let restore = self.context_menu_restore_search_focus;
                self.close_context_menu();
                if restore {
                    self.search_focused = true;
                    self.title_suggestions_dismissed = true;
                    self.title_suggestion_selected = None;
                    return operation::focus(ui::search_id());
                }
            }
            Message::OpenVolumeInput => {
                self.volume_input_open = true;
                self.volume_input_text = ((self.prefs.volume * 100.0).round() as u32).to_string();
                self.volume_input_edited = false;
                return operation::focus(ui::volume_input_id()).chain(operation::select_all(ui::volume_input_id()));
            }
            Message::VolumeInputChanged(raw) => {
                self.volume_input_edited = true;
                let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).take(16).collect();
                if digits.is_empty() {
                    self.volume_input_text.clear();
                    return Task::none();
                }
                let parsed = digits.parse::<u32>().unwrap_or(100);
                self.volume_input_text = if parsed > 100 { "100".to_owned() } else { digits };
                self.volume(parsed.min(100) as f32 / 100.0);
            }
            Message::SubmitVolumeInput => {
                if let Ok(value) = self.volume_input_text.parse::<u32>() {
                    self.volume(value.min(100) as f32 / 100.0);
                }
                return self.update(Message::CloseVolumeInput);
            }
            Message::CloseVolumeInput => {
                self.volume_input_open = false;
                self.save();
                return operation::focus(seek::RailKind::Volume.id());
            }
            Message::StartRadio(track) => {
                self.close_context_menu();
                return self.start_radio(track);
            }
            Message::CopyText(text) => {
                self.close_context_menu();
                if !text.is_empty() && copy_to_clipboard(&text) {
                    let msg = if self.prefs.appearance.language == Language::Ru {
                        "Скопировано!"
                    } else {
                        "Copied!"
                    };
                    self.show_toast(ui::ToastKind::Success, msg);
                }
            }
            Message::ContextMenuInside | Message::QueueRatingBusy => {}
            Message::ContextMenuScrolled { generation, offset, playlist_visible } => {
                if let Some(menu) = self.context_menu.as_mut().filter(|menu| menu.generation == generation) {
                    menu.scroll_y = offset;
                    if !playlist_visible {
                        self.context_menu_playlists_open = false;
                        self.context_submenu_anim = 0.0;
                        self.context_menu_playlist_leave = None;
                        self.context_menu_playlist_hover = [false; 2];
                    }
                }
            }
            Message::ContextMenuPlaylistHover { panel, hovered } => {
                if self.context_menu.is_none() {
                    return Task::none();
                }
                self.context_menu_playlist_hover[usize::from(panel)] = hovered;
                if self.context_menu_playlist_hover.contains(&true) {
                    self.context_menu_playlists_open = true;
                    if !self.motion { self.context_submenu_anim = 1.0; }
                    self.context_menu_playlist_leave = None;
                } else if self.context_menu_playlists_open && self.context_menu_playlist_leave.is_none() {
                    let close_at = Instant::now() + Duration::from_millis(150);
                    self.context_menu_playlist_leave = Some(close_at);
                    return Task::perform(
                        async move {
                            tokio::time::sleep(close_at.saturating_duration_since(Instant::now())).await;
                        },
                        move |_| Message::ContextMenuPlaylistLeave(close_at),
                    );
                }
            }
            Message::ContextMenuPlaylistSibling => {
                if self.context_menu_playlists_open && !self.context_menu_playlist_hover[1] {
                    let close_at = Instant::now() + Duration::from_millis(200);
                    self.context_menu_playlist_leave = Some(close_at);
                    return Task::perform(
                        tokio::time::sleep(close_at.saturating_duration_since(Instant::now())),
                        move |_| Message::ContextMenuPlaylistLeave(close_at),
                    );
                }
            }
            Message::ContextMenuPlaylistLeave(close_at) => {
                if self.context_menu_playlist_leave == Some(close_at) {
                    self.context_menu_playlist_leave = None;
                    self.context_menu_playlists_open = false;
                    if !self.motion { self.context_submenu_anim = 0.0; }
                }
            }
            Message::AddTrackToPlaylist {
                playlist_id,
                track_id,
            } => {
                self.close_context_menu();
                if sc_likes::is_track_id(&track_id)
                    || catalog::is_soundcloud_url(&track_id)
                    || catalog::is_soundcloud_url(&playlist_id)
                {
                    return Task::none();
                }
                let pl_title = self
                    .playlists
                    .iter()
                    .find(|p| p.id == playlist_id)
                    .map(|p| p.title.clone())
                    .unwrap_or_default();
                let pid = playlist_id.clone();
                let tid = track_id.clone();
                return self.youtube_write(
                    move |call| catalog::add_playlist_items(pid, tid, call),
                    move |res| Message::PlaylistItemAdded(pl_title, res),
                );
            }
            Message::PlaylistItemAdded(title, res) => match res {
                Ok(()) => {
                    let msg = if self.prefs.appearance.language == Language::Ru {
                        if title.is_empty() {
                            "Добавлено в плейлист".to_owned()
                        } else {
                            format!("Добавлено в {title}")
                        }
                    } else if title.is_empty() {
                        "Added to playlist".to_owned()
                    } else {
                        format!("Added to {title}")
                    };
                    self.show_toast(ui::ToastKind::Success, msg);
                }
                Err(err) => {
                    self.show_toast(ui::ToastKind::Error, err);
                }
            },
            Message::RemoveHistoryEntry(key) => {
                self.close_context_menu();
                if let Some(index) = self.history_store.remove_key(key) {
                    if self.history_started_key == Some(key) {
                        self.history_started_key = None;
                    }
                    self.save_history(false);
                    if self.discovery.history.get(index).is_some_and(|entry| entry.key == key) {
                        self.discovery.history.remove(index);
                        self.discovery.history_rows_changed();
                    } else {
                        self.discovery.update_materialized_history(|| project_history(&self.history_store));
                    }
                    self.revision += 1;
                }
            }
            Message::DeletePlaylist(id) => {
                self.close_context_menu();
                let is_owned = catalog::renamable_playlist_id(&id)
                    && self.playlists.iter().any(|p| p.id == id && p.owned);
                if is_owned {
                    let id_call = id.clone();
                    return self.youtube_write(
                        move |call| catalog::delete_playlist(id_call, call),
                        move |res| Message::PlaylistDeleted(id, res),
                    );
                }
            }
            Message::OpenCoverViewer => {
                if let Some(track) = self.track().cloned() {
                    self.cover_viewer_anim = 0.0;
                    self.cover_viewer = Some(ui::CoverViewerState {
                        title: track.title,
                        subtitle: track.artist,
                        track_id: track.id,
                    });
                }
            }
            Message::CloseCoverViewer => {
                self.cover_viewer = None;
            }
            Message::OpenCurrentAlbum => {
                if let Some(id) = self.current_album_id() {
                    let req = self.entity.open_album(id);
                    return self.open_entity_page(req, Page::Entity);
                }
            }
            Message::ExpireToast(deadline) => {
                if self.toast_until == Some(deadline) {
                    return self.update(Message::DismissToast);
                }
            }
            Message::DismissToast => {
                self.toast = None;
                self.toast_until = None;
            }
            Message::ToggleLoopPoint => {
                if self.loop_range.is_some() {
                    self.loop_range = None;
                } else if let Some(duration) = self.duration.filter(|duration| *duration >= 0.8) {
                    let b = (self.position + 10.0).min(duration - 0.3);
                    self.loop_range = Some(((b - 10.0).max(0.0), b));
                }
                diag_log::info("playback", &format!("loop_range={:?}", self.loop_range));
            }
            Message::MoveLoopPoint(generation, marker, seconds) => {
                if generation == self.generation {
                    if let (Some(range), Some(duration)) = (self.loop_range, self.duration) {
                        self.loop_range = Some(marker.move_range(range, seconds, duration));
                    }
                }
            }
            Message::SubscribeDone(channel_id, subscribe, res) => match res {
                Ok(()) => {
                    self.entity.set_artist_subscribed(&channel_id, subscribe);
                    let msg = if subscribe { "Subscribed" } else { "Unsubscribed" };
                    self.show_toast(ui::ToastKind::Success, msg);
                }
                Err(err) => {
                    self.show_toast(ui::ToastKind::Error, err);
                }
            },
            Message::AlbumRated(album_id, prev_status, res) => match res {
                Ok(()) => {
                    self.revision += 1;
                }
                Err(err) => {
                    self.entity.set_album_like_status(&album_id, prev_status);
                    self.revision += 1;
                    self.show_toast(ui::ToastKind::Error, err);
                }
            },
            Message::TitleSearchArrow { down, captured } => {
                if self.browser_picker.is_some() { return self.focus_browser(down, false); }
                if !self.background_shortcuts_enabled() {
                    return Task::none();
                }
                let count = self.title_suggestions().len();
                if self.title_suggestions_visible() && count > 0 {
                    self.title_suggestion_selected =
                        ui::step_title_suggestion(self.title_suggestion_selected, down, count);
                } else if !captured && !self.search_focused {
                    return self.update(Message::VolumeBy(if down { -0.05 } else { 0.05 }));
                }
            }
            Message::SubmitTitleSearch => {
                if !self.background_shortcuts_enabled() {
                    return Task::none();
                }
                if self.title_suggestions_visible() {
                    let chosen = self.title_suggestion_selected.and_then(|index| {
                        self.title_suggestions().get(index).map(|item| item.query.to_owned())
                    });
                    if let Some(chosen) = chosen {
                        self.search.query = chosen;
                    }
                }
                if self.search.query.trim().is_empty() {
                    return Task::none();
                }
                if ui::record_title_search(&mut self.prefs.search_history, &self.search.query) {
                    self.save();
                }
                return self.update(Message::Search);
            }
            Message::TitleSuggestionPointer(position) => {
                self.title_motion.pointer = position;
            }
            Message::TitleSearchPointer => {
                self.artist_keyboard_focus_visible = false;
                if !self.background_shortcuts_enabled() {
                    self.search_focused = false;
                    self.title_suggestion_selected = None;
                    return Task::none();
                }
                let (x, y) = last_cursor_pos(self.width, self.height);
                if self.title_search_needs_focus_check(x, y) {
                    return operation::is_focused(ui::search_id()).map(Message::TitleSearchFocusChanged);
                }
            }
            Message::TitleSearchFocusChanged(focused) => {
                self.search_focused = focused && self.background_shortcuts_enabled();
                self.title_suggestions_dismissed = false;
                self.title_suggestion_selected = None;
            }
            Message::RemoveTitleSearchHistory(query) => {
                self.prefs.search_history.retain(|entry| entry != &query);
                self.title_suggestion_selected = None;
                self.save();
            }
            Message::FocusSearch => {
                if !self.background_shortcuts_enabled() { return Task::none(); }
                self.title_suggestion_selected = None;
                self.search_focused = true;
                self.title_suggestions_dismissed = false;
                return operation::focus(ui::search_id());
            }
            Message::Input(value) => {
                if !self.background_shortcuts_enabled() { return Task::none(); }
                self.title_suggestion_selected = None;
                self.search_focused = true;
                self.title_suggestions_dismissed = false;
                self.search.query = value;
                if is_link(&self.search.query) {
                    self.search.clear_suggestions();
                } else if let Some((id, query, call)) = self.search.begin_suggestions() {
                    return Task::perform(
                        async move {
                            tokio::task::spawn_blocking(move || {
                                std::thread::sleep(Duration::from_millis(300));
                                catalog::get_search_suggestions(query, call)
                            })
                            .await
                            .map_err(|e| e.to_string())
                            .and_then(|r| r)
                        },
                        move |result| Message::Suggested(id, result),
                    );
                }
            }
            Message::Search => {
                self.track_hover.set(None, Instant::now(), false);
                self.title_suggestion_selected = None;
                self.search_focused = false;
                if let Some(kind) = catalog::soundcloud_entity_kind(&self.search.query) {
                    let url = self.search.query.clone();
                    self.search.clear_suggestions();
                    return self.update(Message::OpenSoundCloudEntity(url, kind));
                }
                let soundcloud_url = catalog::soundcloud_track_url(&self.search.query);
                if soundcloud_url.is_none() && catalog::is_soundcloud_url(&self.search.query) {
                    self.search.cancel();
                    self.notice = Some(match self.prefs.appearance.language {
                        Language::Ru => "Вставьте HTTPS-ссылку SoundCloud на профиль, трек или плейлист".to_owned(),
                        Language::En => "Enter a SoundCloud HTTPS link to a profile, track, or playlist".to_owned(),
                    });
                    return Task::none();
                }
                let video_link = catalog::youtube_video_link(&self.search.query);
                if video_link == Some(Err(())) {
                    self.search.cancel();
                    self.notice = Some(match self.prefs.appearance.language {
                        Language::Ru => "Вставьте ссылку на видео YouTube",
                        Language::En => "Enter a YouTube video link",
                    }.to_owned());
                    return Task::none();
                }
                if video_link.is_none() && soundcloud_url.is_none() && is_link(&self.search.query) {
                    self.search.cancel();
                    return match Track::from_https_audio(self.search.query.trim()) {
                        Ok(track) => {
                            self.search.query.clear();
                            self.play_single(track)
                        }
                        Err(error) => {
                            self.notice = Some(error);
                            Task::none()
                        }
                    };
                }
                if self.search.query.trim().is_empty() {
                    return Task::none();
                }
                let replace = self.page == Page::Catalog && self.search.searched && self.search.needs_new_instance();
                if replace || self.page != Page::Catalog {
                    if let Some(instance) = self.search_instance.take() {
                        self.search.archive(instance);
                    }
                }
                if replace {
                    self.remember_page();
                    self.next_instance();
                }
                self.leave_collection();
                self.set_page(Page::Catalog);
                let Some((id, query, call)) = self.search.begin_search() else {
                    return Task::none();
                };
                self.search_instance = Some(self.page_instance);
                self.results_reset();
                let youtube = soundcloud_url.is_none();
                let enabled = self.prefs.soundcloud_enabled;
                let providers = self.search_provider_tasks(
                    id, query, soundcloud_url, youtube.then_some(call), enabled, enabled && youtube, true,
                );
                return Task::batch([
                    providers,
                    operation::snap_to(ui::list_id(List::Results), operation::RelativeOffset::START),
                    self.fetch_pictures(),
                ]);
            }
            Message::CancelSearch => {
                self.search.cancel();
                self.revision += 1;
                return self.fetch_pictures();
            }
            Message::UseSuggestion(query) => {
                self.search_focused = false;
                self.search.query = query;
                return self.update(Message::Search);
            }
            Message::Searched(id, result) => {
                if self.search.finish_search(id, result) {
                    self.revision += 1;
                    return self.fetch_pictures();
                }
            }
            Message::SoundCloudSearched(id, result) => {
                let (tracks, entity) = match result {
                    Ok(catalog::SoundCloudResolution::Entity(url, kind)) => (Ok(Vec::new()), Some((url, kind))),
                    Ok(catalog::SoundCloudResolution::Tracks(tracks)) => (Ok(tracks), None),
                    Err(error) => (Err(error), None),
                };
                if self.search.finish_soundcloud(id, tracks, Instant::now()) {
                    self.revision += 1;
                    if let Some((url, kind)) = entity {
                        return self.update(Message::OpenSoundCloudEntity(url, kind));
                    }
                    return self.fetch_pictures();
                }
            }
            Message::OpenSoundCloudTrack(url) => {
                self.open_soundcloud_page(catalog::soundcloud_track_url(&url));
            }
            Message::OpenSoundCloudEntity(url, kind) => {
                let Some(url) = catalog::soundcloud_entity_url(&url, kind) else {
                    return Task::none();
                };
                let (request, page) = match kind {
                    catalog::SoundCloudEntityKind::Artist => (self.entity.open_artist(url), Page::Entity),
                    catalog::SoundCloudEntityKind::Album => (self.entity.open_album(url), Page::Entity),
                    catalog::SoundCloudEntityKind::Playlist => {
                        self.active_playlist_id = Some(url.clone());
                        (self.entity.open_playlist(url, "SoundCloud".into()), Page::Playlist)
                    }
                };
                return self.open_entity_page(request, page);
            }
            Message::SoundCloudExtraSearched(id, result) => {
                if self.search.finish_soundcloud_extra(id, result, Instant::now()) {
                    self.revision += 1;
                    return self.fetch_pictures();
                }
            }
            Message::Suggested(id, result) => {
                let selected = self.title_suggestion_selected.and_then(|i| {
                    self.title_suggestions().get(i).map(|row| row.query.to_owned())
                });
                if self.search.finish_suggestions(id, result) {
                    self.title_suggestion_selected = selected.and_then(|value| {
                        self.title_suggestions().iter().position(|row| row.query == value)
                    });
                }
            }
            Message::SearchTab(tab) => {
                if tab == self.search.tab {
                    return Task::none();
                }
                self.track_hover.set(None, Instant::now(), false);
                self.search.select_tab(tab);
                self.results_reset();
                return Task::batch([
                    self.load_search_page(tab),
                    self.restore_search_scroll(),
                    self.fetch_pictures(),
                ]);
            }
            Message::LoadSearchPage(tab) => return self.load_search_page(tab),
            Message::Paged(id, tab, result) => {
                if self.search.finish_page(id, tab, result) {
                    self.revision += 1;
                    return self.fetch_pictures();
                }
            }
            Message::Entity(entity_view::Message::HoverRow(key, hovered)) => {
                let prefetch = self.set_stream_hover(StreamHoverKey::Entity(key.clone()), hovered);
                let now = Instant::now();
                if hovered {
                    self.track_hover.set(Some(key), now, self.motion);
                    return Task::batch([prefetch, self.refresh_override_badges(false)]);
                }
                self.track_hover.exit(&key, now, self.motion);
                return prefetch;
            }
            Message::HoverTrackItem(key, hovered) => {
                let now = Instant::now();
                if hovered {
                    self.track_hover.set(Some(key), now, self.motion);
                    return self.refresh_override_badges(false);
                } else {
                    self.track_hover.exit(&key, now, self.motion);
                }
            }
            Message::Entity(entity_view::Message::ContextMenuTrack { track, index }) => {
                let candidate = current_credit_list(&self.entity)
                    .and_then(|list| self.entity.entity_track(list, index))
                    .filter(|row| row.track.id == track.id)
                    .or_else(|| self.entity.entity_track(entity_view::TrackList::ArtistVideos, index)
                        .filter(|row| row.track.id == track.id));
                if let Some(row) = candidate {
                    Self::store_track_credits(&mut self.track_artist_credits, &mut self.track_artist_ids,
                        &track, &row.artists, &row.artist_ids);
                }
                let artist_id = self.matching_track_artist_id(&track)
                    .map(str::to_owned)
                    .or_else(|| self.entity.current_artist_id().map(str::to_owned));
                let album_id = self
                    .track_album_ids
                    .get(&track.id)
                    .cloned()
                    .or_else(|| candidate.and_then(|row| row.album_id.as_deref())
                        .filter(|id| !id.trim().is_empty()).map(str::to_owned))
                    .or_else(|| self.entity.current_album_id().map(str::to_owned));
                return self.open_context_menu(ui::ContextMenuTarget::Track {
                    track,
                    source: ui::TrackMenuSource::List,
                    artist_id,
                    album_id,
                });
            }
            Message::Entity(entity_view::Message::OpenCoverViewer { title, .. }) => {
                if let Some(track_id) = self
                    .entity
                    .current_album_id()
                    .or_else(|| self.entity.current_artist_id())
                    .or_else(|| self.entity.current_playlist().map(|p| p.id.as_str()))
                    .map(str::to_owned)
                {
                    self.cover_viewer_anim = 0.0;
                    self.cover_viewer = Some(ui::CoverViewerState {
                        title,
                        subtitle: String::new(),
                        track_id,
                    });
                }
            }
            Message::Entity(entity_view::Message::ToggleSubscribe { channel_id, subscribe }) => {
                if catalog::is_soundcloud_url(&channel_id) {
                    return Task::none();
                }
                let cid = channel_id.clone();
                return self.youtube_write(
                    move |call| catalog::subscribe_artist(cid, subscribe, call),
                    move |res| Message::SubscribeDone(channel_id, subscribe, res),
                );
            }
            Message::Entity(entity_view::Message::ToggleLikedReverse) => {
                self.entity.toggle_liked_reverse();
                self.revision += 1;
                return Task::batch([reset_entity_scroll(entity_view::PageKind::LikedSongs, self.entity.route()), self.fetch_pictures()]);
            }
            Message::Entity(entity_view::Message::ToggleLikeCollection) => {
                if let Some(model) = self.entity.model() {
                    if let Some(entity_view::Page::Album(album)) = model.page {
                        let Some(playlist_id) = album.audio_playlist_id.clone() else {
                            self.show_toast(
                                ui::ToastKind::Info,
                                match self.prefs.appearance.language {
                                    Language::Ru => "Невозможно оценить этот альбом",
                                    Language::En => "Album rating is unavailable",
                                },
                            );
                            return Task::none();
                        };
                        let album_id = album.id.clone();
                        let prev_status = album.like_status.clone();
                        let is_liked = prev_status
                            .as_deref()
                            .is_some_and(|s| s.eq_ignore_ascii_case("LIKE"));
                        let next = if is_liked {
                            LikeStatus::Indifferent
                        } else {
                            LikeStatus::Like
                        };
                        let next_str = if next == LikeStatus::Like {
                            Some("LIKE".to_owned())
                        } else {
                            Some("INDIFFERENT".to_owned())
                        };
                        self.entity.set_album_like_status(&album_id, next_str);
                        self.revision += 1;
                        let aid_msg = album_id;
                        return self.youtube_write(
                            move |call| catalog::rate_playlist(playlist_id, next, call),
                            move |res| Message::AlbumRated(aid_msg, prev_status, res),
                        );
                    }
                }
            }
            Message::Entity(entity_view::Message::PinCollection) => return self.toggle_collection_pin(),
            Message::CollectionPinDone(request, success) => {
                if self.collection_pin_pending.as_ref().is_none_or(|(seq, _)| *seq != request.seq) {
                    return Task::none();
                }
                self.collection_pin_pending = None;
                if self.yt_auth_epoch.load(Ordering::Relaxed) != request.epoch { return Task::none(); }
                let lang = self.prefs.appearance.language;
                if !success {
                    self.show_toast(ui::ToastKind::Error, tr(lang, "home.feedback_error"));
                    return Task::none();
                }
                let action = collection_pin_action(!request.pinned);
                self.entity.update_collection_pin(&request.id, request.alias.as_deref(), request.album, request.pinned, Err(action));
                for section in self.home.page.sections.iter_mut().filter(|_| self.home.source == HomeSource::YouTube) {
                    for (index, item) in section.items.iter_mut().enumerate() {
                        if collection_pin_home_matches(item, &request.id, request.alias.as_deref(), request.album) {
                            item.is_pinned = request.pinned;
                            if let Some(feedback) = section.feedback.get_mut(&index) {
                                feedback.remove_action(action);
                            }
                        }
                    }
                }
                let key = if request.pinned { "home.feedback_pinned" } else { "home.feedback_unpinned" };
                self.show_toast(ui::ToastKind::Success, tr(lang, key).replace("{title}", &request.title));
                let tokens = self.collection_pin_feedback_task(request);
                let home = if self.home.source == HomeSource::YouTube {
                    self.fetch_home(HomeSource::YouTube, None)
                } else { Task::none() };
                return Task::batch([tokens, home]);
            }
            Message::CollectionPinFeedback(request, feedback) => {
                if self.collection_pin_reads.finish(request.seq) && self.yt_auth_epoch.load(Ordering::Relaxed) == request.epoch {
                    if let Some(feedback) = feedback {
                        self.entity.update_collection_pin(&request.id, request.alias.as_deref(), request.album, request.pinned, Ok(&feedback));
                    }
                }
            }
            Message::Entity(entity_view::Message::RenamePlaylist) => {
                if let Some(playlist) = self.entity.current_playlist().filter(|playlist| playlist.owned) {
                    return self.open_rename_playlist(playlist.id.clone(), playlist.title.clone());
                }
            }
            Message::Entity(entity_view::Message::CopyLink) => {
                let url = if let Some(id) = self.entity.current_album_id() {
                    catalog::soundcloud_entity_url(id, catalog::SoundCloudEntityKind::Album)
                        .unwrap_or_else(|| format!("https://music.youtube.com/browse/{id}"))
                } else if let Some(id) = self.entity.current_artist_id() {
                    catalog::soundcloud_entity_url(id, catalog::SoundCloudEntityKind::Artist)
                        .unwrap_or_else(|| format!("https://music.youtube.com/channel/{id}"))
                } else if let Some(pl) = self.entity.current_playlist() {
                    catalog::soundcloud_entity_url(&pl.id, catalog::SoundCloudEntityKind::Playlist)
                        .unwrap_or_else(|| format!("https://music.youtube.com/playlist?list={}", pl.id))
                } else {
                    String::new()
                };
                if !url.is_empty() && copy_to_clipboard(&url) {
                    self.show_toast(ui::ToastKind::Success, "Copied!");
                }
            }
            Message::Entity(entity_view::Message::ReleaseCard(message)) => {
                match *message {
                    home_view::Message::HoverCard { id, entered } => {
                        home_view::set_card_hover(&mut self.release_hovered, id, entered);
                    }
                    home_view::Message::HoverCardArtwork { id, entered } => {
                        home_view::set_card_hover(&mut self.release_art_hovered, id, entered);
                    }
                    message => return self.update(Message::Home(message)),
                }
            }
            Message::CollectionLoaded(revision, generation, source, result) => {
                if revision != self.collection_seq || self.collection_call.take().is_none() {
                    return Task::none();
                }
                self.home.loading_card_id = None;
                if generation != self.generation {
                    return Task::none();
                }
                if source == "MLCT" && result.as_ref().map_or(true, |rows|
                    !rows.iter().any(|row| row.is_available != Some(false) && self.playable_source(&row.track)))
                {
                    return self.play_discovery_rows(None, None, Some("MLCT"));
                }
                let rows = match result {
                    Ok(rows) => rows,
                    Err(error) => {
                        self.show_toast(ui::ToastKind::Error, error);
                        return Task::none();
                    }
                };
                let mut tracks = Vec::with_capacity(rows.len());
                for row in rows {
                    if row.is_available == Some(false) || !self.playable_source(&row.track) { continue; }
                    self.record_track_credits(&row.track, &row.artists, &row.artist_ids);
                    self.record_album_id(&row.track.id, row.album_id.as_deref());
                    tracks.push(row.into_track());
                }
                if tracks.is_empty() {
                    self.show_toast(ui::ToastKind::Info, match self.prefs.appearance.language {
                        Language::En => "No playable tracks in this collection",
                        Language::Ru => "В этой подборке нет доступных треков",
                    });
                    return Task::none();
                }
                return self.play_collection(tracks, 0, Some(source));
            }
            Message::Entity(entity_view::Message::PlayAll(list) | entity_view::Message::QueueAll(list)) => {
                let play = matches!(msg, Message::Entity(entity_view::Message::PlayAll(_)));
                let rows: Vec<_> = self.entity.current_entity_tracks(list).into_iter().cloned().collect();
                let mut tracks = Vec::with_capacity(rows.len());
                for row in rows {
                    if row.is_available == Some(false) || ((play || yandex_collection::is_yandex_id(&row.track.id))
                        && !self.collection_track_playable(&row.track)) {
                        continue;
                    }
                    self.record_track_credits(&row.track, &row.artists, &row.artist_ids);
                    self.record_album_id(&row.track.id, row.album_id.as_deref());
                    tracks.push(row.into_track());
                }
                if tracks.is_empty() {
                    if play {
                        self.show_toast(ui::ToastKind::Info, match self.prefs.appearance.language {
                            Language::En => "Connect SoundCloud in Settings to play this collection",
                            Language::Ru => "Подключите SoundCloud в настройках для воспроизведения коллекции",
                        });
                    }
                    return Task::none();
                }
                if play {
                    let source = self.entity.current_album_id()
                        .or_else(|| self.entity.current_playlist().map(|page| page.id.as_str()))
                        .map(str::to_owned);
                    return self.play_collection(tracks, 0, source);
                }
                for track in tracks {
                    self.queue.append(track);
                }
                self.revision += 1;
                self.save_queue();
                return self.fetch_pictures();
            }
            Message::Entity(entity_view::Message::CopySoundCloudLink(url)) => {
                self.close_context_menu();
                if let Some(url) = catalog::soundcloud_entity_kind(&url)
                    .and_then(|kind| catalog::soundcloud_entity_url(&url, kind))
                {
                    if copy_to_clipboard(&url) {
                        self.show_toast(ui::ToastKind::Success, match self.prefs.appearance.language { Language::En => "Copied!", Language::Ru => "Скопировано!" });
                    }
                }
            }
            Message::Entity(entity_view::Message::ResolveArtistCredit { route, video_id, name }) => {
                if self.entity.route() != Some(route) || !matches!(self.page, Page::Entity | Page::LikedSongs) {
                    return Task::none();
                }
                if let Some(call) = self.artist_credit_call.take() { call.cancel(); }
                self.artist_credit_sequence = self.artist_credit_sequence.wrapping_add(1);
                let sequence = self.artist_credit_sequence;
                let instance = self.page_instance;
                let auth_epoch = self.yt_auth_epoch.load(Ordering::Relaxed);
                let call = CatalogCall::new();
                self.artist_credit_call = Some(call.clone());
                return Task::perform(
                    async move { tokio::task::spawn_blocking(move ||
                        catalog::get_track_artist_credit(video_id, name, call)
                    ).await.ok().and_then(Result::ok).flatten() },
                    move |id| Message::ArtistCreditResolved { route, instance, sequence, auth_epoch, id },
                );
            }
            Message::ArtistCreditResolved { route, instance, sequence, auth_epoch, id } => {
                if self.artist_credit_sequence != sequence || self.artist_credit_call.take().is_none()
                    || self.entity.route() != Some(route) || self.page_instance != instance
                    || self.yt_auth_epoch.load(Ordering::Relaxed) != auth_epoch
                {
                    return Task::none();
                }
                if let Some(id) = id {
                    return self.update(Message::Entity(entity_view::Message::OpenArtist { id }));
                }
                self.show_toast(ui::ToastKind::Info, match self.prefs.appearance.language {
                    Language::En => "Artist profile unavailable",
                    Language::Ru => "Профиль исполнителя недоступен",
                });
            }
            // У отдельной таблицы All Songs свой обработчик воспроизведения в Electron.
            Message::Entity(entity_view::Message::Play { list, index })
                if list != entity_view::TrackList::AllSongs
                    && self.entity.entity_track(list, index).zip(self.track())
                        .is_some_and(|(row, active)| active.id == row.track.id) =>
            {
                return self.update(Message::Toggle);
            }
            Message::Entity(entity_view::Message::Play {
                list: list @ (entity_view::TrackList::TopSongs | entity_view::TrackList::AllSongs),
                index,
            }) => {
                let Some((rows, start)) = self.entity.artist_song_batch(list, index, |track| self.playable_source(track)) else {
                    if self.entity.entity_track(list, index).is_some_and(|row| sc_likes::is_track_id(&row.track.id)) {
                        self.show_toast(ui::ToastKind::Info, match self.prefs.appearance.language {
                            Language::En => "Connect SoundCloud in Settings to play this track",
                            Language::Ru => "Подключите SoundCloud в настройках для воспроизведения трека",
                        });
                    }
                    return Task::none();
                };
                let tracks = rows.into_iter().map(|row| {
                    self.record_track_credits(&row.track, &row.artists, &row.artist_ids);
                    self.record_album_id(&row.track.id, row.album_id.as_deref());
                    row.into_track()
                }).collect();
                let source = self.entity.current_artist_id().map(str::to_owned);
                return self.play_collection(tracks, start, source);
            }
            Message::Entity(entity_view::Message::Play { list, index }) => {
                use entity_view::TrackList::{Album, LikedSongs, Playlist};
                if matches!(list, Album | Playlist | LikedSongs) {
                    if let Some((rows, start)) = self.entity.collection_song_batch(list, index, |track| self.collection_track_playable(track)) {
                        let source = match list {
                            Album => self.entity.current_album_id(),
                            Playlist => self.entity.current_playlist().map(|page| page.id.as_str()),
                            LikedSongs => Some("LM"),
                            _ => None,
                        }.map(str::to_owned);
                        if qa_driver::live_soundcloud() { return Task::none(); }
                        let reuse = self.collection_matches_queue(rows.iter().map(|row| &row.track), source.as_deref());
                        let select = if reuse { self.queue.get_at(start).map(|(id, _)| id) } else { None };
                        return if let Some(id) = select {
                            Self::store_collection_metadata(
                                &mut self.track_artist_credits, &mut self.track_artist_ids, &mut self.track_album_ids, rows[start],
                            );
                            self.wave_autoplay_pending = false;
                            self.begin(id)
                        } else {
                            let tracks = rows.into_iter().map(|row| {
                                Self::store_collection_metadata(
                                    &mut self.track_artist_credits, &mut self.track_artist_ids, &mut self.track_album_ids, row,
                                );
                                row.track.clone()
                            }).collect();
                            self.install_playback_collection(tracks, start, source)
                        };
                    }
                    if self.entity.entity_track(list, index).is_some_and(|row| sc_likes::is_track_id(&row.track.id)) {
                        self.show_toast(ui::ToastKind::Info, match self.prefs.appearance.language {
                            Language::En => "Connect SoundCloud in Settings to play this track",
                            Language::Ru => "Подключите SoundCloud в настройках для воспроизведения трека",
                        });
                    }
                    return Task::none();
                }
                if let Some(row) = self.entity.entity_track(list, index).cloned() {
                    let track = row.track.clone();
                    self.record_track_credits(&track, &row.artists, &row.artist_ids);
                    if sc_likes::is_track_id(&track.id) {
                        self.record_album_id(&track.id, row.album_id.as_deref());
                        if !self.playable_source(&track) {
                            self.show_toast(ui::ToastKind::Info, match self.prefs.appearance.language {
                                Language::En => "Connect SoundCloud in Settings to play this track",
                                Language::Ru => "Подключите SoundCloud в настройках для воспроизведения трека",
                            });
                            return Task::none();
                        }
                    }
                    return self.play_single(track);
                }
            }
            Message::Entity(entity_view::Message::Queue { list, index }) => {
                if let Some(row) = self.entity.entity_track(list, index).cloned() {
                    let track = row.track.clone();
                    if row.is_available == Some(false) || (yandex_collection::is_yandex_id(&track.id) && !self.playable_source(&track)) { return Task::none(); }
                    self.record_track_credits(&track, &row.artists, &row.artist_ids);
                    if sc_likes::is_track_id(&track.id) {
                        self.record_album_id(&track.id, row.album_id.as_deref());
                    }
                    return self.update(Message::Add(track, false));
                }
            }
            Message::Entity(entity_view::Message::RateTrack { id, status }) => {
                return self.handle_rate(id, status);
            }
            Message::Entity(entity_view::Message::CreatePlaylist) => {
                if !self.creating_playlist {
                    return self.update(Message::ToggleCreatePlaylist);
                }
            }
            Message::Entity(entity_view::Message::DeletePlaylist) => {
                if let Some(pl) = self.entity.current_playlist() {
                    if pl.owned && catalog::renamable_playlist_id(&pl.id) {
                        let id = pl.id.clone();
                        let id_call = id.clone();
                        return self.youtube_write(
                            move |call| catalog::delete_playlist(id_call, call),
                            move |res| Message::PlaylistDeleted(id, res),
                        );
                    }
                }
            }
            Message::Entity(entity_view::Message::ShuffleAll) => {
                let Some(list) = current_credit_list(&self.entity) else { return Task::none() };
                let rows = self.entity.current_entity_tracks(list).into_iter().cloned().collect();
                return self.play_discovery_rows(Some(rows), None, None);
            }
            Message::Entity(entity_view::Message::ToggleArtistLikes) => {
                if self.entity.toggle_artist_likes(&self.liked_index) {
                    self.entity_hovered_row = None;
                    self.revision += 1;
                    return Task::batch([reset_entity_scroll(entity_view::PageKind::Songs, self.entity.route()), self.fetch_pictures()]);
                }
            }
            Message::Entity(entity_view::Message::ArtistCarousel { route, section, input }) => {
                if self.page != Page::Entity { return Task::none(); }
                if let Some(offset) = self.entity.update_artist_carousel(route, section, input, self.motion) {
                    return operation::scroll_to(section.id(route),
                        operation::AbsoluteOffset { x: offset, y: 0.0 });
                }
                if matches!(section, entity_view::Carousel::Discography)
                    && matches!(input, entity_view::CarouselInput::Measured(_) | entity_view::CarouselInput::NativeScroll(_))
                {
                    return self.fetch_pictures();
                }
            }
            Message::Entity(message) => {
                if matches!(&message, entity_view::Message::Scroll { offset, .. }
                    | entity_view::Message::DiscographyScroll { offset, .. } if *offset <= 0.0)
                    && self.route_slide.is_some_and(|slide| slide.back)
                    && self.entity.protects_scroll_on_back()
                {
                    return Task::none();
                }
                if matches!(message, entity_view::Message::Page(_)) {
                    self.release_hovered = None;
                    self.release_art_hovered = None;
                }
                let reset = match &message {
                    entity_view::Message::Page(entity_view::PageAction::DiscographyKind(_)) =>
                        reset_entity_scroll(entity_view::PageKind::Discography, self.entity.route()),
                    entity_view::Message::SetLikedFilter(_) | entity_view::Message::SetLikedSort(_)
                        | entity_view::Message::ToggleLikedSource(_) =>
                        reset_entity_scroll(entity_view::PageKind::LikedSongs, self.entity.route()),
                    _ => Task::none(),
                };
                let was_open = self.entity.is_open();
                let route = self.entity.route();
                let request = self
                    .entity
                    .handle(message)
                    .map(|request| self.load_entity(request))
                    .unwrap_or_else(Task::none);
                let restore = if was_open && !self.entity.is_open() {
                    if matches!(self.page, Page::Playlist | Page::LikedSongs | Page::Entity) {
                        self.return_from_entity();
                    }
                    self.restore_content()
                } else if route != self.entity.route() {
                    self.entity.sync_artist_likes(&self.liked_index);
                    if let Some(page) = self.current_entity_page() {
                        self.set_page_inner(page, !was_open);
                    }
                    self.restore_content()
                } else {
                    Task::none()
                };
                return Task::batch([request, restore, reset, self.fetch_pictures()]);
            }
            Message::EntityLoaded(response) => {
                let extend_liked = self.entity.pending_liked_snapshot() && self.liked_collection_matches_queue();
                let preview = if self.motion && self.page == Page::Entity
                    && self.entity.current_kind() == Some(entity_view::PageKind::Album)
                {
                    self.entity.model().filter(|m| m.page.is_none() && m.status.loading).map(|m| m.route)
                } else { None };
                if self.entity.finish(response) {
                    let restore = self.entity.take_reloaded_scroll();
                    if let Some(route) = preview.filter(|_| !restore) {
                        if self.entity.model().is_some_and(|m| m.route == route && matches!(m.page, Some(entity_view::Page::Album(_)))) {
                            self.album_reveal = Some((route, Instant::now()));
                        }
                    }
                    let scroll = if restore {
                        self.restore_entity_scroll()
                    } else {
                        Task::none()
                    };
                    self.fill_current_artist_durations();
                    if self.entity.current_kind() == Some(entity_view::PageKind::LikedSongs) {
                        if let Some(page) = self.entity.current_network_liked_playlist() {
                            self.liked_index.hydrate_ids(page.tracks.iter().map(|t| t.track.id.as_str()));
                        }
                        self.sync_sc_likes_visibility();
                        if extend_liked {
                            self.extend_active_liked_collection();
                        }
                    }
                    self.revision += 1;
                    self.entity.sync_artist_likes(&self.liked_index);
                    let prefetch = if self.page == Page::Entity {
                        self.entity.prefetch_artist_songs()
                            .or_else(|| self.entity.prefetch_artist_releases())
                            .map(|request| self.load_entity(request)).unwrap_or_else(Task::none)
                    } else { Task::none() };
                    return Task::batch([prefetch, scroll, self.fetch_pictures()]);
                }
            }
            Message::Home(msg) => match msg {
                home_view::Message::HoverSlot { slot, part, entered } => {
                    if matches!(self.page, Page::Home | Page::Equalizer)
                        && (!entered || !matches!(part, home_view::HoverPart::Song)
                            || self.last_scroll_at.elapsed() >= Duration::from_millis(100))
                    {
                        self.home.set_hover_slot(slot, part, entered);
                        if matches!(part, home_view::HoverPart::Song) {
                            return self.set_stream_hover(StreamHoverKey::Home(slot), entered);
                        }
                    }
                }
                home_view::Message::HoverCard { .. } | home_view::Message::HoverCardArtwork { .. } => {}
                home_view::Message::HoverSection { section, entered } => {
                    if entered {
                        self.home.hovered_section = Some(section);
                    } else if self.home.hovered_section == Some(section) {
                        self.home.hovered_section = None;
                    }
                }
                home_view::Message::ContextMenuSlot(slot) => {
                    if self.page != Page::Home { return Task::none(); }
                    let Some((item, _)) = self.home.menu_card(slot) else { return Task::none(); };
                    if self.home.source == HomeSource::YouTube
                        && !matches!(item.source.as_deref(), Some("soundcloud" | "yandex"))
                    {
                        let scope = home_view::MenuScope {
                            slot, route: self.page_instance, auth_epoch: self.yt_auth_epoch.load(Ordering::Relaxed),
                        };
                        return self.open_context_menu(ui::ContextMenuTarget::YouTubeHome(scope));
                    }
                    return self.update(Message::Home(home_view::Message::ContextMenuItem(item.clone())));
                }
                home_view::Message::MenuAction(menu, action) => return self.home_menu_action(menu, action),
                home_view::Message::ContextMenuItem(item) => {
                    if yandex_collection::is_yandex_item(&item) && item.item_type != "genre"
                        && yandex_collection::collection_id(&item).is_none() {
                        return Task::none();
                    }
                    return self.open_context_menu(ui::ContextMenuTarget::HomeItem(item));
                }
                home_view::Message::OpenSection(index) => {
                    use home_view::HomeSectionDestination;
                    match self.home.page.sections.get(index).and_then(|section| home_view::section_destination(&section.title)) {
                        Some(HomeSectionDestination::NewReleases) => return self.update(Message::Page(Page::NewReleases)),
                        Some(HomeSectionDestination::Library) => return self.update(Message::Page(Page::Library)),
                        None => {}
                    }
                }
                home_view::Message::PlayCard(item) => {
                    self.close_context_menu();
                    return self.open_home_item(item, true);
                }
                home_view::Message::ScrollShelf { section, delta, viewport } => {
                    let min = -viewport.offset;
                    let max = (viewport.max_offset - viewport.offset).max(0.0);
                    if !self.motion {
                        return operation::scroll_by(home_view::shelf_id(section),
                            operation::AbsoluteOffset { x: delta.clamp(min, max), y: 0.0 });
                    }
                    let pending = self.shelf_glides.entry(section).or_insert(0.0);
                    *pending = (*pending + delta).clamp(min, max);
                    return Task::none();
                }
                home_view::Message::ShelfScrolled { section, viewport } => {
                    let old_range = self.home.artwork_range(section);
                    self.home.shelf_viewports.insert(section, viewport);
                    if self.home.shelf_is_visible(section) && old_range != self.home.artwork_range(section) {
                        return self.fetch_pictures();
                    }
                }
                home_view::Message::FeedVisibility { route, generation, visible, mounted } => {
                    if !matches!(self.page, Page::Home | Page::Equalizer)
                        || route != self.page_instance || generation != self.home.generation
                    {
                        return Task::none();
                    }
                    let changed = self.home.shelf_visibility.len() != visible.len()
                        || visible.iter().any(|index| !self.home.shelf_is_visible(*index));
                    self.home.shelf_visibility.clear();
                    self.home.shelf_visibility.extend(visible.iter().map(|&index| (index, true)));
                    if visible.is_empty() { self.home.shelf_visibility.insert(0, false); }
                    self.shelf_glides.retain(|index, _| mounted.contains(index));
                    self.home.retain_mounted_hover(mounted);
                    if changed && !visible.is_empty() { return self.fetch_pictures(); }
                }
                home_view::Message::RetryArtwork { route, at } => {
                    if self.home.take_artwork_retry(route, at) && route == self.page_instance
                        && matches!(self.page, Page::Home | Page::Equalizer | Page::NewReleases)
                    {
                        return self.fetch_pictures();
                    }
                }
                home_view::Message::StopShelfGlide(section) => {
                    self.shelf_glides.remove(&section);
                }
                home_view::Message::DragShelf { section, offset } => {
                    self.shelf_glides.remove(&section);
                    return operation::scroll_to(home_view::shelf_id(section), operation::AbsoluteOffset { x: offset, y: 0.0 });
                }
                home_view::Message::SwitchSource(src) => {
                    if self.home.source != src {
                        self.home.source = src;
                        self.home.page = HomePage::default();
                        self.home.data_generation = self.home.generation.wrapping_add(1).max(1);
                        self.home.shelf_viewports.clear();
                        self.home.shelf_visibility.clear();
                        self.home.artwork_retry_at = None;
                        self.shelf_glides.clear();
                        return self.fetch_home(src, None);
                    }
                }
                home_view::Message::PlayItem(item) => {
                    if yandex_collection::is_yandex_item(&item) {
                        return self.open_home_item(item, false);
                    }
                    return self.open_home_item(item, true);
                }
                home_view::Message::OpenItem(item) => {
                    self.close_context_menu();
                    if yandex_collection::is_yandex_item(&item) {
                        return self.open_home_item(item, false);
                    }
                    if matches!(item.item_type.as_str(), "song" | "video") {
                        if item.item_type == "song" {
                            if let Some(album_id) = item.album_id {
                                let req = self.entity.open_album(album_id);
                                return self.open_entity_page(req, Page::Entity);
                            }
                        }
                        return Task::none();
                    }
                    return self.open_home_item(item, false);
                }
                home_view::Message::OpenArtist { id } => {
                    let req = self.entity.open_artist(id);
                    return self.open_entity_page(req, Page::Entity);
                }
                home_view::Message::Retry => {
                    if self.home.append_failed {
                        return self.request_next_home_page();
                    }
                    return self.fetch_home(self.home.source, None);
                }
                home_view::Message::LoadMore => return self.request_next_home_page(),
                home_view::Message::NearEnd(seq, token) => {
                    if seq == self.home.generation && !self.home.last_page_empty && self.home.error.is_none()
                        && self.home.page.continuation.as_deref() == Some(token.as_str())
                    {
                        return self.request_next_home_page();
                    }
                }
            },
            Message::HomeFeedbackDone { menu, scope, action, title, success } => {
                if self.home_feedback_pending.as_ref().is_none_or(|(id, _)| *id != menu) {
                    return Task::none();
                }
                self.home_feedback_pending = None;
                if self.home.source != HomeSource::YouTube
                    || self.yt_auth_epoch.load(Ordering::Relaxed) != scope.auth_epoch {
                    return Task::none();
                }
                let visible = self.page == Page::Home && self.page_instance == scope.route;
                let lang = self.prefs.appearance.language;
                if !success {
                    if visible { self.show_toast(ui::ToastKind::Error, tr(lang, "home.feedback_error")); }
                    return Task::none();
                }
                // Пока сервер обрабатывал действие, полка могла сменить позицию или уйти за экран.
                for section in &mut self.home.page.sections {
                    section.feedback.clear();
                }
                if !visible {
                    return self.fetch_home(HomeSource::YouTube, None);
                }
                let key = match action {
                    catalog::HomeFeedbackAction::Pin => "home.feedback_pinned",
                    catalog::HomeFeedbackAction::Unpin => "home.feedback_unpinned",
                    catalog::HomeFeedbackAction::NotInterested => "home.feedback_removed",
                };
                self.show_toast(ui::ToastKind::Success, tr(lang, key).replace("{title}", &title));
                return self.fetch_home(HomeSource::YouTube, None);
            }
            Message::HomeLoaded(seq, epoch, source, append, res) => {
                if seq != self.home.generation || source != self.home.source
                    || (source == HomeSource::YouTube && epoch != self.yt_auth_epoch.load(Ordering::Relaxed))
                {
                    return Task::none();
                }
                self.home_call = None;
                self.home.loading = false;
                self.home.loading_since = None;
                self.home.updating = false;
                match res {
                    Ok(mut page) => {
                        if self.context_menu.as_ref().is_some_and(|m| matches!(&m.target, ui::ContextMenuTarget::YouTubeHome(_))) {
                            self.close_context_menu();
                        }
                        self.home.data_generation = seq;
                        self.home.error = None;
                        self.home.last_page_empty = page.sections.is_empty();
                        page.continuation = page.continuation.filter(|token|
                            !token.trim().is_empty() && !self.home_requested_tokens.contains(token)
                        );
                        let previous = self.home.page.sections.iter().map(|section| {
                            let (category, title, first) = home_shelf_identity(section);
                            (category.to_owned(), title.to_owned(), first.map(str::to_owned))
                        }).collect::<Vec<_>>();
                        if append {
                            self.home.page.sections.extend(page.sections);
                            self.home.page.continuation = page.continuation;
                            self.home_pages_loaded += 1;
                        } else {
                            self.home.page = page;
                            self.home.shelf_viewports.retain(|index, _| *index < self.home.page.sections.len());
                            self.home.shelf_visibility.retain(|index, _| *index < self.home.page.sections.len());
                            self.shelf_glides.clear();
                            self.home_pages_loaded = 1;
                            self.home_requested_tokens.clear();
                        }
                        if source == HomeSource::YouTube {
                            order_home_sections(&mut self.home.page.sections);
                        }
                        let mut tasks = Vec::new();
                        for (index, ((category, title, first), section)) in previous.iter()
                            .zip(&self.home.page.sections).enumerate()
                        {
                            if home_shelf_identity(section) == (category.as_str(), title.as_str(), first.as_deref()) {
                                continue;
                            }
                            if let Some(viewport) = self.home.shelf_viewports.get_mut(&index) {
                                viewport.offset = 0.0;
                            }
                            self.shelf_glides.remove(&index);
                            tasks.push(operation::snap_to(home_view::shelf_id(index), operation::RelativeOffset::START));
                        }
                        if !tasks.is_empty() {
                            self.home.hovered_card = None;
                            self.home.hovered_card_artwork = None;
                            self.home.hovered_song = None;
                        }
                        if source == HomeSource::YouTube {
                            let need_seek = self.home_pages_loaded < 5
                                && (section_home_role(self.home.page.sections.first())
                                    != Some("listen-again")
                                    || section_home_role(self.home.page.sections.get(1))
                                        != Some("quick-picks"));
                            if need_seek {
                                tasks.push(self.request_next_home_page());
                            }
                        }
                        tasks.push(self.fetch_pictures());
                        return Task::batch(tasks);
                    }
                    Err(err) => {
                        self.home.append_failed = append;
                        if append {
                            self.home_requested_tokens.pop();
                        }
                        self.home.error = Some(err);
                    }
                }
            }
            Message::ChartArtistPortraitLoaded(id, url) => {
                self.discovery.history_chart_portraits.finish(id, url);
                if self.page == Page::History && self.discovery.history_charts_open {
                    return self.fetch_pictures();
                }
            }
            Message::Discovery(msg) => match msg {
                discovery_view::Message::SwitchReleasesSource(src) => {
                    if self.discovery.releases_source != src {
                        self.discovery.releases_source = src;
                        self.home.artwork_retry_at = None;
                        self.discovery.releases.clear();
                        self.discovery.releases_sections.clear();
                        if let Some(viewport) = self.discovery.releases_viewports.get_mut(&self.page_instance) {
                            viewport.offset = 0.0;
                        }
                        self.discovery.releases_hovered = None;
                        self.discovery.releases_artwork_hovered = None;
                        return Task::batch([
                            self.fetch_releases(),
                            operation::snap_to(discovery_view::new_releases_scroll_id(), operation::RelativeOffset::START),
                        ]);
                    }
                }
                discovery_view::Message::ReleasesViewport(route, viewport) => {
                    if self.page == Page::NewReleases && route == self.page_instance
                        && discovery_view::update_releases_viewport(&mut self.discovery, route, viewport)
                    {
                        self.cache.allow_cooled_retries(Instant::now());
                        return self.fetch_pictures();
                    }
                }
                discovery_view::Message::ReleasesSize(route, size) => {
                    let viewport = discovery_view::ReleasesViewport {
                        width: size.width,
                        height: size.height,
                        ..discovery_view::releases_viewport(&self.discovery, route)
                    };
                    if self.page == Page::NewReleases && route == self.page_instance
                        && discovery_view::update_releases_viewport(&mut self.discovery, route, viewport)
                    {
                        return self.fetch_pictures();
                    }
                }
                discovery_view::Message::ReleaseCard { route, key, message } => {
                    if self.page != Page::NewReleases || route != self.page_instance { return Task::none(); }
                    use home_view::Message as Card;
                    let message = match *message {
                        Card::HoverCard { entered, .. } => {
                            home_view::set_card_hover(&mut self.discovery.releases_hovered, key, entered);
                            return Task::none();
                        }
                        Card::HoverCardArtwork { entered, .. } => {
                            home_view::set_card_hover(&mut self.discovery.releases_artwork_hovered, key, entered);
                            return Task::none();
                        }
                        Card::OpenItem(item) => discovery_view::Message::OpenRelease(item),
                        Card::PlayItem(item) | Card::PlayCard(item) => discovery_view::Message::PlayRelease(item),
                        Card::OpenArtist { id } => discovery_view::Message::OpenArtist { id },
                        _ => return Task::none(),
                    };
                    return self.update(Message::Discovery(message));
                }
                discovery_view::Message::OpenRelease(item) => {
                    if item.to_track().is_some() {
                        return self.update(Message::Discovery(discovery_view::Message::PlayRelease(item)));
                    }
                    return self.open_home_item(item, false);
                }
                discovery_view::Message::PlayRelease(item) => {
                    return self.open_home_item(item, true);
                }
                discovery_view::Message::RetryReleases => return self.fetch_releases(),
                discovery_view::Message::SelectWaveSource(src) => {
                    if self.discovery.wave_source != src {
                        self.cancel_wave_start();
                        self.cancel_curated_mix();
                        self.soundcloud_station_loading = false;
                        self.discovery.wave_source = src;
                        self.discovery.wave_filter = match src {
                            WaveSource::YouTube => discovery_view::WaveFilter::All,
                            WaveSource::SoundCloud => discovery_view::WaveFilter::SoundCloud,
                            WaveSource::Yandex => discovery_view::WaveFilter::Yandex,
                        };
                        return self.fetch_wave();
                    }
                }
                discovery_view::Message::SelectWaveMood(mood) => {
                    if self.discovery.wave_mood != mood {
                        self.cancel_wave_start();
                        self.discovery.wave_mood = mood;
                        return self.fetch_wave();
                    }
                }
                discovery_view::Message::SelectWaveFilter(filter) => {
                    if self.clear_yandex_genre() {
                        self.cancel_wave_start();
                        self.cancel_curated_mix();
                        self.discovery.wave_filter = filter;
                        return self.fetch_wave();
                    }
                    if self.discovery.wave_filter != filter {
                        self.cancel_wave_start();
                        self.cancel_curated_mix();
                    }
                    self.discovery.wave_filter = filter;
                    let switched = self.discovery.select_wave_filter_station();
                    if let Some((id, source)) = switched {
                        if self.discovery.wave_active
                            && ((source == "soundcloud" && self.prefs.soundcloud_enabled && self.sc_connected)
                                || (source == "yandex" && self.yandex_ready()))
                        {
                            return self.update(Message::Discovery(discovery_view::Message::PlayWaveStation(id)));
                        }
                        self.discovery.wave_active = false;
                    }
                }
                discovery_view::Message::ScrollWaveFilters(direction) => {
                    let state = &mut self.discovery;
                    let revision = state.wave_filter_scroll.map_or(1, |(revision, _)| revision.wrapping_add(1));
                    state.wave_filter_scroll = Some((revision, direction * state.wave_filter_viewport.width * 0.55));
                }
                discovery_view::Message::WaveFilterViewport(viewport) => {
                    self.discovery.wave_filter_viewport = viewport;
                }
                discovery_view::Message::WaveStationArtwork(filter, artwork) => {
                    if self.page == Page::MyWave && self.discovery.wave_filter == filter
                        && self.discovery.wave_station_artwork != artwork
                    {
                        self.discovery.wave_station_artwork = artwork;
                        self.cache.allow_cooled_retries(Instant::now());
                        return self.fetch_pictures();
                    }
                }
                discovery_view::Message::SelectWaveStation(station) => {
                    if self.wave_start.is_none() {
                        self.discovery.wave_selected_id = Some(station.id);
                    }
                }
                discovery_view::Message::PlayWaveStation(id) => {
                    if self.page != Page::MyWave || self.wave_start.is_some() {
                        return Task::none();
                    }
                    self.cancel_curated_mix();
                    if id == wave_curate::STATION_ID {
                        return self.play_curated_mix();
                    }
                    self.discovery.wave_selected_id = Some(id.clone());
                    match self.discovery.wave_stations.iter().find(|station| station.id == id)
                        .map(|station| station.source.as_str())
                    {
                        Some("soundcloud") if self.prefs.soundcloud_enabled => return self.start_soundcloud_station(id),
                        Some("yandex") => return self.start_yandex_station(id),
                        Some("youtube") => {}
                        _ => return Task::none(),
                    }
                    self.soundcloud_station_loading = false;
                    self.discovery.wave_error = None;
                    return self.start_wave_recommendations(id.clone(), None, Some(id));
                }
                discovery_view::Message::ToggleCuratePanel => {
                    if self.page != Page::MyWave { return Task::none(); }
                    if self.discovery.wave_curate_open {
                        return self.close_curate_panel();
                    } else {
                        self.discovery.wave_curate_open = true;
                        self.discovery.wave_curate_error = None;
                        self.discovery.wave_curate_focus_index = 0;
                        return operation::focus(discovery_view::curate_focus_id(0));
                    }
                }
                discovery_view::Message::ToggleCurateMood(mood) => {
                    if self.page != Page::MyWave || self.discovery.wave_curate_building || wave_curate::mood_key(mood).is_none() {
                        return Task::none();
                    }
                    if let Some(pos) = self.discovery.wave_curate_moods.iter().position(|m| *m == mood) {
                        self.discovery.wave_curate_moods.remove(pos);
                    } else {
                        self.discovery.wave_curate_moods.push(mood);
                    }
                    self.discovery.wave_curate_error = None;
                    if let Some(index) = discovery_view::WaveFilter::CURATE_POOL.iter().position(|&entry| entry == mood) {
                        self.discovery.wave_curate_focus_index = index;
                    }
                }
                discovery_view::Message::BuildCuratedMix => return self.start_curated_mix(),
                discovery_view::Message::CloseCuratePanel => return self.close_curate_panel(),
                discovery_view::Message::CuratePanelSurface => {}
                discovery_view::Message::PrevWaveTrack => return self.update(Message::Previous),
                discovery_view::Message::ToggleWaveShuffle => return self.update(Message::ToggleShuffle),
                discovery_view::Message::CycleWaveRepeat => return self.update(Message::CycleRepeat),
                discovery_view::Message::ToggleWaveLike => return self.update(Message::ToggleLike),
                discovery_view::Message::ToggleWaveDislike => return self.update(Message::ToggleDislike),
                discovery_view::Message::ToggleWaveMute => return self.update(Message::Mute),
                discovery_view::Message::SetWaveVolume(v) => self.volume(v),
                discovery_view::Message::AdjustWaveVolume(delta) => {
                    if delta != 0.0 { self.volume((self.prefs.volume + delta).clamp(0.0, 1.0)); }
                }
                discovery_view::Message::OpenWaveVolumeInput => {
                    return self.update(Message::OpenVolumeInput);
                }
                discovery_view::Message::ToggleWaveQueue => return self.update(Message::ToggleQueue),
                discovery_view::Message::ToggleWaveLyrics => return self.update(Message::ToggleLyrics),
                discovery_view::Message::DownloadCurrentTrack => {
                    if let Some(id) = self.track().map(|t| t.id.clone()) {
                        return self.update(Message::PickLocalOverride(id));
                    }
                }
                discovery_view::Message::OpenCoverViewer => return self.update(Message::OpenCoverViewer),
                discovery_view::Message::StartPersonalWave => {
                    if self.page != Page::MyWave || self.wave_start.is_some() {
                        return Task::none();
                    }
                    self.cancel_curated_mix();
                    self.discovery.wave_selected_id = None;
                    self.soundcloud_station_loading = false;
                    let seed = self.track().filter(|track| track.needs_catalog()).cloned()
                        .or_else(|| history_wave_seed(&self.history_store));
                    let Some(seed) = seed else {
                        self.discovery.wave_active = false;
                        self.discovery.wave_error = Some(match self.prefs.appearance.language {
                            Language::En => "Play a track to start your personal wave",
                            Language::Ru => "Включите трек, чтобы запустить персональную волну",
                        }.into());
                        return Task::none();
                    };
                    self.discovery.wave_error = None;
                    return self.start_wave_recommendations(discovery_view::WAVE_PERSONAL_START_ID.into(), Some(seed), None);
                }
                discovery_view::Message::StartWave => {
                    if self.page != Page::MyWave || self.wave_start.is_some() {
                        return Task::none();
                    }
                    if self.discovery.wave_selected_id.as_deref() == Some(wave_curate::STATION_ID) {
                        return self.play_curated_mix();
                    }
                    self.discovery.select_wave_filter_station();
                    if let Some(id) = self.discovery.wave_selected_id.clone() {
                        return self.update(Message::Discovery(discovery_view::Message::PlayWaveStation(id)));
                    }
                    if matches!(self.discovery.wave_filter,
                        discovery_view::WaveFilter::SoundCloud | discovery_view::WaveFilter::Genres
                        | discovery_view::WaveFilter::Yandex)
                    {
                        self.discovery.wave_error = Some(match self.prefs.appearance.language {
                            Language::En => "No stations for this filter",
                            Language::Ru => "Для этого фильтра нет станций",
                        }.into());
                        return Task::none();
                    }
                    return self.update(Message::Discovery(discovery_view::Message::StartPersonalWave));
                }
                discovery_view::Message::NextWaveTrack => return self.update(Message::Next),
                discovery_view::Message::ToggleWavePlay => return self.update(Message::Toggle),
                discovery_view::Message::RetryWave => return self.fetch_wave(),
                discovery_view::Message::PlayHistory(track) => return self.play_single(track),
                discovery_view::Message::PlayHistoryRow(key) => {
                    let Some((rows, start)) = discovery_view::history_playback_rows(
                        &self.discovery, &self.liked_index, self.prefs.appearance.language, key,
                    ) else { return Task::none() };
                    return self.play_discovery_rows(Some(rows), Some(start), Some("history"));
                }
                discovery_view::Message::HoverHistoryRow(scope, entered) => {
                    if self.page == Page::History && self.page_instance == scope.route {
                        self.discovery.set_history_hover(scope, entered);
                    }
                }
                discovery_view::Message::RateHistoryRow(scope, action, expected, epoch) => {
                    if self.page != Page::History || self.page_instance != scope.route
                        || self.discovery.history_filter_revision != scope.filters
                    {
                        return Task::none();
                    }
                    if let Some(entry) = self.discovery.history.iter().find(|entry| entry.key == scope.key) {
                        if let Some(next) = self.history_rating_controls(entry).toggle(action, expected, epoch) {
                            return self.handle_rate(entry.track.track.id.clone(), next);
                        }
                    }
                }
                discovery_view::Message::HistorySearchInput(q) => {
                    if self.discovery.history_search != q {
                        self.discovery.history_search = q;
                        return self.reset_history_scroll();
                    }
                }
                discovery_view::Message::ToggleHistoryLikedOnly => {
                    self.discovery.history_liked_only = !self.discovery.history_liked_only;
                    return self.reset_history_scroll();
                }
                discovery_view::Message::HistoryCalendar(action) => {
                    if self.page == Page::History && self.discovery.update_history_calendar(action) {
                        return self.reset_history_scroll();
                    }
                }
                discovery_view::Message::SetHistoryDateRange(r) => {
                    if self.discovery.history_date_range != r {
                        self.discovery.history_date_range = r;
                        return self.reset_history_scroll();
                    }
                }
                discovery_view::Message::HistoryViewport(route, filters, viewport) => {
                    if self.page == Page::History && self.page_instance == route
                        && self.discovery.history_filter_revision == filters
                        && self.discovery.history_viewports.get(&route) != Some(&viewport)
                    {
                        let viewports = &mut self.discovery.history_viewports;
                        viewports.insert(route, viewport);
                        if viewports.len() > 52 {
                            if let Some(oldest) = viewports.keys().min().copied() {
                                viewports.remove(&oldest);
                            }
                        }
                        return self.fetch_pictures();
                    }
                }
                discovery_view::Message::ToggleHistoryCharts => {
                    let state = &mut self.discovery;
                    state.history_charts_open = self.page == Page::History && !state.history_charts_open;
                    state.history_chart_selected = None;
                    if state.history_charts_open {
                        state.history_chart_period = discovery_view::HistoryChartPeriod::All;
                        state.history_chart_metric = discovery_view::HistoryChartMetric::Artists;
                        state.history_chart_portraits.reopen();
                        return self.fetch_pictures();
                    }
                }
                discovery_view::Message::SetHistoryChartPeriod(p) => {
                    self.discovery.history_chart_period = p;
                    self.discovery.history_chart_selected = None;
                    return self.fetch_pictures();
                }
                discovery_view::Message::SetHistoryChartMetric(m) => {
                    self.discovery.history_chart_metric = m;
                    self.discovery.history_chart_selected = None;
                    return self.fetch_pictures();
                }
                discovery_view::Message::HoverHistoryChartSlice { index, entered } => {
                    let selected = &mut self.discovery.history_chart_selected;
                    if entered {
                        *selected = Some(index);
                    } else if *selected == Some(index) {
                        *selected = None;
                    }
                }
                discovery_view::Message::OpenHistoryChartAlbum(id) => {
                    return self.update(Message::Entity(entity_view::Message::OpenAlbum { id }));
                }
                discovery_view::Message::RequestClearHistory => {
                    self.discovery.history_confirm_clear = true;
                }
                discovery_view::Message::CancelClearHistory => {
                    self.discovery.history_confirm_clear = false;
                }
                discovery_view::Message::RefreshHistory => {
                    self.discovery.update_materialized_history(|| project_history(&self.history_store));
                    return self.fetch_pictures();
                }
                discovery_view::Message::ClearHistory => {
                    self.discovery.history_confirm_clear = false;
                    self.history_store.clear();
                    self.history_started_key = None;
                    self.listening_dirty = false;
                    self.discovery.history_load_issue = None;
                    self.discovery.update_materialized_history(Vec::new);
                    self.save_history(true);
                    return self.reset_history_scroll();
                }
                discovery_view::Message::OpenArtist { id } => {
                    let req = self.entity.open_artist(id);
                    return self.open_entity_page(req, Page::Entity);
                }
                discovery_view::Message::SelectLibraryViewTab(tab) => {
                    if tab != self.discovery.library_view_tab || !self.discovery.library_loading {
                        return self.fetch_library(tab);
                    }
                }
                discovery_view::Message::LibraryViewport(revision, viewport) => {
                    if self.page != Page::Library || revision != self.discovery.library_revision {
                        return Task::none();
                    }
                    let before = self.discovery.library_range(self.width, self.height);
                    self.discovery.library_viewport = viewport;
                    let pictures =
                        if self.discovery.library_range(self.width, self.height) != before {
                            self.fetch_pictures()
                        } else {
                            Task::none()
                        };
                    return Task::batch([pictures, self.more_library(false)]);
                }
                discovery_view::Message::SetLibrarySort(sort) => {
                    self.discovery.library_sort = sort;
                    self.discovery.reset_library_window();
                    self.discovery.refresh_library_order();
                    return Task::batch([self.fetch_pictures(), self.more_library(false)]);
                }
                discovery_view::Message::ShuffleLibrarySongs => {
                    return self.load_collection("MLCT".into(), "MLCT".into(), true);
                }
                discovery_view::Message::PlayLibrarySong(index, id) => {
                    let Some(index) = self.discovery.library_song_position(index, &id) else {
                        return Task::none();
                    };
                    if self.track().is_some_and(|track| track.id == id) { return self.update(Message::Toggle); }
                    return self.play_discovery_rows(None, Some(index), Some("library-songs"));
                }
                discovery_view::Message::OpenLibraryItem(item) => {
                    return self.open_home_item(item, false);
                }
                discovery_view::Message::PlayLibraryItem(item) => {
                    return self.open_home_item(item, true);
                }
                discovery_view::Message::NewPlaylistInput(val) => {
                    self.discovery.new_playlist_title = val;
                }
                discovery_view::Message::CreatePlaylist => {
                    let title = self.discovery.new_playlist_title.clone();
                    return self.trigger_create_playlist(title);
                }
                discovery_view::Message::RetryLibrary => {
                    if self.library_more.is_some() {
                        return self.more_library(true);
                    }
                    return self.fetch_library(self.discovery.library_view_tab);
                }
                discovery_view::Message::ChooseLocalFolder => {
                    return self.update(Message::ChooseLocalFolder);
                }
                discovery_view::Message::OpenLocalFiles => return self.update(Message::Pick),
                discovery_view::Message::RescanLocal => {
                    let folder = self.discovery.local_folder.clone();
                    return self.start_local_scan(folder);
                }
                discovery_view::Message::PlayLocal(index, id) => {
                    if self.discovery.local_tracks.get(index).is_none_or(|track| track.id != id) {
                        return Task::none();
                    }
                    if self.track().is_some_and(|track| track.id == id) { return self.update(Message::Toggle); }
                    if self.collection_matches_queue(self.discovery.local_tracks.iter(), Some("LOCAL")) {
                        if let Some((selected, _)) = self.queue.get_at(index) {
                            self.wave_autoplay_pending = false;
                            return self.begin(selected);
                        }
                    }
                    return self.install_playback_collection(self.discovery.local_tracks.clone(), index, Some("LOCAL".into()));
                }
                discovery_view::Message::LocalViewport { route, generation, rows, range } => {
                    if self.page == Page::Local && self.page_instance == route
                        && self.discovery.local_view_generation == generation
                        && rows == self.discovery.local_tracks.len() && !range.is_empty()
                        && self.discovery.local_viewports.get(&route) != Some(&range)
                    {
                        self.discovery.local_viewports.retain(|instance, _| {
                            *instance == route || self.nav_history.iter().any(|entry| entry.instance == *instance)
                        });
                        self.discovery.local_viewports.insert(route, range);
                        return self.fetch_pictures();
                    }
                }
                discovery_view::Message::ContextMenuItem(item) => {
                    return self.open_context_menu(ui::ContextMenuTarget::HomeItem(item));
                }
                discovery_view::Message::TrackContextMenu {
                    track,
                    remove_history_entry,
                } => {
                    let artist_id = self.matching_track_artist_id(&track).map(str::to_owned);
                    let album_id = self.track_album_ids.get(&track.id).cloned();
                    return self.open_context_menu(ui::ContextMenuTarget::Track {
                        track,
                        source: remove_history_entry.map_or(ui::TrackMenuSource::List, ui::TrackMenuSource::History),
                        artist_id,
                        album_id,
                    });
                }
            },
            Message::DiscoveryPage { seq, mixed, first, epoch, generation, result } => {
                let current = if mixed { self.wave_seq } else { self.releases_seq };
                if seq != current { return Task::none(); }
                let profile_changed = self.yt_auth_epoch.load(Ordering::Relaxed) != epoch;
                let stale = profile_changed || stream_disk::session_generation() != generation;
                if stale && !first { return Task::none(); }
                if stale && profile_changed && !self.yt_auth_pending {
                    if mixed && self.page == Page::MyWave { return self.fetch_wave(); }
                    if !mixed && self.page == Page::NewReleases { return self.fetch_releases(); }
                }
                if stale && !mixed {
                    self.discovery.releases_loading = false;
                    return Task::none();
                }
                let (render, more) = if first {
                    let mut result = result;
                    let more = result.as_mut().ok().and_then(|page| page.more.take());
                    let render = if mixed {
                        let stations = if stale { Ok(Vec::new()) } else { result.map(|page| page.stations) };
                        self.update(Message::WaveLoaded(seq, "youtube", stations))
                    } else {
                        self.update(Message::ReleasesLoaded(seq, result.map(|page| page.releases)))
                    };
                    (render, more)
                } else if let Ok(mut page) = result {
                    let changed = if mixed {
                        page.append_stations(&mut self.discovery.wave_stations)
                    } else {
                        page.append_releases(&mut self.discovery.releases_sections)
                    };
                    let visible = if mixed { self.page == Page::MyWave } else { self.page == Page::NewReleases };
                    let render = if changed && visible { self.fetch_pictures() } else { Task::none() };
                    (render, page.more)
                } else { return Task::none(); };
                if let Some(next) = more.filter(|_| !stale) {
                    return Task::batch([render, self.fetch_discovery_page(seq, epoch, *next)]);
                }
                return render;
            }
            Message::ReleasesLoaded(seq, res) => {
                if seq != self.releases_seq {
                    return Task::none();
                }
                self.discovery.releases_loading = false;
                match res {
                    Ok(page) => {
                        self.discovery.releases_error = None;
                        let mut sections = page.sections;
                        // Match Electron's [...rest, first] release shelf ordering.
                        if sections.len() > 1 {
                            let first = sections.remove(0);
                            sections.push(first);
                        }
                        self.discovery.releases.clear();
                        self.discovery.releases_sections = sections;
                        self.discovery.releases_hovered = None;
                        self.discovery.releases_artwork_hovered = None;
                        return self.fetch_pictures();
                    }
                    Err(err) => self.discovery.releases_error = Some(err),
                }
            }
            Message::SoundCloudStationLoaded(seq, generation, res) => {
                if seq != self.soundcloud_station_seq || !self.soundcloud_station_loading {
                    return Task::none();
                }
                self.soundcloud_station_loading = false;
                let pending = self.finish_wave_start(WaveStartPhase::SoundCloud(seq));
                if generation != self.generation || !self.prefs.soundcloud_enabled || !self.sc_connected {
                    return Task::none();
                }
                let tracks = match res {
                    Ok(tracks) if !tracks.is_empty() => tracks,
                    result => {
                        let reason = result.err().unwrap_or_else(|| "empty station response".to_owned());
                        diag_log::warn("radio", &format!("sc_station failed seq={seq} err={reason}"));
                        self.discovery.wave_active = false;
                        self.discovery.wave_error = Some(if reason == "empty station response" {
                            match self.prefs.appearance.language {
                                Language::En => "Could not load station, try another one",
                                Language::Ru => "Не удалось загрузить станцию. Выберите другую",
                            }.to_owned()
                        } else {
                            reason
                        });
                        return Task::none();
                    }
                };
                diag_log::info("radio", &format!("sc_station loaded seq={seq} tracks={}", tracks.len()));
                self.finish_yandex_station_track(false);
                self.leave_yandex_station(false);
                self.discovery.wave_active = true;
                self.discovery.wave_error = None;
                self.recommendations.clear();
                self.set_radio_sources(preferences::RadioSources {
                    youtube: true, soundcloud: true, yandex: false,
                });
                let tracks = tracks.into_iter().map(|item| {
                    self.record_track_credits(&item.track, &item.artists, &item.artist_ids);
                    self.record_album_id(&item.track.id, item.album_id.as_deref());
                    item.into_track()
                }).collect::<Vec<_>>();
                self.prune_replaced_queue_links(&tracks);
                let first = sc_radio::install_station(&mut self.queue, tracks);
                if let Some(first) = first {
                    return match pending {
                        Some(id) => self.play_wave_start(id, |deck| deck.begin(first)),
                        None => self.begin(first),
                    };
                }
                return Task::none();
            }
            Message::YandexStationLoaded(seq, generation, auth, result) =>
                return self.yandex_station_loaded(seq, generation, auth, result),
            Message::YandexStationMore(seq, result) => return self.yandex_station_more(seq, result),
            Message::WaveLoaded(seq, source, res) => {
                if seq != self.wave_seq {
                    return Task::none();
                }
                if source == "yandex-genre" { return self.yandex_genre_loaded(res); }
                let auth_epoch = self.yt_auth_epoch.load(Ordering::Relaxed);
                let res = if source == "youtube" && self.wave_request_auth_epoch != auth_epoch {
                    Ok(Vec::new())
                } else {
                    if source == "youtube" && res.is_ok() {
                        self.wave_youtube_epoch = Some(auth_epoch);
                    }
                    res
                };
                if !self.wave_refresh.receive(&mut self.discovery.wave_stations, source, res) {
                    return Task::none();
                }
                self.discovery.wave_loading = self.wave_refresh.pending();
                self.discovery.wave_error = self.wave_refresh.failure(
                    self.discovery.wave_stations.is_empty() && self.discovery.wave_curated.is_none(),
                );
                if self.discovery.wave_selected_id.as_deref() != Some(wave_curate::STATION_ID) {
                    self.discovery.select_wave_filter_station();
                }
                if self.page == Page::MyWave { return self.fetch_pictures(); }
            }
            Message::CuratedMixLoaded(seq, generation, auth_epoch, moods, built) => {
                if seq != self.wave_curate_seq || !self.discovery.wave_curate_building { return Task::none(); }
                self.wave_curate_calls.clear();
                self.discovery.wave_curate_building = false;
                if self.page != Page::MyWave || self.generation != generation
                    || self.yt_auth_epoch.load(Ordering::Relaxed) != auth_epoch {
                    self.cancel_curated_mix();
                    return Task::none();
                }
                let mut tracks = Vec::with_capacity(built.rows.len());
                for row in built.rows {
                    if !self.playable_source(&row.track) { continue; }
                    self.record_track_credits(&row.track, &row.artists, &row.artist_ids);
                    self.record_album_id(&row.track.id, row.album_id.as_deref());
                    tracks.push(row.into_track());
                }
                if tracks.is_empty() {
                    self.discovery.wave_curate_error = Some("wave.curate_empty");
                    return Task::none();
                }
                self.discovery.wave_curate_open = false;
                self.discovery.wave_curate_error = None;
                self.prefs.wave_curated_moods = moods.iter().filter_map(|&mood| wave_curate::mood_key(mood))
                    .map(str::to_owned).collect();
                self.discovery.wave_curated = Some(wave_curate::CuratedMix { moods, tracks });
                self.save();
                let play = self.play_curated_mix();
                if built.failed != 0 {
                    self.show_toast(ui::ToastKind::Info, tr(self.prefs.appearance.language, "wave.curate_partial"));
                }
                return Task::batch([play, operation::focus(discovery_view::curate_launcher_id())]);
            }
            Message::LibraryLoaded {
                seq,
                epoch,
                append,
                result,
            } => {
                if seq != self.library_seq {
                    return Task::none();
                }
                self.library_call = None;
                self.discovery.library_loading = false;
                if epoch != self.yt_auth_epoch.load(Ordering::Relaxed) {
                    self.library_more = None;
                    self.discovery.library_songs.clear();
                    self.discovery.library_items.clear();
                    self.discovery.refresh_library_order();
                    self.playlist_changes.library.clear();
                    return Task::none();
                }
                let page = match result {
                    Ok(page) => *page,
                    Err(error) => {
                        self.discovery.library_error = Some(error);
                        if !append {
                            self.playlist_changes.library.clear();
                        }
                        return Task::none();
                    }
                };
                if !append {
                    self.discovery.library_items.clear();
                    self.discovery.library_songs.clear();
                }
                let before = self.discovery.library_count();
                if self.discovery.library_view_tab == discovery_view::LibraryViewTab::Songs {
                    append_library_rows(&mut self.discovery.library_songs, page.songs, |row| {
                        &row.track.id
                    });
                } else {
                    append_library_rows(&mut self.discovery.library_items, page.items, |row| {
                        &row.id
                    });
                    for change in &self.playlist_changes.library {
                        change.library(&mut self.discovery.library_items);
                    }
                }
                self.library_stalled = if self.discovery.library_count() == before {
                    self.library_stalled.saturating_add(1)
                } else {
                    0
                };
                self.library_more = page.next.filter(|_| {
                    self.library_stalled < 4 && self.discovery.library_count() < 50_000
                });
                if self.library_more.is_none() {
                    self.playlist_changes.library.clear();
                }
                self.discovery.refresh_library_order();
                if self.page == Page::Library {
                    return Task::batch([self.fetch_pictures(), self.more_library(false)]);
                }
            }
            Message::LocalFolderPicked(folder) => {
                if let Some(dir) = folder {
                    self.local_folder_revision = self.local_folder_revision.wrapping_add(1);
                    self.prefs.local_folder = Some(dir.clone());
                    self.overrides.set_songs_dir(Some(dir.clone()));
                    if self.qa.is_none() {
                        let _ = local_library::save_electron_songs_path(&dir);
                    }
                    self.save();
                    return self.start_local_scan(Some(dir));
                }
            }
            Message::LocalScanned(seq, folder, tracks) => {
                if seq != self.local_seq || folder != self.discovery.local_folder {
                    return Task::none();
                }
                self.discovery.local_scanning = false;
                self.discovery.local_tracks = tracks;
                return Task::batch([self.refresh_override_badges(true), self.fetch_pictures()]);
            }
            Message::OverridePicked(track_id, path) => {
                if let Some(file) = path {
                    self.overrides.set(track_id, file);
                    if let Err(err) = self.overrides.save() {
                        self.notice = Some(format!("Could not save local override: {err}"));
                    }
                    return self.refresh_override_badges(true);
                }
            }
            Message::HoverQueueItem(key, hovered) => {
                let prefetch = self.set_stream_hover(StreamHoverKey::Queue(key.clone()), hovered);
                let now = Instant::now();
                if hovered {
                    self.queue_hover.set(Some(key), now, self.motion);
                    return Task::batch([prefetch, self.refresh_override_badges(false)]);
                } else {
                    self.queue_hover.exit(&key, now, self.motion);
                }
                return prefetch;
            }
            Message::QueueScrollViewport { start, offset, maximum, height } => {
                let clamped = self.queue_scroll.offset > maximum && offset == maximum;
                let retry = !self.queue_scroll.is_moving() && self.queue_scroll.offset != offset
                    && self.cache.allow_cooled_retries(Instant::now());
                self.queue_scroll.offset = offset;
                self.queue_scroll.maximum = maximum;
                self.queue_scroll.height = Some(height);
                if maximum == 0.0 {
                    self.queue_scroll.cancel();
                }
                let update = if retry && self.offsets[List::Queue as usize] == start {
                    self.fetch_pictures()
                } else {
                    self.update(Message::Scroll(List::Queue, start, 0.0))
                };
                if clamped {
                    return Task::batch([update, operation::scroll_to(
                        ui::list_id(List::Queue), operation::AbsoluteOffset { x: 0.0, y: offset },
                    )]);
                }
                return update;
            }
            Message::CancelQueueFocus => {
                self.queue_scroll.cancel();
                if self.cache.allow_cooled_retries(Instant::now()) {
                    return self.fetch_pictures();
                }
            }
            Message::QueueDragScroll(y) => {
                return operation::scroll_by(
                    ui::list_id(List::Queue),
                    operation::AbsoluteOffset { x: 0.0, y },
                );
            }
            Message::QueueRowActivate(id) => {
                if self.queue.current_id() == Some(id) {
                    return self.update(Message::Toggle);
                }
                return self.update(Message::Select(id));
            }
            Message::QueueDrop(from, target) => {
                if let Some(to) = self.queue.get_index(target) {
                    return self.update(Message::Move(from, to));
                }
            }
            Message::RateTrack(id, status) => {
                return self.handle_rate(id, status);
            }
            Message::Lyrics(msg) => match msg {
                lyrics_view::Message::SeekToMs(ms) => {
                    return self.update(Message::Seek(ms as f64 / 1000.0));
                }
                lyrics_view::Message::SetMode(mode) => {
                    self.lyrics_mode = mode;
                    if mode == lyrics_view::LyricsMode::Comments {
                        return self.fetch_comments(None, false);
                    }
                    return self.fetch_lyrics(false);
                }
                lyrics_view::Message::ToggleExpand => {
                    self.lyrics_expanded = !self.lyrics_expanded;
                }
                lyrics_view::Message::ToggleDescription => {
                    self.lyrics_desc_expanded = !self.lyrics_desc_expanded;
                }
                lyrics_view::Message::LoadMoreComments => {
                    if let Some(cont) = self
                        .comments
                        .as_ref()
                        .and_then(|c| c.continuation.clone())
                    {
                        return self.fetch_comments(Some(cont), true);
                    }
                }
                lyrics_view::Message::RetryComments => {
                    let cursor = self.comments.as_ref().and_then(|p| p.continuation.clone());
                    return self.fetch_comments(cursor, true);
                }
                lyrics_view::Message::Close => {
                    self.right_panel_visible = false;
                }
                lyrics_view::Message::Retry => {
                    return self.fetch_lyrics(true);
                }
            },
            Message::CommentsLoaded(seq, track_id, append, res) => {
                if seq != self.comments_seq
                    || self.comments_for_id.as_deref() != Some(track_id.as_str())
                {
                    return Task::none();
                }
                if self.track().is_none_or(|t| t.id != track_id) {
                    self.reset_comments();
                    return Task::none();
                }
                self.comments_call = None;
                match res {
                    Ok(page) => {
                        self.comments_error = None;
                        if append {
                            if let Some(existing) = self.comments.as_mut() {
                                existing.comments.extend(page.comments);
                                existing.continuation = entity_state::next_unseen_continuation(
                                    existing.continuation.take(), page.continuation, &mut self.comments_cursors,
                                );
                            } else {
                                self.comments = Some(page);
                            }
                        } else {
                            self.comments = Some(page);
                        }
                    }
                    Err(err) => {
                        self.comments_error = Some(err);
                    }
                }
            }
            Message::DownloadMissingDeps => {
                if self.runtime_downloading {
                    return Task::none();
                }
                let missing = self.runtime_status.missing_list();
                if missing.is_empty() {
                    self.runtime_status = runtime_deps::inspect();
                    return Task::none();
                }
                self.runtime_downloading = true;
                self.notice = None;
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || runtime_deps::download_missing(missing))
                            .await
                            .map_err(|e| e.to_string())
                            .and_then(|r| r)
                    },
                    Message::DepsDownloaded,
                );
            }
            Message::DepsDownloaded(res) => {
                self.runtime_downloading = false;
                match res {
                    Ok(status) => {
                        self.runtime_status = status;
                        if self.runtime_status.all_ready() {
                            self.runtime_banner_dismissed = true;
                        }
                    }
                    Err(err) => self.notice = Some(err),
                }
            }
            Message::DismissRuntimeBanner => {
                self.runtime_banner_dismissed = true;
            }
            Message::QaTick => {
                if self.qa_waiting_for_sc() {
                    return Task::none();
                }
                #[cfg(windows)]
                if self.native_hwnd == 0 {
                    return Task::none();
                }
                if self.window_id.is_none() {
                    return Task::none();
                }
                let home_ready = !self.home.loading && !self.home.page.sections.is_empty();
                let playing = self.phase == Phase::Playing
                    && self.qa.as_ref().and_then(|qa| qa.playback_probe.as_ref()).is_none_or(|p| p.ready(self.generation));
                let (cmd, warning) = match self.qa.as_mut() {
                    Some(qa) => (qa.poll_next(Instant::now(), home_ready, playing), qa.take_warning()),
                    None => return Task::none(),
                };
                if let Some(warn) = warning {
                    eprintln!("QA: {warn}");
                }
                let Some(cmd) = cmd else {
                    return Task::none();
                };
                return self.handle_qa_command(cmd);
            }
            Message::QaScreenshot(path, shot) => {
                let width = shot.size.width;
                let height = shot.size.height;
                let rgba = shot.rgba.to_vec();
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            qa_driver::save_screenshot_png(path, width, height, &rgba)
                        })
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r)
                    },
                    Message::QaScreenshotSaved,
                );
            }
            Message::QaScreenshotSaved(res) => {
                if let Err(err) = res {
                    eprintln!("QA screenshot error: {err}");
                }
                if let Some(qa) = self.qa.as_mut() {
                    qa.complete_screenshot();
                }
            }
            Message::LyricsLoaded(seq, track_id, res) => {
                if seq != self.lyrics_seq || self.lyrics_for_id.as_deref() != Some(track_id.as_str())
                    || self.track().map(|track| track.id.as_str()) != Some(track_id.as_str())
                    || self.lyrics_call.take().is_none()
                {
                    return Task::none();
                }
                self.lyrics_loading = false;
                match res {
                    Ok(data) => {
                        self.lyrics_error = None;
                        self.lyrics = Some(data);
                    }
                    Err(err) => {
                        self.lyrics = None;
                        self.lyrics_error = Some(err);
                    }
                }
            }
            Message::AuthChecked(generation, res) => {
                if generation != self.yt_auth_epoch.load(Ordering::Relaxed) {
                    return Task::none();
                }
                match res {
                    Ok(true) => {
                        self.sidebar_playlists_loading = self.playlists.is_empty();
                        let mirror = self.prefs.privacy.mirror_likes && !self.skip_likes_import;
                        let user_task = Self::startup_catalog_task(
                            &self.yt_auth_epoch, move |call| {
                                let user = catalog::get_user_info(call)?;
                                let files = user.channel_id.as_deref().filter(|_| mirror)
                                    .and_then(liked_mirror::Files::for_account);
                                let full = files.as_ref().map(|f| liked_mirror::read_sql(&f.complete))
                                    .transpose().map(|saved| saved.flatten().map(Box::new))
                                    .map_err(|_| "Could not read saved YouTube likes".to_owned());
                                let pending = files.as_ref().and_then(|f| liked_mirror::read_sql(&f.partial).ok().flatten()).map(Box::new);
                                Ok((user, full, pending))
                            }, Message::UserLoaded,
                        );
                        let playlists_task = self.read_sidebar_playlists();
                        let home_task = self.fetch_home(self.home.source, None);
                        return Task::batch([user_task, playlists_task, home_task]);
                    }
                    Ok(false) => {
                        self.yt_auth_pending = false;
                        self.yt_disconnected = true;
                        self.sidebar_playlists_loading = false;
                        self.user = None;
                        self.playlists.clear();
                        if self.liked_hydration.call.is_none() {
                            return self.reply_liked_hydration(Err(YOUTUBE_LIKES_DISCONNECTED.into()));
                        }
                    }
                    Err(err) => {
                        self.yt_auth_pending = false;
                        self.sidebar_playlists_loading = false;
                        self.notice = Some(err.clone());
                        if self.liked_hydration.call.is_none() {
                            return self.reply_liked_hydration(Err(err));
                        }
                    }
                }
            }
            Message::UserLoaded(generation, res) => {
                if generation != self.yt_auth_epoch.load(Ordering::Relaxed) {
                    return Task::none();
                }
                self.yt_auth_pending = false;
                match res {
                    Ok((user, Err(err), _)) => {
                        self.user = Some(user);
                        self.notice = Some(err.clone());
                        self.liked_hydration.mirror_unreadable = true;
                        return self.reply_liked_hydration(Err(err));
                    }
                    Ok((user, Ok(full), pending)) => {
                        self.liked_hydration.mirror_unreadable = false;
                        if self.user.as_ref().is_some_and(|old| old.name != user.name) {
                            self.reset_navigation();
                        }
                        self.user = Some(user);
                        if self.prefs.privacy.mirror_likes && !self.skip_likes_import
                            && !self.liked_hydration.changed_during_read && self.liked_hydration.snapshot.is_none()
                        {
                            self.liked_hydration.pending = pending;
                            if let Some(full) = full {
                                let page = Arc::new(full.page);
                                let persisted_dates = full.dates.len();
                                self.entity.merge_youtube_liked_dates(full.dates);
                                self.liked_hydration.aliases = full.aliases;
                                self.liked_hydration.stamp = full.stamp;
                                self.apply_youtube_library(&page, full.authoritative);
                                self.liked_hydration.cache_snapshot(Arc::clone(&page), full.authoritative);
                                if self.entity.youtube_liked_dates().len() > persisted_dates {
                                    self.persist_imported_likes();
                                }
                                if let Some(identity) = self.liked_hydration.waiting {
                                    self.entity.preview_liked_songs(identity, page, full.authoritative);
                                }
                            } else {
                                self.persist_imported_likes();
                            }
                        }
                        self.liked_hydration.protect_import = std::env::var_os("GOYMUSIC_RESYNC_LIBRARY").is_some();
                        self.liked_hydration.force |= self.liked_hydration.protect_import;
                        let liked = self.refresh_liked_library();
                        return Task::batch([liked, self.fetch_pictures()]);
                    }
                    Err(err) if err == catalog::YOUTUBE_SESSION_EXPIRED => {
                        // Устаревший ответ другого входа отсекается по yt_auth_epoch выше.
                        let next = self.yt_auth_epoch.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
                        catalog::bind_guest_after_expiry();
                        self.invalidate_youtube_home();
                        self.notice = Some(err);
                        return self.update(Message::AuthChecked(next, Ok(false)));
                    }
                    Err(err) if err == "rate_limited" || err == "YouTube Music: HTTP 403" => {
                        self.notice = Some(err.clone());
                        return self.reply_liked_hydration(Err(err));
                    }
                    Err(err) => {
                        self.notice = Some(err);
                        return self.start_liked_hydration();
                    }
                }
            }
            Message::PlaylistsLoaded(generation, seq, res) => {
                if generation != self.yt_auth_epoch.load(Ordering::Relaxed) || seq != self.sidebar_seq {
                    return Task::none();
                }
                self.sidebar_playlists_loading = false;
                let changes = self.playlist_changes.sidebar.take().unwrap_or_default();
                match res {
                    Ok(mut playlists) => {
                        for change in changes { change.sidebar(&mut playlists); }
                        self.playlists = playlists;
                        return self.fetch_pictures();
                    }
                    Err(err) if err == catalog::YOUTUBE_SESSION_EXPIRED => {
                        let next = self.yt_auth_epoch.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
                        catalog::bind_guest_after_expiry();
                        self.invalidate_youtube_home();
                        self.notice = Some(err);
                        return self.update(Message::AuthChecked(next, Ok(false)));
                    }
                    Err(err) if err != catalog::CANCELLED => {
                        diag_log::warn("catalog", &format!("playlists load failed: {err}"));
                        self.notice = Some(err);
                    }
                    Err(_) => {}
                }
            }
            Message::LibraryLikesChecked(generation, base, extra) => {
                let state = &mut self.liked_hydration;
                if generation != self.yt_auth_epoch.load(Ordering::Relaxed) || state.call.is_some() { return Task::none(); }
                let Some(current) = &state.canonical else { return Task::none(); };
                if !base.ptr_eq(&Arc::downgrade(current)) { return Task::none(); }
                state.supplement = None;
                if extra.is_empty() || state.changed_during_read || self.skip_likes_import
                    || self.liked_index.has_pending_ratings() { return Task::none(); }
                let mut known = current.tracks.iter().map(|row| row.track.id.as_str()).collect::<HashSet<_>>();
                known.extend(state.aliases.iter().map(|(_, target)| target.as_str()));
                let mut additions = Vec::new();
                let mut aliases = Vec::new();
                let mut seen_targets = HashSet::new();
                let mut seen_displays = HashSet::new();
                for item in &extra {
                    let id = item.row.track.id.as_str();
                    let target = item.target.as_deref().unwrap_or(id);
                    if known.contains(id) || known.contains(target) || !seen_targets.insert(target) { continue; }
                    if id != target { aliases.push((id.to_owned(), target.to_owned())); }
                    if seen_displays.insert(id) { additions.push(item.row.clone()); }
                }
                if additions.is_empty() { return Task::none(); }
                state.aliases.extend(aliases);
                let mut page = (**current).clone();
                page.tracks.extend(additions);
                if let Some(stamp) = state.stamp.as_mut() { stamp.count = page.tracks.len(); }
                let page = Arc::new(page);
                self.apply_youtube_library(&page, false);
                self.liked_hydration.cache_snapshot(Arc::clone(&page), false);
                self.save_youtube_library(page);
                return self.fetch_pictures();
            }
            Message::LikedHydrated(generation, res) => return self.finish_liked_hydration(generation, res),
            Message::OpenRenamePlaylist(id) => {
                if let Some(playlist) = self.playlists.iter().find(|playlist| playlist.id == id && playlist.owned) {
                    return self.open_rename_playlist(id, playlist.title.clone());
                }
            }
            Message::ToggleCreatePlaylist => {
                self.renaming_playlist = None;
                self.creating_playlist = !self.creating_playlist;
                self.new_playlist_name.clear();
                if self.creating_playlist {
                    self.user_menu_open = false;
                    self.sidebar_overlay_anim = if self.motion { 0.0 } else { 1.0 };
                    return operation::focus(ui::playlist_dialog_input_id());
                }
            }
            Message::PlaylistDialogSurface => {}
            Message::NewPlaylistName(val) => {
                self.new_playlist_name = val;
            }
            Message::CreatePlaylist => {
                if let Some((id, previous)) = self.renaming_playlist.take() {
                    self.creating_playlist = false;
                    let title = std::mem::take(&mut self.new_playlist_name).trim().to_owned();
                    if title.is_empty() || title == previous || !self.playlist_renames_pending.insert(id.clone()) {
                        return Task::none();
                    }
                    let (request_id, request_title) = (id.clone(), title.clone());
                    return self.youtube_write(
                        move |call| catalog::rename_playlist(request_id, request_title, call),
                        move |result| Message::PlaylistRenamed(id, title, result),
                    );
                }
                let name = self.new_playlist_name.clone();
                return self.trigger_create_playlist(name);
            }
            Message::PlaylistCreated(title, res) => match res {
                Ok(created) => {
                    self.apply_playlist_change(playlist_changes::Change::Create(created.id, title.clone()));
                    if !created.add_to_top {
                        self.notice = Some(match self.prefs.appearance.language {
                            Language::En => "Playlist created. Adding to the top was not confirmed.",
                            Language::Ru => "Плейлист создан. Добавление в начало не подтверждено.",
                        }.into());
                    }
                    self.show_toast(ui::ToastKind::Success, match self.prefs.appearance.language {
                        Language::En => format!("Playlist \"{title}\" created"),
                        Language::Ru => format!("Плейлист «{title}» создан"),
                    });
                }
                Err(err) => {
                    self.show_toast(ui::ToastKind::Error, match self.prefs.appearance.language {
                        Language::En => "Could not create playlist",
                        Language::Ru => "Не удалось создать плейлист",
                    });
                    self.notice = Some(err);
                }
            },
            Message::PlaylistRenamed(id, title, result) => {
                if !self.playlist_renames_pending.remove(&id) { return Task::none(); }
                match result {
                    Ok(()) => {
                        self.apply_playlist_change(playlist_changes::Change::Rename(id.clone(), title.clone()));
                        self.entity.rename_playlist(&id, &title);
                        self.revision += 1;
                        self.show_toast(ui::ToastKind::Success, match self.prefs.appearance.language {
                            Language::En => "Playlist renamed",
                            Language::Ru => "Плейлист переименован",
                        });
                    }
                    Err(error) => {
                        self.show_toast(ui::ToastKind::Error, match self.prefs.appearance.language {
                            Language::En => "Failed to rename playlist",
                            Language::Ru => "Не удалось переименовать плейлист",
                        });
                        self.notice = Some(error);
                    }
                }
            }
            Message::PlaylistDeleted(id, res) => match res {
                Ok(()) => {
                    self.playlist_renames_pending.remove(&id);
                    self.apply_playlist_change(playlist_changes::Change::Delete(id.clone()));
                    let current = self.entity.playlist_id() == Some(id.as_str());
                    let removed = self.entity.forget_playlist(&id);
                    self.nav_history.retain(|entry| !removed.contains(&entry.instance));
                    if self.active_playlist_id.as_deref() == Some(id.as_str()) {
                        self.active_playlist_id = None;
                    }
                    if current {
                        if let Some(page) = self.current_entity_page() {
                            self.set_page_inner(page, false);
                        } else {
                            self.return_from_entity();
                        }
                        return Task::batch([self.restore_content(), self.fetch_pictures()]);
                    }
                }
                Err(err) => self.notice = Some(err),
            },
            Message::OpenPlaylist(id) => {
                self.close_context_menu();
                if self.entity.playlist_id() == Some(id.as_str()) && self.page == Page::Playlist {
                    return self.entity.refresh().map(|request| self.load_entity(request)).unwrap_or_else(Task::none);
                }
                self.leave_collection();
                self.active_playlist_id = Some(id.clone());
                let title = self
                    .playlists
                    .iter()
                    .find(|p| p.id == id)
                    .map(|p| p.title.clone())
                    .unwrap_or_default();
                let page = if matches!(id.as_str(), "LM" | "VLLM") {
                    Page::LikedSongs
                } else {
                    Page::Playlist
                };
                let req = self.entity.open_playlist(id, title);
                return self.open_entity_page(req, page);
            }
            Message::OpenProfileFromKeyboard => {
                if self.sidebar_keys_enabled() {
                    let _ = self.update(Message::ToggleUserMenu);
                    return operation::focus(iced::widget::Id::new("sidebar-settings"));
                }
            }
            Message::ToggleUserMenu => {
                self.user_menu_open = !self.user_menu_open;
                if self.user_menu_open {
                    self.sidebar_overlay_anim = if self.motion { 0.0 } else { 1.0 };
                }
            }
            Message::CloseUserMenu => self.user_menu_open = false,
            Message::RefreshAuth => {
                self.user_menu_open = false;
                if !self.yt_auth_pending {
                    if self.notice.as_deref().is_some_and(|text| [Language::En, Language::Ru]
                        .into_iter().any(|lang| text == Self::signed_out_notice(lang)))
                    {
                        self.notice = None;
                    }
                    self.reset_curated_mix_account();
                    self.transport.send(Command::CancelSelection);
                    self.yt_auth_epoch.fetch_add(1, Ordering::Relaxed);
                    self.invalidate_youtube_home();
                    self.yt_auth_pending = true;
                    self.yt_disconnected = false;
                    let waiting = self.liked_hydration.waiting;
                    self.liked_hydration.cancel();
                    self.liked_hydration.waiting = waiting;
                    self.liked_ids_cache.clear();
                    self.liked_index.clear_youtube();
                    self.entity.set_youtube_liked_fallback(Vec::new());
                    self.entity.reset_youtube_liked_session();
                    self.sync_sc_likes_visibility();
                    return Self::startup_catalog_task(
                        &self.yt_auth_epoch, catalog::reconnect_youtube, Message::AuthChecked,
                    );
                }
            }
            Message::Logout => {
                if let Some(attempt) = self.yt_browser_attempt.take() {
                    attempt.cancel();
                }
                self.reset_curated_mix_account();
                self.transport.send(Command::CancelSelection);
                self.yt_auth_epoch.fetch_add(1, Ordering::Relaxed);
                self.invalidate_youtube_home();
                self.yt_auth_pending = false;
                self.electron_sync_epoch.fetch_add(1, Ordering::Relaxed);
                self.electron_syncing = false;
                self.user_menu_open = false;
                self.reset_navigation();
                self.user = None;
                self.sidebar_playlists_loading = false;
                self.playlists.clear();
                self.active_playlist_id = None;
                self.liked_index.clear();
                self.entity.sync_artist_likes(&self.liked_index);
                self.sync_sc_likes_visibility();
                self.liked_ids_cache.clear();
                self.liked_hydration.cancel();
                self.entity.set_youtube_liked_fallback(Vec::new());
                self.entity.reset_youtube_liked_session();
                self.yt_auth_pending = true;
                self.yt_disconnected = false;
                return Self::startup_catalog_task(&self.yt_auth_epoch, catalog::logout, Message::SignedOut);
            }
            Message::SignedOut(generation, result) => {
                if generation != self.yt_auth_epoch.load(Ordering::Relaxed) { return Task::none(); }
                self.yt_auth_pending = false;
                if result.is_err() {
                    self.notice = Some(match self.prefs.appearance.language {
                        Language::En => "Could not end the local YouTube session.",
                        Language::Ru => "Не удалось завершить локальный сеанс YouTube.",
                    }.into());
                    return Task::none();
                }
                self.yt_disconnected = true;
                self.notice = Some(Self::signed_out_notice(self.prefs.appearance.language).into());
                return self.reply_liked_hydration(Err(YOUTUBE_LIKES_DISCONNECTED.into()));
            }
            Message::Rated(LikedRatingResult { id, generation, seq, status, row, result }) => {
                if generation != self.yt_auth_epoch.load(Ordering::Relaxed) {
                    return Task::none();
                }
                if self.liked_index.finish_rating(&id, seq, result.is_ok()) {
                    if result.is_ok() {
                        self.liked_hydration.changed_during_read = true;
                        if status == LikeStatus::Like {
                            self.liked_ids_cache.insert(id.clone());
                        } else {
                            self.liked_ids_cache.remove(&id);
                            self.liked_hydration.aliases.retain(|(source, target)| {
                                if source == &id { self.liked_ids_cache.remove(target); }
                                source != &id && target != &id
                            });
                        }
                        let with_library = self.liked_hydration.canonical.is_some()
                            && !self.skip_likes_import && self.youtube_files().is_some();
                        if self.qa.is_none() && self.prefs.privacy.mirror_likes
                            && !(with_library && self.liked_hydration.canonical_complete) {
                            self.persist_liked_ids();
                        }
                        let liked_at = (status == LikeStatus::Like).then(like_time_ms);
                        self.entity.record_confirmed_youtube_rating(id, status, row.map(|row| *row), liked_at);
                        self.liked_hydration.stamp = None;
                        if !with_library { self.forget_youtube_progress(); }
                        if let Some(page) = self.liked_hydration.canonical.as_ref() {
                            let page = self.entity.confirmed_youtube_liked_projection(Arc::clone(page));
                            self.liked_hydration.canonical = Some(Arc::clone(&page));
                            self.save_youtube_library(page);
                        }
                    }
                    self.entity.sync_artist_likes(&self.liked_index);
                    self.revision += 1;
                    if let Err(err) = result {
                        self.notice = Some(err);
                    }
                    if self.page == Page::LikedSongs || (self.page == Page::History && self.discovery.history_liked_only) {
                        return self.fetch_pictures();
                    }
                }
            }
            Message::SoundCloudCacheRead(epoch, result) => {
                if epoch != self.sc_likes.account_epoch { return Task::none(); }
                self.sc_cache_loading = false;
                match result {
                    Ok(snapshot) => {
                        if self.sc_likes.apply_cache(snapshot) {
                            self.sync_sc_likes_visibility();
                            return Task::batch([self.fetch_pictures(), self.refresh_sc_likes()]);
                        }
                    }
                    Err(_) => {
                        self.sc_local_cache_error = true;
                        self.show_toast(ui::ToastKind::Error, tr(self.prefs.appearance.language, "settings.sc_local_cache_error"));
                    }
                }
                return self.refresh_sc_likes();
            }
            Message::RetrySoundCloudLocalCache => {
                if self.page == Page::Settings && self.sc_connected && self.prefs.soundcloud_enabled
                    && self.sc_local_cache_error && !self.sc_cache_loading
                {
                    return self.read_sc_cache(sc_auth::account_id().as_deref());
                }
            }
            Message::SoundCloudLocalLikes(enabled) => {
                if self.sc_local_sync.is_none() && !self.sc_likes.has_pending_ratings() {
                    self.prefs.sc_local_likes = enabled;
                    self.save();
                }
            }
            Message::SoundCloudLocalSyncFinished(epoch, job, attempted, successful, skipped) => {
                if epoch != self.sc_likes.account_epoch
                    || !self.sc_local_sync.as_ref().is_some_and(|active| Arc::ptr_eq(active, &job))
                {
                    return Task::none();
                }
                self.sc_local_sync = None;
                let done = successful.len();
                let lang = self.prefs.appearance.language;
                if self.sc_likes.complete_local_sync(successful, &skipped).is_err() {
                    self.show_toast(ui::ToastKind::Error, tr(lang, "settings.sc_local_commit_error"));
                    return Task::none();
                }
                let key = if skipped.is_empty() { "settings.sc_local_sync_result" } else { "settings.sc_local_sync_skipped" };
                let message = tr(lang, key)
                    .replace("{done}", &done.to_string()).replace("{total}", &attempted.to_string())
                    .replace("{skipped}", &skipped.len().to_string());
                self.show_toast(if done == attempted { ui::ToastKind::Success } else { ui::ToastKind::Info }, message);
                self.sync_sc_likes_visibility();
                return Task::batch([self.write_sc_cache(), self.fetch_pictures()]);
            }
            Message::SoundCloudCacheWritten(success) => {
                if !success { eprintln!("Could not save SoundCloud library cache"); }
            }
            Message::SoundCloudLikesLoaded(epoch, result) => {
                if epoch != self.sc_likes.epoch {
                    return Task::none();
                }
                self.sc_likes.reading = false;
                match result {
                    Ok(Some(snapshot)) => {
                        self.sc_likes.apply_snapshot(snapshot);
                        if self.sc_likes.merge_local_snapshot_identities().is_err() {
                            self.show_toast(ui::ToastKind::Error, tr(self.prefs.appearance.language, "settings.sc_local_failed"));
                        }
                        self.sync_sc_likes_visibility();
                        return Task::batch([self.write_sc_cache(), self.fetch_pictures()]);
                    }
                    Ok(None) => {}
                    Err(err) if self.page == Page::LikedSongs => self.notice = Some(err),
                    Err(_) => {}
                }
            }
            Message::SoundCloudTrackRated(epoch, request, result) => {
                if epoch != self.sc_likes.account_epoch { return Task::none(); }
                let error = result.as_ref().err().cloned();
                let finished = self.sc_likes.finish_rating(&request, result.ok());
                if !finished.accepted { return Task::none(); }
                let mut tasks = Vec::new();
                if let Some(err) = error {
                    self.revision += 1;
                    self.notice = Some(err);
                } else {
                    self.sync_sc_likes_visibility();
                    tasks.push(self.write_sc_cache());
                    tasks.push(self.fetch_pictures());
                }
                if let Some(next) = finished.next {
                    if let Some(token) = sc_auth::token().filter(|_| self.sc_connected
                        && self.prefs.soundcloud_enabled && !sc_auth::needs_login()) {
                        tasks.push(self.start_sc_rating(token, next));
                    } else {
                        self.sc_likes.cancel_ratings();
                    }
                } else if finished.refresh {
                    tasks.push(self.refresh_sc_likes());
                }
                return Task::batch(tasks);
            }
            Message::RecommendationsLoaded(seq, source, res) => {
                if seq != self.recommendations_seq {
                    return Task::none();
                }
                let Some(request) = self.suggested_request.as_mut() else { return Task::none(); };
                if !request.receive(source, res.as_ref().err().map(String::as_str)) {
                    return Task::none();
                }
                let (replace, capacity, provider_limit, completed) =
                    (request.replace, request.capacity, request.provider_limit, request.pending.is_empty());
                let mut protected = 0;
                let mut changed = false;
                let mut added = 0usize;
                let mut station_seed = None;
                let limit = if replace { capacity } else { capacity.saturating_sub(self.recommendations.len()) };
                let limit = limit.min(provider_limit);
                let raw_count = res.as_ref().ok().map(|items| items.youtube.len() + items.soundcloud.len() + items.yandex.len());
                let res_err = res.as_ref().err().cloned();
                if let Some(items) = res.ok().filter(|items| limit > 0 && !items.is_empty()
                    && (source != sc_radio::Source::Yandex || (self.yandex_connected && self.prefs.yandex_enabled))) {
                    let prior = self.recommendations.iter().filter(|_| !replace);
                    let items = sc_radio::merge(items, self.queue.iter().map(|(_, track)| track).chain(prior));
                    if !replace && !items.is_empty() {
                        let visible = (self.right_panel_visible && self.right_panel == RightPanel::Queue)
                            .then(|| self.visible_queue_artwork().1);
                        protected = suggested_protected_rows(visible, self.recommendations.len());
                    }
                    for entry in items.into_iter().take(limit) {
                        if !changed && replace {
                            self.recommendations.clear();
                            if let Some(request) = self.suggested_request.as_mut() {
                                request.replace = false;
                            }
                        }
                        changed = true;
                        added += 1;
                        if self.wave_autoplay_pending && station_seed.is_none() && self.playable_source(&entry.track) {
                            station_seed = Some(entry.track.clone());
                        }
                        self.record_track_credits(&entry.track, &entry.artists, &entry.artist_ids);
                        self.record_album_id(&entry.track.id, entry.album_id.as_deref());
                        self.recommendations.push(entry.into_track());
                    }
                }
                if let Some(err) = res_err {
                    diag_log::warn("radio", &format!("recs failed source={source:?} seq={seq} err={err}"));
                } else {
                    diag_log::info(
                        "radio",
                        &format!(
                            "recs source={source:?} seq={seq} raw={} added={added} total={} completed={completed}",
                            raw_count.unwrap_or(0),
                            self.recommendations.len(),
                        ),
                    );
                }
                if changed {
                    let overrides = &self.overrides;
                    let connected = self.yandex_ready();
                    sc_radio::interleave_tail(&mut self.recommendations, protected, |track| {
                        !connected && sc_radio::yandex_metadata_only(track, overrides.binding(&track.id).is_some())
                    });
                }
                let finished_error = if completed {
                    self.recommendations_loading = false;
                    self.suggested_request.take().and_then(|request| request.error)
                } else {
                    None
                };
                if let Some(first) = station_seed {
                    self.wave_autoplay_pending = false;
                    let pending = self.finish_wave_start(WaveStartPhase::Recommendations(seq));
                    self.recommendations.retain(|track| track.id != first.id);
                    self.discovery.wave_active = true;
                    self.queue.set_source_id(None);
                    return match pending {
                        Some(id) => self.play_wave_start(id, |deck| deck.play_station_seed(first)),
                        None => self.play_station_seed(first),
                    };
                }
                if completed && std::mem::take(&mut self.wave_autoplay_pending) {
                    let pending = self.finish_wave_start(WaveStartPhase::Recommendations(seq));
                    self.discovery.wave_active = false;
                    if pending.is_some() || finished_error.is_some() {
                        self.discovery.wave_error = Some(finished_error.unwrap_or_else(|| {
                            match self.prefs.appearance.language {
                                Language::En => "Could not load station, try another one",
                                Language::Ru => "Не удалось загрузить станцию. Выберите другую",
                            }.to_owned()
                        }));
                    }
                }
                if self.suggested_advance == Some(self.generation) {
                    if let Some(next) = self.next_entry(self.phase == Phase::Failed) {
                        return self.continue_queue(next);
                    }
                    if completed { self.suggested_advance = None; }
                }
                if changed { return self.fetch_pictures(); }
            }
            Message::RefreshRecommendations => {
                return self.fetch_recommendations(true);
            }
            Message::ToggleAutoplay => {
                let next = !self.queue.autoplay();
                self.queue.set_autoplay(next);
                if !next { self.suggested_advance = None; }
                self.save_queue();
            }
            Message::ToggleLyrics => {
                self.queue_hover = ui::QueueHover::default();
                self.queue_scroll.cancel();
                if self.right_panel_visible && self.right_panel == RightPanel::Lyrics {
                    self.right_panel_visible = false;
                } else {
                    self.right_panel_visible = true;
                    self.right_panel = RightPanel::Lyrics;
                    return self.fetch_lyrics(false);
                }
            }
            Message::CloseRightPanel => {
                self.queue_hover = ui::QueueHover::default();
                self.queue_scroll.cancel();
                self.right_panel_visible = false;
            }
            Message::ToggleQueue => {
                self.queue_hover = ui::QueueHover::default();
                if self.right_panel_visible && self.right_panel == RightPanel::Queue {
                    self.queue_scroll.cancel();
                    self.right_panel_visible = false;
                } else {
                    self.right_panel_visible = true;
                    self.right_panel = RightPanel::Queue;
                    self.cache.allow_cooled_retries(Instant::now());
                    self.focus_current_queue_track();
                    return self.fetch_pictures();
                }
            }
            Message::ToggleQueueSourceYouTube => {
                let mut sources = self.prefs.radio_sources;
                sources.youtube = !self.queue_source_yt;
                return self.update_queue_radio_sources(sources);
            }
            Message::ToggleQueueSourceSoundCloud => {
                if self.prefs.soundcloud_enabled {
                    let mut sources = self.prefs.radio_sources;
                    sources.soundcloud = !self.queue_source_sc;
                    return self.update_queue_radio_sources(sources);
                }
            }
            Message::ToggleQueueSourceYandex => {
                if self.prefs.yandex_enabled {
                    let mut sources = self.prefs.radio_sources;
                    sources.yandex = !self.queue_source_ya;
                    return self.update_queue_radio_sources(sources);
                }
            }
            Message::ToggleLike => {
                if let Some(track) = self.track() {
                    let id = track.id.clone();
                    let next = if self.current_like_status() == LikeStatus::Like {
                        LikeStatus::Indifferent
                    } else {
                        LikeStatus::Like
                    };
                    return self.handle_rate(id, next);
                }
            }
            Message::ToggleDislike => {
                if let Some(track) = self.track() {
                    let id = track.id.clone();
                    let next = if self.current_like_status() == LikeStatus::Dislike {
                        LikeStatus::Indifferent
                    } else {
                        LikeStatus::Dislike
                    };
                    return self.handle_rate(id, next);
                }
            }
            Message::Pick if !self.picker => {
                self.picker = true;
                return Task::perform(
                    async {
                        rfd::AsyncFileDialog::new()
                            .set_title("Open audio files")
                            .add_filter("Audio", local_library::AUDIO_EXT)
                            .add_filter("All files", &["*"])
                            .pick_files()
                            .await
                            .unwrap_or_default()
                            .into_iter()
                            .map(|file| file.path().to_owned())
                            .collect()
                    },
                    Message::Files,
                );
            }
            Message::Files(paths) => {
                self.picker = false;
                return self.append(paths.into_iter().map(Track::local_path));
            }
            Message::PlaySingle(track) => return self.play_single(track),
            Message::PlaySearchRow(index, id) => {
                if self.track().is_some_and(|track| track.id == id) {
                    return self.update(Message::Toggle);
                }
                let Some((tracks, start)) = self.search.playback_list(index, &id, |track| self.playable_source(track)) else {
                    return Task::none();
                };
                return self.play_collection(tracks, start, None);
            }
            Message::Add(track, play) => {
                self.close_context_menu();
                if play {
                    return self.play_single(track);
                }
                self.recommendations.retain(|candidate| candidate.id != track.id);
                self.queue.append(track);
                self.revision += 1;
                self.save_queue();
                return self.fetch_pictures();
            }
            Message::PlaySuggested(index, track_id) => {
                self.close_context_menu();
                let Some(index) = self.recommendations.get(index).filter(|track| track.id == track_id)
                    .map(|_| index).or_else(|| self.recommendations.iter().position(|track| track.id == track_id)) else {
                    return Task::none();
                };
                if !self.playable_source(&self.recommendations[index]) {
                    return Task::none();
                }
                let mut selected = None;
                let preceding: Vec<_> = self.recommendations.drain(..=index).collect();
                for track in preceding {
                    if self.playable_source(&track) {
                        selected = Some(self.queue.append(track));
                    }
                }
                if let Some(selected) = selected {
                    return self.begin(selected);
                }
            }
            Message::PlayNext(track) => {
                self.close_context_menu();
                let start = self.queue.current_id().is_none();
                self.recommendations.retain(|candidate| candidate.id != track.id);
                let id = self.queue.play_next(track);
                self.revision += 1;
                if start {
                    return self.begin(id);
                }
                self.save_queue();
                return self.fetch_pictures();
            }
            Message::QueuePlayNext(id) => {
                self.close_context_menu();
                let Some(to) = self.queue.next_position_for(id) else { return Task::none() };
                if self.queue.current_id() == Some(id) {
                    let Some((next, _)) = self.queue.get_at(to) else { return Task::none() };
                    if self.queue.move_entry(to - 1, to) {
                        return self.begin(next);
                    }
                } else {
                    return self.update(Message::Move(id, to));
                }
            }
            Message::RestartTrack(id) => {
                self.close_context_menu();
                if self.queue.current_id() == Some(id) {
                    let seek = self.update(Message::Seek(0.0));
                    return Task::batch([seek, self.update(Message::SetPlaying(true))]);
                }
            }
            Message::Select(id) => {
                self.close_context_menu();
                return self.begin(id);
            }
            Message::Remove(id) => {
                self.close_context_menu();
                let current = self.queue.current_id() == Some(id);
                if current { self.finish_yandex_station_track(false); }
                if self.queue.remove(id).is_none() {
                    return Task::none();
                }
                self.revision += 1;
                if current {
                    if let Some(next) = self.queue.current_id() {
                        return self.begin(next);
                    }
                    self.cancel_lyrics_request();
                    self.leave_yandex_station(false);
                    self.remote_resolves.cancel_current();
                    self.generation += 1;
                    self.pending_generation = None;
                    self.finish_ambient_wait(false);
                    self.buffered = None;
                    self.transport.send(Command::Clear(self.generation, self.seek_nonce));
                    self.save_listening();
                    self.phase = Phase::Empty;
                    self.position = 0.0;
                    self.duration = None;
                    self.preview = None;
                    self.seek_hover = None;
                    self.reset_spectrum();
                    self.sync_media(false);
                }
                self.save_queue();
                return self.fetch_pictures();
            }
            Message::Move(id, to) => {
                let Some(from) = self.queue.get_index(id) else {
                    return Task::none();
                };
                let old_current_index = self.queue.current_index();
                if self.queue.move_entry(from, to) {
                    self.revision += 1;
                    self.save_queue();
                    if self.queue.current_index() != old_current_index {
                        self.focus_current_queue_track();
                    }
                    return self.fetch_pictures();
                }
            }
            Message::CycleRepeat => {
                let repeat = match self.queue.repeat() {
                    Repeat::Off => Repeat::All,
                    Repeat::All => Repeat::One,
                    Repeat::One => Repeat::Off,
                };
                self.queue.set_repeat(repeat);
                self.save_queue();
            }
            Message::ToggleShuffle => {
                if self.queue.is_empty() {
                    return Task::none();
                }
                if self.queue.is_shuffled() {
                    self.queue.restore_order();
                } else {
                    self.shuffle_queue();
                }
                self.revision += 1;
                self.save_queue();
                return self.fetch_pictures();
            }
            Message::OverrideBadgeChecked(probe, exists, started_at, force) => {
                let current = self.overrides.binding(&probe.id).map(|(path, _)| path);
                self.override_availability.finish(probe, current, exists);
                return self.refresh_override_badges_at(started_at, force);
            }
            Message::OverrideStreamChecked { generation, id, path, checked_at, exists, skip_fast } => {
                let current = self.overrides.binding(&id);
                let matching = current.is_some_and(|(current, _)| current == path.as_path());
                if matching {
                    self.override_availability.record(id, path.clone(), checked_at, exists);
                }
                if self.generation != generation || self.pending_generation != Some(generation)
                    || self.override_playback != Some((generation, OverridePlayback::Checking))
                {
                    return Task::none();
                }
                if !matching {
                    self.override_playback = None;
                    return self.resolve(skip_fast);
                }
                if exists == Some(true) {
                    self.override_playback = Some((generation, OverridePlayback::Loaded));
                    self.pending_generation = None;
                    let loudness = current.and_then(|(_, gain)| gain);
                    self.load_stream(generation, ResolvedStream::new(path.to_string_lossy().into_owned(), loudness));
                } else {
                    self.override_playback = Some((generation, OverridePlayback::Unavailable));
                    return self.resolve(skip_fast);
                }
            }
            Message::ResolveRemoteWake => {
                self.remote_resolves.wake();
                if self.phase == Phase::Loading && self.track().is_some_and(Track::needs_catalog) {
                    return self.resolve(self.stream_retried == Some(self.generation));
                }
            }
            Message::QueueSaveDue(gen) => {
                if self.pending_queue_save == Some(gen) && !self.profile_shutdown_saved { self.save_queue(); }
            }
            Message::PrefetchWaitExpired(gen) => {
                if self.pending_generation == Some(gen) && self.generation == gen
                    && self.next_stream_prefetch.as_ref().is_some_and(|job| job.requested_by == Some(gen))
                {
                    self.cancel_stream_prefetch();
                    return self.resolve(false);
                }
            }
            Message::StreamHoverDue => {
                self.stream_hover_timer = false;
                let Some(deadline) = self.stream_hover.as_ref().map(|hover| hover.deadline) else { return Task::none(); };
                if deadline > Instant::now() { return self.arm_stream_hover(deadline); }
                return self.dispatch_stream_prefetch();
            }
            Message::NextStreamPrefetched(result) => {
                if let Some(prefetch) = self.next_stream_prefetch.take() {
                    self.remote_resolves.finish_prefetch();
                    if self.stream_prefetch_is_current(&prefetch)
                        && (prefetch.requested_by.is_some() || prefetch.kind == StreamPrefetchKind::Hover
                            || self.nearby_tracks().into_iter().flatten().any(|track| track.id == prefetch.target))
                    {
                        if let Some(source) = result {
                            if yandex_collection::is_yandex_id(&prefetch.target) {
                                self.stream_cache.put(prefetch.target.clone(), source);
                                // После паузы или перемотки короткая ссылка может истечь до перехода.
                                // Успех ограничивает сам кеш, ошибку не повторяем на каждом тике.
                                if self.stream_cache.contains_fresh(&prefetch.target) {
                                    self.prefetched_targets.retain(|id| id != &prefetch.target);
                                }
                            } else {
                                self.stream_cache.put(prefetch.target, source);
                            }
                        }
                    }
                    if self.phase == Phase::Loading && self.pending_generation == Some(self.generation) {
                        return self.resolve(self.stream_retried == Some(self.generation));
                    }
                    return self.start_next_stream_prefetch();
                }
            }
            Message::Resolved(id, remote, cache_epoch, auth_epoch, sc_epoch, result) => {
                if remote && !self.remote_resolves.finish(id) {
                    return Task::none();
                }
                if id == self.generation
                    && self.pending_generation == Some(id)
                    && self.phase == Phase::Loading
                {
                    self.pending_generation = None;
                    match result {
                        Ok(source) => {
                            if remote && self.cache_epoch == cache_epoch
                                && self.yt_auth_epoch.load(Ordering::Relaxed) == auth_epoch
                            {
                                if let Some(track) = self.track().filter(|t| (!yandex_collection::is_yandex_id(&t.id) || self.yandex_ready())
                                    && (!sc_likes::is_track_id(&t.id) || (sc_epoch == self.sc_likes.account_epoch
                                        && self.sc_connected && self.prefs.soundcloud_enabled))) {
                                    self.stream_cache.put(track.id.clone(), source.clone());
                                }
                            }
                            self.load_stream(id, source);
                        }
                        Err(e) => {
                            let track_id = self.track().map(|t| t.id.as_str()).unwrap_or("-");
                            diag_log::warn("resolve", &format!("resolve failed gen={id} id={track_id} remote={remote} err={e}"));
                            // Пока ссылки нет, не сигнализируем Python об отказе CDN через skipFast.
                            if remote && !self.resolve_retried && self.stream_retried != Some(id)
                                && stream_resolve::retryable_failure(&e)
                            {
                                self.resolve_retried = true;
                                self.pending_generation = Some(id);
                                return self.resolve(false);
                            }
                            return self.fail_track(e);
                        }
                    }
                } else if remote
                    && self.phase == Phase::Loading
                    && self.pending_generation == Some(self.generation)
                    && self.track().is_some_and(Track::needs_catalog)
                {
                    return self.resolve(self.stream_retried == Some(self.generation));
                }
            }
            Message::Picture(batch, id, art, wanted_cover) => {
                if !self.cache.accept(&batch) { return self.fetch_pictures(); }
                let active = self.track().is_some_and(|track| track.id == id);
                let has_cover = art.as_ref().is_some_and(|picture| picture.has_cover);
                if active && has_cover {
                    self.ambient_source_revision = self.ambient_source_revision.wrapping_add(1);
                }
                self.cache.finish(id, art);
                if active && wanted_cover && !has_cover && self.ambient_source().is_none() {
                    self.finish_ambient_wait(false);
                }
                return self.fetch_pictures();
            }
            Message::RetryTrackPictures(at) => {
                if self.track_picture_retry_at == Some(at) {
                    self.track_picture_retry_at = None;
                    return self.fetch_pictures();
                }
            }
            Message::AlbumBlurReady(epoch, id, blurred) => {
                if epoch != self.cache_epoch { return Task::none(); }
                if let Some((_, levels)) = self.album_blur.as_mut().filter(|(key, _)| key == &id) {
                    *levels = blurred;
                }
            }
            Message::AmbientReady(revision, blur, image) => {
                self.ambient_rendering = false;
                if self.ambient_source_revision == revision
                    && self.ambient_source().is_some_and(|(_, desired)| desired == blur)
                {
                    let key = (revision, blur);
                    if let (Some(image), Some(id)) = (image, self.track().map(|track| track.id.clone())) {
                        self.ambient_rendered = Some(key);
                        self.ambient_failed = None;
                        let first_image = self.cache.get_ambient(&id).is_none();
                        self.cache.pin_ambient(id, image);
                        self.finish_ambient_wait(first_image);
                    } else {
                        self.ambient_failed = Some(ambient_failure(self.ambient_failed, key));
                        if self.ambient_failed == Some((key, 2)) {
                            self.finish_ambient_wait(false);
                        }
                    }
                }
                return self.refresh_ambient();
            }
            Message::AmbientWaitExpired(generation) => {
                if self.generation == generation {
                    self.finish_ambient_wait(false);
                }
            }
            Message::ProfileWriteCompleted(result) => self.profile_write_completed(result),
            Message::Audio(Audio::Buffered { generation, seek, range }) => {
                if self.generation == generation && self.seek_nonce == seek
                    && matches!(self.phase, Phase::Playing | Phase::Paused | Phase::Loading)
                {
                    self.buffered = range;
                }
            }
            Message::Audio(Audio::State { generation: id, seek, playing, position, duration })
                if self.generation == id && self.seek_nonce == seek && self.phase != Phase::Failed =>
            {
                self.update_yandex_station_clock(id, position, playing);
                let phase = if playing {
                    self.consecutive_failures = FailureStreak::default();
                    Phase::Playing
                } else {
                    Phase::Paused
                };
                let duration = duration.filter(|d| d.is_finite() && *d > 0.0);
                let changed_duration = duration != self.duration;
                if changed_duration {
                    if let Some((track, seconds)) = self.queue.current_track_mut().zip(duration) {
                        track.duration = Some(format_duration_clock(seconds));
                    }
                }
                let changed = self.phase != phase || changed_duration;
                let mut seconds = self.history_clock.advance(self.position, position,
                    self.prefs.privacy.history && !self.seeking && (self.phase == Phase::Playing || playing));
                if let Some(qa) = self.qa.as_mut().filter(|_| self.seeking) {
                    let started = qa.seek_started.take();
                    if playing { qa.last_seek_ms = started.map(|at| at.elapsed().as_millis()); }
                }
                self.seeking = false;
                self.position = position.max(0.0);
                self.sample_time = Instant::now();
                self.duration = duration;
                self.phase = phase;
                let mut started_history = false;
                if let Some(probe) = self.qa.as_mut().and_then(|qa| qa.playback_probe.as_mut())
                    .filter(|p| p.generation == id && !p.rejected)
                {
                    if playing { probe.presented(id); }
                } else if let Some(total) = self.history_clock.recordable_seconds() {
                    started_history = self.record_history_if_needed(id);
                    if started_history { seconds = total; }
                }
                if seconds > 0 {
                    if let (Some((_, current)), Some(key)) = (self.queue.current(), self.history_started_key) {
                        if let Some((index, total)) = self.history_store.advance_listening(seconds, &current.id, key) {
                            self.listening_dirty = true;
                            if self.discovery.history_materialized {
                                if let Some(item) = self.discovery.history.get_mut(index).filter(|row| row.key == key) {
                                    item.listened_seconds = total;
                                    self.discovery.history_listening_changed();
                                } else {
                                    self.discovery.update_materialized_history(|| project_history(&self.history_store));
                                }
                            }
                        } else {
                            self.history_started_key = None;
                        }
                    }
                }
                if started_history || self.history_clock.flush_due() || !playing {
                    self.save_listening();
                }
                if playing {
                    if let Some((a, b)) = self.loop_range {
                        if self.position >= b {
                            return self.update(Message::Seek(a));
                        }
                    }
                } else {
                    self.reset_spectrum();
                }
                if changed {
                    self.sync_media(changed_duration);
                }
                if playing {
                    return Task::batch([self.start_next_stream_prefetch(), self.fetch_yandex_station(false, false)]);
                }
            }
            Message::Audio(Audio::Looped { generation, seek, seamless })
                if self.generation == generation && self.seek_nonce == seek && self.phase != Phase::Failed =>
            {
                diag_log::info("playback", &format!("looped gen={generation} seamless={seamless}"));
                if let Some(qa) = self.qa.as_mut().filter(|_| seamless) {
                    qa.gapless_repeats += 1;
                }
                self.finish_yandex_station_track(true);
                self.save_listening();
                self.history_recorded_gen = None;
                self.history_started_key = None;
                self.history_clock = Default::default();
                self.position = 0.0;
                self.sample_time = Instant::now();
                self.buffered = None;
                self.sync_media(false);
            }
            Message::Audio(Audio::End { generation, seek })
                if self.generation == generation && self.seek_nonce == seek && self.phase != Phase::Failed =>
            {
                self.buffered = None;
                self.finish_yandex_station_track(true);
                let starting_wave = self.wave_start.is_some() || self.discovery.wave_curate_building;
                if !starting_wave {
                    if let Some(next) = self.queue.next_matching(true, |track| self.playable_source(track)) {
                        return self.begin(next);
                    }
                }
                if !starting_wave && self.queue.autoplay() {
                    let cur_id = self.track().map(|t| t.id.as_str());
                    if let Some(next_rec) = self
                        .recommendations
                        .iter()
                        .find(|r| Some(r.id.as_str()) != cur_id && self.playable_source(r))
                        .or_else(|| self.recommendations.iter().find(|r| self.playable_source(r)))
                        .cloned()
                    {
                        let next_id = next_rec.id.clone();
                        self.recommendations.retain(|r| r.id != next_id);
                        let entry = self.queue.append(next_rec);
                        return self.begin(entry);
                    }
                }
                let suggestions = if starting_wave { Task::none() } else { self.fetch_queue_recommendations(false, true) };
                self.transport.send(Command::Clear(self.generation, self.seek_nonce));
                self.save_listening();
                self.phase = Phase::Ended;
                self.seeking = false;
                self.position = self.duration.unwrap_or(self.position);
                self.reset_spectrum();
                self.sync_media(false);
                return suggestions;
            }
            Message::Audio(Audio::Error(id, e)) if self.generation == id && self.phase != Phase::Failed => {
                if let Some(live) = self.transport.live_position(id, self.seek_nonce) {
                    self.position = live;
                }
                diag_log::warn(
                    "playback",
                    &format!(
                        "audio error gen={id} pos={:.2} dur={:?} retry={} err={}",
                        self.position, self.duration, e.retry_stream, e.message
                    ),
                );
                self.buffered = None;
                if self.override_playback == Some((id, OverridePlayback::Loaded)) {
                    self.override_playback = Some((id, OverridePlayback::Unavailable));
                    self.pending_generation = Some(id);
                    self.phase = Phase::Loading;
                    self.seeking = false;
                    return Task::batch([self.refresh_override_badges(true), self.resolve(false)]);
                }
                if e.retry_stream {
                    if let Some(retry) = self.retry_stream(id) {
                        return retry;
                    }
                }
                self.seeking = false;
                return self.fail_track(e.message);
            }
            Message::Audio(Audio::SettingsError(e)) => {
                self.notice = Some(format!("Could not save preview settings: {e}"));
            }
            Message::Toggle => return self.update(Message::SetPlaying(self.phase != Phase::Playing)),
            Message::SetPlaying(want) => {
                self.suggested_advance = None;
                self.clear_yandex_station_advance();
                if self.ready() {
                    self.transport.send(Command::Playing(want));
                } else if want && self.phase != Phase::Loading {
                    let id = self
                        .queue
                        .current_id()
                        .or_else(|| self.queue.get_at(0).map(|(id, _)| id));
                    if let Some(id) = id {
                        return self.begin(id);
                    }
                }
            }
            Message::Stop => {
                self.discard_prepared();
                self.suggested_advance = None;
                self.finish_yandex_station_track(false);
                self.clear_yandex_station_advance();
                self.cancel_wave_start();
                self.save_listening();
                self.remote_resolves.cancel_current();
                self.generation += 1;
                self.pending_generation = None;
                self.finish_ambient_wait(false);
                self.buffered = None;
                self.transport.send(Command::Clear(self.generation, self.seek_nonce));
                self.phase = if self.queue.current_id().is_some() {
                    Phase::Ended
                } else {
                    Phase::Empty
                };
                self.position = 0.0;
                self.duration = None;
                self.preview = None;
                self.seek_hover = None;
                self.seeking = false;
                self.reset_spectrum();
                self.sync_media(false);
            }
            Message::Next => {
                self.consecutive_failures = FailureStreak::default();
                if let Some(next) = self.next_entry(false) {
                    return self.begin(next);
                }
                self.finish_yandex_station_track(false);
                let suggestions = self.fetch_queue_recommendations(false, true);
                if self.suggested_advance == Some(self.generation) || self.yandex_station_waiting() {
                    if self.ready() { self.transport.send(Command::Playing(false)); }
                    return suggestions;
                }
                return Task::batch([suggestions, self.update(Message::SetPlaying(false))]);
            }
            Message::Previous => {
                if self.queue.current_id().is_some() {
                    if self.ready() && self.position > 3.0 {
                        return self.update(Message::Seek(0.0));
                    }
                    let previous = (0..self.queue.current_index().unwrap_or(0)).rev()
                        .filter_map(|index| self.queue.get_at(index))
                        .find(|(_, track)| self.playable_source(track))
                        .map(|(id, _)| id);
                    if let Some(previous) = previous {
                        return self.begin(previous);
                    }
                }
            }
            Message::Preview(value) => {
                self.preview = value;
                self.seek_hover = None;
            }
            Message::SeekHover(generation, seconds) if generation == self.generation => {
                self.seek_hover = seconds;
            }
            Message::FocusPlayerRail(kind) => return operation::focus(kind.id()),
            Message::SeekBy(delta) => {
                let base = if self.phase == Phase::Playing && !self.seeking && self.preview.is_none() {
                    self.transport
                        .live_position(self.generation, self.seek_nonce)
                        .unwrap_or_else(|| self.position + self.sample_time.elapsed().as_secs_f64().min(1.0))
                } else {
                    self.position
                };
                return self.update(Message::Seek(base + delta));
            }
            Message::Seek(s) => {
                self.preview = None;
                self.seek_hover = None;
                if self.ready() {
                    if let Some(d) = self.duration {
                        let from = self.position;
                        self.position = s.clamp(0.0, d);
                        diag_log::info(
                            "playback",
                            &format!("seek gen={} from={from:.2} to={:.2}", self.generation, self.position),
                        );
                        self.seek_nonce = self.seek_nonce.wrapping_add(1);
                        self.seeking = true;
                        if let Some(qa) = self.qa.as_mut() {
                            qa.seek_started = Some(Instant::now());
                            qa.last_seek_ms = None;
                        }
                        self.buffered = None;
                        self.sample_time = Instant::now();
                        self.spectrum.clear();
                        self.transport
                            .send(Command::Seek(self.position, self.seek_nonce));
                        self.sync_media(false);
                    }
                }
            }
            Message::Equalizer(msg) => return self.update_equalizer(msg),
            Message::SpectrumTick => self.poll_spectrum(),
            Message::SaveEqualizer => {
                if let Some(deadline) = self.equalizer_save_due {
                    if deadline > Instant::now() { return Self::equalizer_timer(deadline); }
                    self.equalizer_save_due = None;
                    self.flush_equalizer();
                }
            }
            Message::Volume(v) => self.volume(v),
            Message::Normalization(enabled) => {
                self.prefs.normalization_enabled = enabled;
                self.transport.send(Command::Normalization(enabled));
                self.save();
            }
            Message::VolumeBy(delta) => {
                self.volume(self.prefs.volume + delta);
                self.save();
            }
            Message::Mute => {
                self.volume(if self.prefs.volume > 0.0 {
                    0.0
                } else {
                    self.last_volume
                });
                self.save();
            }
            Message::Save => self.save(),
            Message::Nyan(v) => {
                self.prefs.nyan = v;
                self.frame = 0;
                self.save();
            }
            Message::Ambient(v) => {
                self.prefs.ambient = v;
                if !v {
                    self.ambient_waiting = false;
                    self.ambient_prev = None;
                    self.ambient_fade = 1.0;
                }
                self.save();
                return self.fetch_pictures();
            }
            Message::DeckDimming(dimming) => {
                self.prefs.appearance.deck_dimming = dimming;
                self.theme = ui::theme(self.prefs.appearance);
                self.save();
            }
            Message::TransitionSpeed(speed) => {
                self.prefs.appearance.transition_speed = speed;
                self.save();
            }
            Message::PlaybackTimeMode(mode) => {
                self.seek_hover = None;
                self.prefs.appearance.playback_time = mode;
                self.save();
            }
            Message::Language(lang) => {
                self.prefs.appearance.language = lang;
                if let Some(tray) = &self.tray {
                    tray.set_labels(tray_labels(lang));
                }
                self.save();
            }
            Message::HistoryEnabled(enabled) => {
                if !enabled {
                    self.save_listening();
                    self.history_clock = Default::default();
                }
                self.prefs.privacy.history = enabled;
                self.save();
                self.cleanup_history();
            }
            Message::MirrorLikes(enabled) => {
                self.prefs.privacy.mirror_likes = enabled;
                if enabled {
                    self.skip_likes_import = false;
                    if self.qa.is_none() { self.persist_liked_ids(); }
                } else {
                    self.entity.set_youtube_liked_fallback(Vec::new());
                }
                self.save();
            }
            Message::Retention(interval) => {
                if self.prefs.privacy.history {
                    self.prefs.privacy.retention = interval;
                    self.save();
                    self.cleanup_history();
                }
            }
            Message::HistoryCleanup => self.cleanup_history(),
            Message::ConfirmSettings(action) => self.settings_confirm = action,
            Message::AcceptSettings => {
                match self.settings_confirm.take() {
                    Some(SettingsAction::ClearHistory) => {
                        return self.update(Message::Discovery(discovery_view::Message::ClearHistory));
                    }
                    Some(SettingsAction::ClearLikes) => {
                        let lang = self.prefs.appearance.language;
                        if let Some(writer) = &self.profile_writer { writer.flush(); }
                        if self.qa.is_none() && !save_liked_cache(&HashSet::new(), true) {
                            self.show_toast(ui::ToastKind::Error, i18n::tr(lang, "privacy.failed"));
                        } else {
                            self.skip_likes_import = true;
                            self.sc_import.clear();
                            self.sync_sc_likes_visibility();
                            if let Some(root) = queue_root() {
                                if self.qa.is_none() {
                                    self.write_profile(profile_writer::Kind::ImportedSoundCloud, false,
                                        move || sc_likes::save_electron_snapshot(&root, &[]));
                                }
                            }
                            self.liked_hydration.aliases.clear();
                            self.liked_hydration.stamp = None;
                            self.forget_youtube_progress();
                            if let Some(files) = self.youtube_files() {
                                self.write_profile(profile_writer::Kind::YoutubeLibrary, false,
                                    move || liked_mirror::remove(&files.complete));
                            }
                            self.entity.set_youtube_liked_fallback(Vec::new());
                            self.liked_ids_cache.clear();
                            self.liked_index.hydrate_ids(std::iter::empty::<String>());
                            self.entity.sync_artist_likes(&self.liked_index);
                            self.revision += 1;
                            self.show_toast(ui::ToastKind::Success, i18n::tr(lang, "privacy.likes_cleared"));
                        }
                    }
                    Some(SettingsAction::ResetOverrides) => return self.update(Message::ResetOverrides),
                    Some(SettingsAction::RestoreOverrides) => return self.update(Message::RestoreOverrides),
                    Some(SettingsAction::SyncSoundCloudLocal(epoch)) => return self.sync_sc_local_likes(epoch),
                    None => {}
                }
            }
            Message::CloseToTray(v) => {
                self.prefs.close_to_tray = v;
                self.save();
            }
            Message::SoundCloudEnabled(v) => {
                self.prefs.soundcloud_enabled = v;
                if !v { self.clear_sc_prefetch(); }
                self.sync_radio_sources();
                if !v {
                    if self.soundcloud_station_loading
                        || self.track().is_some_and(|track| sc_likes::is_track_id(&track.id)) {
                        self.cancel_wave_start();
                    }
                    self.cancel_sc_local_sync();
                    if !self.sc_sign_in.busy() { self.sc_sign_in = sc_auth::SignInState::Idle; }
                    self.sc_draft = sc_auth::Draft::default();
                    self.sc_likes.cancel_ratings();
                    self.sc_likes.invalidate_read();
                    self.soundcloud_station_loading = false;
                }
                self.save();
                self.sync_sc_likes_visibility();
                self.recommendations.retain(|track| !sc_radio::is_external(track));
                if !v {
                    if self.track().is_some_and(|t| t.needs_catalog() && sc_likes::is_track_id(&t.id)
                        && !matches!(self.override_playback,
                            Some((generation, OverridePlayback::Loaded | OverridePlayback::Checking))
                            if generation == self.generation)) {
                        let _ = self.update(Message::Stop);
                    }
                    self.search.clear_soundcloud();
                }
                let likes = if v { self.refresh_sc_likes() } else { Task::none() };
                let wave = if self.page == Page::MyWave || self.discovery.wave_loading || !self.discovery.wave_stations.is_empty() {
                    self.fetch_wave()
                } else {
                    Task::none()
                };
                return Task::batch([likes, self.fetch_recommendations(true), wave]);
            }
            Message::YandexEnabled(v) => {
                let previous = self.yandex_suggested_state();
                self.prefs.yandex_enabled = v;
                if !v {
                    self.stop_yandex_stream();
                    self.reset_yandex_likes();
                }
                self.sync_sc_likes_visibility();
                self.sync_radio_sources();
                self.save();
                let wave = if self.page == Page::MyWave || self.discovery.wave_loading || !self.discovery.wave_stations.is_empty() {
                    self.fetch_wave()
                } else {
                    Task::none()
                };
                return Task::batch([wave, self.resync_yandex_suggested(previous), self.refresh_yandex_likes(false)]);
            }
            Message::StartYouTubeAuth => {
                if self.yt_browser_attempt.is_some() {
                    return Task::none();
                }
                let attempt = browser::LoginAttempt::default();
                self.yt_browser_attempt = Some(attempt.clone());
                #[cfg(windows)]
                let bounds = windows::soundcloud_login_bounds(self.native_hwnd);
                #[cfg(not(windows))]
                let bounds = None;
                self.show_toast(
                    ui::ToastKind::Info,
                    match self.prefs.appearance.language {
                        Language::En => "Complete YouTube Music sign-in in the opened browser window.",
                        Language::Ru => "Завершите вход в YouTube Music в открывшемся окне браузера.",
                    },
                );
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            catalog::yt_browser_login(None, bounds, &attempt.call)
                        })
                        .await
                        .map_err(|_| "YouTube sign-in failed".to_owned())?
                    },
                    Message::YouTubeAuthFinished,
                );
            }
            Message::CancelYouTubeAuth => {
                if let Some(attempt) = self.yt_browser_attempt.take() {
                    attempt.cancel();
                }
            }
            Message::YouTubeAuthFinished(result) => {
                let cancelled = self
                    .yt_browser_attempt
                    .take()
                    .is_some_and(|attempt| attempt.cancelled());
                match result {
                    Ok(()) if !cancelled => {
                        self.show_toast(
                            ui::ToastKind::Info,
                            match self.prefs.appearance.language {
                                Language::En => "YouTube Music connected.",
                                Language::Ru => "YouTube Music подключен.",
                            },
                        );
                        return self.update(Message::RefreshAuth);
                    }
                    Err(ref msg) if cancelled || msg == catalog::CANCELLED => {
                        self.show_toast(
                            ui::ToastKind::Info,
                            match self.prefs.appearance.language {
                                Language::En => "YouTube Music sign-in cancelled.",
                                Language::Ru => "Вход в YouTube Music отменен.",
                            },
                        );
                    }
                    Err(msg) => {
                        self.show_toast(ui::ToastKind::Error, msg);
                    }
                    Ok(()) => {}
                }
            }
            Message::CheckSoundCloudSession(force) => {
                if self.sc_sign_in.busy() || self.sc_refreshing { return Task::none(); }
                if sc_auth::needs_login() {
                    if self.sc_connected {
                        if self.soundcloud_station_loading {
                            self.cancel_wave_start();
                        }
                        self.sc_connected = false;
                        self.sc_sign_in = sc_auth::SignInState::Idle;
                        self.sc_username = None;
                        self.reset_sc_likes();
                        self.invalidate_recommendations();
                        self.show_toast(ui::ToastKind::Info, tr(self.prefs.appearance.language, "settings.sc_expired"));
                    }
                    return Task::none();
                }
                let Some(access) = sc_auth::token() else { return Task::none(); };
                if !self.sc_connected {
                    if self.sc_recheck_at.is_some_and(|time| Instant::now() >= time) {
                        return self.check_sc_token_task(sc_auth::Login::Restore(access));
                    }
                    return Task::none();
                }
                if !force && !sc_auth::due() { return Task::none(); }
                if force { self.sc_sign_in = sc_auth::SignInState::Idle; }
                self.sc_refreshing = true;
                let epoch = self.sc_likes.account_epoch;
                return Task::perform(async move {
                    tokio::task::spawn_blocking(move || {
                        sc_auth::refresh(&access, force)?;
                        Ok(())
                    }).await.map_err(|_| "SoundCloud session unavailable".to_owned())?
                }, move |result| Message::SoundCloudRenewed(epoch, force, result));
            }
            Message::SoundCloudRenewed(epoch, force, result) => {
                if epoch != self.sc_likes.account_epoch { return Task::none(); }
                self.sc_refreshing = false;
                if sc_auth::needs_login() {
                    return self.update(Message::CheckSoundCloudSession(false));
                }
                self.sc_sign_in = self.sc_sign_in.after_renewal(force, result.is_ok());
                if sc_auth::unsaved() {
                    self.show_toast(ui::ToastKind::Error, tr(self.prefs.appearance.language, "settings.sc_unsaved"));
                } else if force {
                    let lang = self.prefs.appearance.language;
                    if result.is_ok() {
                        self.show_toast(ui::ToastKind::Success, tr(lang, "settings.sc_renewed"));
                        return self.refresh_sc_likes();
                    }
                    self.show_toast(ui::ToastKind::Error, tr(lang, "settings.sc_refresh_error"));
                }
            }
            Message::ConnectSoundCloud | Message::ConnectSoundCloudAlternate => {
                if !self.can_enter_sc_session() { return Task::none(); }
                let path = if matches!(msg, Message::ConnectSoundCloudAlternate) {
                    if !self.sc_uses_external_browser() { return Task::none(); }
                    let Some(path) = self.sc_integrated_browser.clone() else { return Task::none(); };
                    Some(path)
                } else {
                    self.prefs.sc_browser.clone()
                };
                let login = self.check_sc_token_task(sc_auth::Login::Browser(path));
                let focus = operation::focus(iced::widget::Id::new(browser::CANCEL_ID));
                return Task::batch([focus, login]);
            }
            Message::CancelSoundCloudLogin => {
                if let Some(attempt) = &self.sc_browser_attempt {
                    attempt.cancel();
                }
            }
            Message::SoundCloudDefaultBrowser((choice, alternate)) => {
                self.sc_default_browser = Some(choice);
                self.sc_integrated_browser = alternate;
            }
            Message::ChooseSoundCloudBrowser => {
                if self.sc_sign_in.busy() || self.page != Page::Settings || self.browser_picker.is_some()
                    || self.settings_confirm.is_some() { return Task::none(); }
                let started = Instant::now();
                self.browser_picker = Some(browser::Picker { started, entries: None, focus: 0 });
                return operation::focus(browser::row_id(0)).chain(Task::perform(async {
                    tokio::task::spawn_blocking(browser::installed).await.unwrap_or_default()
                }, move |entries| Message::SoundCloudBrowsers(started, entries)));
            }
            Message::SoundCloudBrowsers(started, entries) => {
                if let Some(picker) = self.browser_picker.as_mut().filter(|picker| picker.started == started) {
                    let chosen = self.prefs.sc_browser.as_deref();
                    picker.focus = entries.iter().position(|b| chosen.map_or(b.default, |path| b.path == path)).unwrap_or(0);
                    picker.entries = Some(entries);
                    return self.reveal_browser_focus();
                }
            }
            Message::CloseBrowserPicker => {
                if self.browser_picker.take().is_some() {
                    return operation::focus(iced::widget::Id::new(browser::CHOOSE_ID));
                }
            }
            Message::SoundCloudSiteOpened => {
                if self.sc_browser_attempt.take().is_some_and(|attempt| attempt.cancelled()) {
                    self.sc_sign_in = sc_auth::SignInState::Failed(sc_auth::SignInIssue::Closed);
                    if self.page == Page::Settings && self.prefs.soundcloud_enabled {
                        return operation::focus(iced::widget::Id::new(browser::SIGN_IN_ID));
                    }
                    return Task::none();
                }
                if self.sc_sign_in == sc_auth::SignInState::WaitingForBrowser {
                    self.sc_sign_in = sc_auth::SignInState::BrowserOpened;
                    if self.page == Page::Settings {
                        return operation::focus(iced::widget::Id::new("settings.sc_access"));
                    }
                }
            }
            Message::SoundCloudBrowserPicked(path) => {
                if self.page != Page::Settings || self.sc_sign_in.busy() || self.settings_confirm.is_some() {
                    return Task::none();
                }
                if let Some(path) = &path {
                    let entries = self.browser_picker.as_ref().and_then(|picker| picker.entries.as_ref());
                    if entries.is_none_or(|items| !items.iter().any(|entry| entry.path == *path)) {
                        return Task::none();
                    }
                }
                let was_open = self.browser_picker.take().is_some();
                self.prefs.sc_browser = path;
                self.sc_sign_in = sc_auth::SignInState::Idle;
                self.save();
                let focus = if was_open {
                    operation::focus(iced::widget::Id::new(browser::CHOOSE_ID))
                } else { Task::none() };
                return if self.prefs.sc_browser.is_none() {
                    Task::batch([focus, Self::soundcloud_default_browser_task()])
                } else { focus };
            }
            Message::ToggleSoundCloudOptions => {
                self.sc_options_open = !self.sc_options_open;
                if self.sc_options_open && self.prefs.sc_browser.is_none() {
                    return Self::soundcloud_default_browser_task();
                }
            }
            Message::SoundCloudTokenInput(field) => {
                if self.can_enter_sc_session() {
                    self.sc_sign_in = sc_auth::SignInState::Idle;
                    self.sc_draft.edit(field);
                }
            }
            Message::SaveSoundCloudToken => {
                if self.can_enter_sc_session() && !self.sc_draft.access.trim().is_empty() {
                    return self.check_sc_token_task(sc_auth::Login::Manual(self.sc_draft.clone()));
                }
            }
            Message::ClearSoundCloudToken => {
                if self.sc_sign_in.busy() { return Task::none(); }
                if let Err(error) = sc_auth::clear() {
                    self.show_toast(ui::ToastKind::Error, error);
                    return Task::none();
                }
                clear_service_token("sc_token.txt");
                self.sc_draft = sc_auth::Draft::default();
                self.sc_connected = false;
                self.sc_refreshing = false;
                self.sc_recheck_at = None;
                self.sc_sign_in = sc_auth::SignInState::Idle;
                self.sc_username = None;
                self.reset_sc_likes();
                return self.update(Message::SoundCloudEnabled(false));
            }
            Message::SoundCloudVerifying => {
                if self.sc_sign_in == sc_auth::SignInState::WaitingForBrowser {
                    self.sc_sign_in = sc_auth::SignInState::Verifying;
                }
            }
            Message::SoundCloudTokenChecked(res, save_on_ok) => {
                if self.sc_browser_attempt.take().is_some_and(|attempt| attempt.cancelled()) {
                    self.sc_sign_in = sc_auth::SignInState::Failed(sc_auth::SignInIssue::Closed);
                    if self.page == Page::Settings && self.prefs.soundcloud_enabled {
                        return operation::focus(iced::widget::Id::new(browser::SIGN_IN_ID));
                    }
                    return Task::none();
                }
                self.sc_sign_in = sc_auth::SignInState::Idle;
                let issue = res.as_ref().err().copied().unwrap_or(sc_auth::SignInIssue::Verification);
                let retry = res.is_err() && issue == sc_auth::SignInIssue::Verification
                    && !sc_auth::needs_login() && sc_auth::token().is_some()
                    && !self.sc_connected;
                self.sc_recheck_at = if retry {
                    Some(Instant::now() + Duration::from_secs(60))
                } else { None };
                if sc_auth::needs_login() && !save_on_ok {
                    self.reset_sc_likes();
                }
                if let Ok(status) = res {
                    if status.connected {
                        self.sc_draft = sc_auth::Draft::default();
                        self.sc_connected = true;
                        self.sc_username = status.username;
                        self.sc_options_open = false;
                        if save_on_ok { self.reset_sc_likes(); }
                        let cache = if save_on_ok || (!self.sc_cache_loading && !self.sc_likes.loaded) {
                            self.read_sc_cache(status.account_id.as_deref())
                        } else { Task::none() };
                        if save_on_ok {
                            self.show_toast(ui::ToastKind::Success, tr(self.prefs.appearance.language, "settings.sc_ok"));
                            if self.prefs.soundcloud_enabled {
                                return Task::batch([cache, self.update(Message::SoundCloudEnabled(true))]);
                            }
                            return cache;
                        }
                        self.sync_sc_likes_visibility();
                        return Task::batch([cache, self.refresh_sc_likes()]);
                    }
                }
                self.sc_sign_in = sc_auth::SignInState::Failed(issue);
                if save_on_ok || self.prefs.soundcloud_enabled {
                    let kind = if issue == sc_auth::SignInIssue::Closed { ui::ToastKind::Info } else { ui::ToastKind::Error };
                    self.show_toast(kind, tr(self.prefs.appearance.language, issue.key(retry)));
                }
            }
            Message::YandexTokenInput(val) => {
                self.yandex_token_input = val;
            }
            Message::SaveYandexToken | Message::ClearYandexToken => {
                if self.yandex_updating { return Task::none(); }
                let token = if matches!(msg, Message::SaveYandexToken) {
                    let token = self.yandex_token_input.trim();
                    if token.is_empty() { return Task::none(); }
                    token.to_owned()
                } else { String::new() };
                self.yandex_token_input.clear();
                self.yandex_updating = true;
                self.reset_yandex_likes();
                self.yandex_auth_revision = self.yandex_auth_revision.wrapping_add(1);
                let revision = self.yandex_auth_revision;
                return Task::perform(async move {
                    tokio::task::spawn_blocking(move || catalog::yandex_reload(token, CatalogCall::new()))
                        .await.map_err(|e| e.to_string()).and_then(|r| r)
                }, move |result| Message::YandexAccountUpdated(revision, result));
            }
            Message::YandexAccountUpdated(revision, result) => {
                if self.yandex_auth_revision != revision { return Task::none(); }
                self.yandex_updating = false;
                let Ok(status) = result else {
                    self.show_toast(ui::ToastKind::Error, match self.prefs.appearance.language {
                        Language::En => "Could not update the Yandex Music account",
                        Language::Ru => "Не удалось обновить подключение Яндекс Музыки",
                    });
                    return self.yandex_auth_status_task();
                };
                let previous = self.yandex_suggested_state();
                self.stop_yandex_stream();
                self.yandex_connected = status.connected;
                self.prefs.yandex_enabled = status.connected;
                self.set_yandex_likes_account(status.account_id.filter(|_| status.connected));
                self.sync_radio_sources();
                self.sync_sc_likes_visibility();
                self.save();
                return Task::batch([self.resync_yandex_suggested(previous), self.refresh_yandex_likes(false)]);
            }
            Message::YandexAuthStatusLoaded(revision, res) => {
                if revision != self.yandex_auth_revision { return Task::none(); }
                if let Ok(status) = res {
                    let previous = self.yandex_suggested_state();
                    self.yandex_connected = status.connected;
                    self.set_yandex_likes_account(status.account_id.filter(|_| status.connected));
                    if !status.connected {
                        self.stop_yandex_stream();
                        self.reset_yandex_likes();
                    }
                    return Task::batch([self.resync_yandex_suggested(previous), self.refresh_yandex_likes(false)]);
                }
            }
            Message::YandexLikesLoaded(revision, result) => return self.yandex_likes_loaded(revision, result),
            Message::YandexLikesCacheLoaded(revision, cache) => return self.yandex_likes_cache_loaded(revision, cache),
            Message::YandexLikesCacheWritten => {},
            Message::YandexTrackRated(revision, id, liked, row, result) =>
                return self.yandex_track_rated(revision, id, liked, row, result),
            Message::SyncFromElectron => {
                if !self.electron_syncing {
                    self.electron_syncing = true;
                    self.electron_sync_status = None;
                    return self.sync_from_electron_task(false);
                }
            }
            Message::ElectronSyncLoaded(generation, local_folder_revision, youtube_generation, startup, res) => {
                if generation != self.electron_sync_epoch.load(Ordering::Relaxed) {
                    return Task::none();
                }
                self.electron_syncing = false;
                match res {
                    Ok(data) => {
                        if self.prefs.privacy.mirror_likes && !self.skip_likes_import
                            && youtube_generation == self.yt_auth_epoch.load(Ordering::Relaxed) {
                            let imported = sc_likes::from_electron(data.soundcloud_likes);
                            if !imported.is_empty() {
                                if !self.sc_connected && (self.qa.is_none() || std::env::var_os("GOYMUSIC_QA_MIRROR_TEST").is_some()) {
                                    if let Some(root) = queue_root() {
                                        let rows = imported.clone();
                                        self.write_profile(profile_writer::Kind::ImportedSoundCloud, false,
                                            move || sc_likes::save_electron_snapshot(&root, &rows));
                                    }
                                }
                                self.sc_import = imported;
                                self.sync_sc_likes_visibility();
                            }
                        }
                        let now = now_secs();
                        let incoming_history: Vec<StoredHistoryEntry> = data
                            .history
                            .into_iter()
                            .filter(|h| self.prefs.privacy.accepts_import(h.played_at_secs, now))
                            .map(|h| StoredHistoryEntry {
                                info: h.info,
                                id: h.id,
                                title: h.title,
                                artist: h.artist,
                                artwork: h.artwork,
                                duration: h.duration,
                                played_at_secs: h.played_at_secs,
                                source: h.source,
                            })
                            .collect();
                        let (h_added, history_changed) = self.history_store.merge_entries(incoming_history);
                        if history_changed {
                            self.save_history(false);
                            self.discovery.update_materialized_history(|| project_history(&self.history_store));
                        }
                        let mut l_added = 0usize;
                        let import = self.prefs.privacy.mirror_likes && !self.skip_likes_import
                            && youtube_generation == self.yt_auth_epoch.load(Ordering::Relaxed);
                        if import {
                            let before = self.entity.youtube_liked_dates().len();
                            let mut rows = data.liked_tracks;
                            let mut ya_dates = HashMap::new();
                            for row in &rows {
                                if !row.youtube_liked {
                                    if let (Some(num), Some(ms)) = (
                                        yandex_collection::track_id(&row.id),
                                        row.liked_at_ms.filter(|&ms| ms > 0),
                                    ) {
                                        ya_dates.insert(format!("yandex:{num}"), ms);
                                    }
                                }
                            }
                            if !ya_dates.is_empty() {
                                self.merge_electron_yandex_like_dates(&ya_dates);
                            }
                            if self.liked_hydration.canonical_complete {
                                rows.retain(|row| self.liked_ids_cache.contains(&row.id));
                            }
                            self.entity.set_electron_youtube_likes(rows);
                            if self.entity.youtube_liked_dates().len() > before || self.liked_hydration.canonical.is_none() {
                                self.persist_imported_likes();
                            }
                        }
                        if history_changed || import {
                            self.fill_current_artist_durations();
                        }
                        for id in data.liked_ids.into_iter().filter(|_| import && !self.liked_hydration.has_authoritative_snapshot) {
                            if !sc_likes::is_track_id(&id) && self.liked_ids_cache.insert(id) {
                                l_added += 1;
                            }
                        }
                        if l_added > 0 {
                            self.liked_index
                                .hydrate_ids(self.liked_ids_cache.iter().cloned());
                            self.entity.sync_artist_likes(&self.liked_index);
                            if self.qa.is_none() && self.prefs.privacy.mirror_likes {
                                self.persist_liked_ids();
                            }
                        }
                        let scan = if local_folder_revision == self.local_folder_revision {
                            let folder = data.songs_path.map(PathBuf::from).filter(|source| {
                                source.is_absolute() && source.is_dir()
                                    && self.prefs.local_folder.as_deref()
                                        .is_none_or(|selected| local_library::same_folder(selected, source))
                            });
                            if let Some(folder) = folder {
                                self.local_electron_folder = Some(folder.clone());
                                if !data.local_track_metadata.is_empty() {
                                    self.local_track_metadata = Arc::new(data.local_track_metadata.into_iter()
                                        .filter_map(local_library::validate_imported_metadata)
                                        .map(|card| (card.id.clone(), card)).collect());
                                }
                                let folder = self.prefs.local_folder.clone().unwrap_or(folder);
                                match self.overrides.sync_electron_folder(&folder, data.local_overrides, self.qa.is_none()) {
                                    Ok(merged) if merged > 0 => self.revision += 1,
                                    Ok(_) => {}
                                    Err(error) => self.show_toast(ui::ToastKind::Error, error),
                                }
                                self.start_local_scan(Some(folder))
                            } else { Task::none() }
                        } else { Task::none() };
                        let previous = self.yandex_suggested_state();
                        let verify = if data.yandex_source && !self.yandex_connected && !self.yandex_updating && !startup {
                            self.yandex_auth_status_task()
                        } else { Task::none() };
                        if h_added > 0 || l_added > 0 {
                            self.revision += 1;
                        }
                        let msg = match self.prefs.appearance.language {
                            Language::Ru => format!(
                                "Синхронизировано: +{h_added} прослушиваний, +{l_added} лайков"
                            ),
                            Language::En => format!("Synced: +{h_added} plays, +{l_added} likes"),
                        };
                        self.electron_sync_status = Some(msg);
                        return Task::batch([scan, verify, self.fetch_pictures(), self.resync_yandex_suggested(previous)]);
                    }
                    Err(err) => {
                        self.electron_sync_status = Some(err);
                    }
                }
            }
            Message::ChooseLocalFolder => {
                return Task::perform(
                    async {
                        rfd::AsyncFileDialog::new()
                            .set_title("Choose music folder")
                            .pick_folder()
                            .await
                            .map(|h| h.path().to_owned())
                    },
                    Message::LocalFolderPicked,
                );
            }
            Message::ClearLocalFolder => {
                self.local_folder_revision = self.local_folder_revision.wrapping_add(1);
                self.prefs.local_folder = None;
                self.save();
                let default = local_library::default_songs_folder();
                self.overrides.set_songs_dir(default.clone());
                return self.start_local_scan(default);
            }
            Message::PickLocalOverride(track_id) => {
                self.close_context_menu();
                return Task::perform(
                    async move {
                        let picked = rfd::AsyncFileDialog::new()
                            .set_title("Link local audio file")
                            .add_filter("Audio", local_library::AUDIO_EXT)
                            .add_filter("All files", &["*"])
                            .pick_file()
                            .await
                            .map(|h| h.path().to_owned());
                        (track_id, picked)
                    },
                    |(id, path)| Message::OverridePicked(id, path),
                );
            }
            Message::RestoreOverrides => {
                if self.restoring_overrides || qa_driver::live_soundcloud() {
                    return Task::none();
                }
                let Some(folder) = self.discovery.local_folder.clone() else {
                    let message = match self.prefs.appearance.language {
                        Language::En => "Choose a songs folder first",
                        Language::Ru => "Сначала выберите папку с треками",
                    };
                    self.show_toast(ui::ToastKind::Error, message);
                    return Task::none();
                };
                let ids: Vec<_> = self.history_store.entries().iter().map(|track| track.id.clone())
                    .chain(self.queue.iter().map(|(_, track)| track.id.clone()))
                    .chain(self.liked_ids_cache.iter().cloned())
                    .collect();
                self.restoring_overrides = true;
                let source = folder.clone();
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || overrides::OverrideRecovery::scan(&source, &ids))
                            .await.map_err(|error| error.to_string())
                            .and_then(|result| result)
                    },
                    move |result| Message::OverridesScanned(folder.clone(), result),
                );
            }
            Message::OverridesScanned(folder, result) => {
                self.restoring_overrides = false;
                if self.discovery.local_folder.as_ref() != Some(&folder) {
                    let message = match self.prefs.appearance.language {
                        Language::En => "Songs folder changed. Run restore again.",
                        Language::Ru => "Папка с треками изменилась. Запустите восстановление снова.",
                    };
                    self.show_toast(ui::ToastKind::Error, message);
                    return Task::none();
                }
                match result.and_then(|recovery| self.overrides.restore_bindings(recovery)) {
                    Ok(count) => {
                        self.revision += 1;
                        let label = match (self.prefs.appearance.language, count) {
                            (Language::En, 0) => "No new local overrides found".to_owned(),
                            (Language::Ru, 0) => "Новых локальных замен не найдено".to_owned(),
                            (Language::En, n) => format!("Local overrides restored: {n}"),
                            (Language::Ru, n) => format!("Восстановлено локальных замен: {n}"),
                        };
                        self.show_toast(ui::ToastKind::Success, label);
                    }
                    Err(error) => self.show_toast(ui::ToastKind::Error, error),
                }
            }
            Message::ResetOverrides => {
                if self.restoring_overrides || qa_driver::live_soundcloud() {
                    return Task::none();
                }
                match self.overrides.reset_bindings() {
                    Ok(()) => {
                        self.revision += 1;
                        let label = match self.prefs.appearance.language {
                            Language::En => "Local overrides reset",
                            Language::Ru => "Локальные замены сброшены",
                        };
                        self.show_toast(ui::ToastKind::Success, label);
                    }
                    Err(error) => self.show_toast(ui::ToastKind::Error, error),
                }
            }
            Message::Material(material) => {
                self.prefs.appearance.window_material = material;
                #[cfg(windows)]
                let _ = windows::apply_material(self.native_hwnd, material);
                self.save();
            }
            Message::SidebarButtons(style) => {
                self.prefs.appearance.sidebar_buttons = style;
                self.save();
            }
            Message::SidebarWidth(style) => {
                self.prefs.appearance.sidebar_width = style;
                self.save();
            }
            Message::Scale(scale) => {
                let previous = self.prefs.appearance.interface_scale.factor();
                let next = scale.factor();
                self.width = self.width * previous / next;
                self.height = self.height * previous / next;
                self.prefs.appearance.interface_scale = scale;
                #[cfg(windows)]
                windows::set_pan_window(self.native_hwnd, scale.factor());
                self.save();
                return self.fetch_pictures();
            }
            Message::ToggleSidebar => {
                self.sidebar_collapsed = !self.sidebar_collapsed;
                self.prefs.sidebar_collapsed = self.sidebar_collapsed;
                self.save();
            }
            Message::Minimize => {
                #[cfg(windows)]
                self.capture_window();
                return self
                    .window_id
                    .map_or_else(Task::none, |id| window::minimize(id, true));
            }
            Message::ToggleMaximize => {
                #[cfg(windows)]
                self.capture_window();
                return self.window_id.map_or_else(Task::none, |id| {
                    window::toggle_maximize(id)
                        .chain(window::is_maximized(id).map(Message::Maximized))
                });
            }
            Message::Maximized(value) => {
                self.maximized = value;
                self.prefs.window.maximized = value;
            }
            Message::CloseWindow => {
                self.cancel_curated_mix();
                self.sc_draft = sc_auth::Draft::default();
                #[cfg(windows)]
                if windows::should_hide_on_close(
                    self.prefs.close_to_tray,
                    self.quit_on_close,
                    self.force_quit,
                ) && self.tray.as_ref().is_some_and(TrayController::is_available)
                    && self.native_hwnd != 0
                {
                    self.save();
                    self.hidden_to_tray = true;
                    self.sync_visibility();
                    if let Some(id) = self.window_id {
                        return window::set_mode(id, window::Mode::Hidden);
                    }
                    windows::hide_to_tray(self.native_hwnd);
                    return Task::none();
                }
                self.force_quit = true;
                self.shutdown_cleanup();
                return iced::exit();
            }
            Message::CheckRelease => {
                use release_check::State;
                if self.update_job.is_some() || self.release == State::Checking || !release_check::supported() {
                    return Task::none();
                }
                self.release = State::Checking;
                return Task::perform(async {
                    tokio::task::spawn_blocking(release_check::check).await.unwrap_or(Err(()))
                }, Message::ManualReleaseChecked);
            }
            Message::ManualReleaseChecked(result) => {
                use release_check::State;
                if self.release != State::Checking || self.update_job.is_some() { return Task::none(); }
                self.release = match result {
                    Ok(Some(version)) => State::Available(version),
                    Ok(None) => State::Current,
                    Err(()) => State::Failed,
                };
            }
            Message::InstallRelease => {
                use release_check::{Job, State};
                if self.update_job.is_some() || !release_check::supported() { return Task::none(); }
                let State::Available(target) = &self.release else { return Task::none(); };
                self.update_job = queue_root().and_then(|root| Job::start_install(&root, target).ok());
                self.release = if self.update_job.is_some() { State::Downloading(0) } else { State::Failed };
            }
            Message::UpdateProgress => {
                use release_check::State;
                let Some(state) = self.update_job.as_mut().and_then(release_check::Job::poll) else {
                    return Task::none();
                };
                self.release = state;
                if self.release == State::Installing {
                    let job = self.update_job.take().unwrap();
                    self.save_profile();
                    if job.confirm().is_err() {
                        self.profile_shutdown_saved = false;
                        self.release = State::Failed;
                        return Task::none();
                    }
                    self.force_quit = true;
                    self.shutdown_cleanup();
                    return iced::exit();
                }
                if !matches!(self.release, State::Downloading(_)) {
                    if let Some(job) = self.update_job.take() { job.cancel(); }
                }
            }
            Message::ReleaseChecked(latest) => {
                if self.release != release_check::State::Idle { return Task::none(); }
                if let Some(version) = latest {
                    self.release = release_check::State::Available(version.clone());
                    let message = match self.prefs.appearance.language {
                        Language::Ru => format!("Доступна версия {version}. Откройте настройки, раздел «Система», чтобы обновить плеер."),
                        Language::En => format!("Version {version} is available. Open Settings > System to update."),
                    };
                    self.show_toast(ui::ToastKind::Info, message);
                    self.toast_until = Some(Instant::now() + Duration::from_secs(10));
                }
            }
            Message::ReturnToElectron => {
                if self.update_job.is_some() { return Task::none(); }
                match electron_handoff::launch() {
                    Ok(_) => {
                        self.force_quit = true;
                        self.shutdown_cleanup();
                        return iced::exit();
                    }
                    Err(_) => self.show_toast(ui::ToastKind::Error,
                        i18n::tr(self.prefs.appearance.language, "settings.return_to_electron_failed")),
                }
            }
            Message::TrayAction(action) => {
                return self.handle_tray_action(action);
            }
            Message::AnimTick(now) => {
                self.queue_hover.advance(now, self.motion);
                self.track_hover.advance(now, self.motion);
                let dt_s = if let Some(last) = self.last_anim_tick.replace(Some(now)) {
                    let dt = now.saturating_duration_since(last).as_secs_f32();
                    if self.qa.is_some() {
                        if self.frame_times_ms.len() >= 256 {
                            self.frame_times_ms.pop_front();
                        }
                        self.frame_times_ms.push_back(dt * 1000.0);
                    }
                    dt.clamp(0.001, 0.05)
                } else {
                    1.0 / 120.0
                };
                self.anim_phase = (self.anim_phase + dt_s / 0.8) % 1.0;
                if self.motion {
                    self.rating_spinner_phase = (self.rating_spinner_phase + dt_s / 0.8) % 1.0;
                }
                self.sidebar_overlay_anim = (self.sidebar_overlay_anim + dt_s / 0.2).min(1.0);

                let speed_s = (self.prefs.appearance.transition_speed.millis().max(60) as f32) / 1000.0;

                if self.album_reveal.is_some_and(|(route, start)| !self.motion || self.page != Page::Entity
                    || self.entity.route() != Some(route) || now.saturating_duration_since(start).as_secs_f32() >= speed_s)
                {
                    self.album_reveal = None;
                }
                let panel_duration = if self.motion { 0.3 } else { 0.0 };
                self.sidebar_motion.step(now, self.target_sidebar_width(), panel_duration);
                self.sidebar_anim_width = self.sidebar_motion.value;

                if !self.ambient_waiting && self.ambient_fade < 1.0 {
                    self.ambient_fade = if self.motion { (self.ambient_fade + dt_s / 0.45).min(1.0) } else { 1.0 };
                    if self.ambient_fade >= 1.0 {
                        self.ambient_prev = None;
                    }
                }

                let linear_step = if self.motion { dt_s / speed_s } else { 1.0 };
                let mut sheet_focus = None;
                let mut restore_back_scroll = false;
                if let Some(slide) = &mut self.route_slide {
                    let distance = (f32::from(slide.back) - slide.edge_from).abs().max(0.0001);
                    slide.progress = now.saturating_duration_since(slide.started).as_secs_f32() / (speed_s * distance);
                    if slide.progress >= 1.0 || !self.motion {
                        if slide.back {
                            sheet_focus = slide.artist_sheet.and_then(entity_view::focus_button::opener_id);
                            restore_back_scroll = self.entity.protects_scroll_on_back();
                        }
                        self.route_slide = None;
                        self.entity.finish_slide();
                        self.outgoing_search = None;
                    }
                }
                self.right_motion.step(now, f32::from(self.right_panel_visible), panel_duration);
                self.right_panel_anim = self.right_motion.value;
                if self.eq_open && self.eq_anim < 1.0 {
                    self.eq_anim = if self.motion { (self.eq_anim + dt_s / 0.25).min(1.0) } else { 1.0 };
                }
                if self.cover_viewer.is_some() && self.cover_viewer_anim < 1.0 {
                    self.cover_viewer_anim = (self.cover_viewer_anim + linear_step).min(1.0);
                }
                if self.context_menu.is_some() {
                    self.context_menu_anim = ui::context_menu_progress(self.context_menu_anim, true, dt_s, 0.1);
                    let expanded = self.context_menu_playlists_open;
                    let duration = if expanded { 0.15 } else { 0.2 };
                    self.context_submenu_anim =
                        ui::context_menu_progress(self.context_submenu_anim, expanded, dt_s, duration);
                }
                if self.toast.is_some() && self.toast_anim < 1.0 {
                    self.toast_anim = (self.toast_anim + linear_step).min(1.0);
                }
                let home_toggle_target = if self.home.source == HomeSource::Yandex { 1.0 } else { 0.0 };
                let hdiff = home_toggle_target - self.home.source_toggle_t;
                self.home.source_toggle_t = if hdiff.abs() <= 0.002 {
                    home_toggle_target
                } else {
                    let alpha = 1.0 - (-dt_s / 0.055).exp();
                    self.home.source_toggle_t + hdiff * alpha
                };
                let rel_toggle_target = if self.discovery.releases_source == HomeSource::Yandex { 1.0 } else { 0.0 };
                let rldiff = rel_toggle_target - self.discovery.releases_toggle_t;
                self.discovery.releases_toggle_t = if rldiff.abs() <= 0.002 {
                    rel_toggle_target
                } else {
                    let alpha = 1.0 - (-dt_s / 0.055).exp();
                    self.discovery.releases_toggle_t + rldiff * alpha
                };

                let mut shelf_tasks = Vec::new();
                if restore_back_scroll {
                    shelf_tasks.push(self.restore_entity_scroll());
                }
                if let Some(id) = sheet_focus {
                    shelf_tasks.push(operation::focus(id));
                }
                if !self.right_panel_visible || self.right_panel != RightPanel::Queue {
                    self.queue_scroll.cancel();
                } else if let Some(y) = self.queue_scroll.advance(now) {
                    shelf_tasks.push(operation::scroll_to(
                        ui::list_id(List::Queue),
                        operation::AbsoluteOffset { x: 0.0, y },
                    ));
                }
                if !self.shelf_glides.is_empty() {
                    let alpha = home_view::shelf_glide_alpha(dt_s);
                    let mut done = Vec::new();
                    for (&section, remaining) in &mut self.shelf_glides {
                        let step = if remaining.abs() <= 1.0 {
                            let s = *remaining;
                            *remaining = 0.0;
                            done.push(section);
                            s
                        } else {
                            let s = *remaining * alpha;
                            *remaining -= s;
                            s
                        };
                        if step.abs() > 0.1 {
                            shelf_tasks.push(operation::scroll_by(
                                home_view::shelf_id(section),
                                operation::AbsoluteOffset { x: step, y: 0.0 },
                            ));
                        }
                    }
                    for section in done {
                        self.shelf_glides.remove(&section);
                    }
                }

                if self.page == Page::Entity {
                    for (id, x) in self.entity.advance_artist_carousels(dt_s).into_iter().flatten() {
                        shelf_tasks.push(operation::scroll_to(id, operation::AbsoluteOffset { x, y: 0.0 }));
                    }
                }
                if !shelf_tasks.is_empty() {
                    return Task::batch(shelf_tasks);
                }
            }
            Message::Drag => {
                let now = Instant::now();
                let (x, y) = last_cursor_pos(self.width, self.height);
                let position = Point::new(x, y);
                let scale = self.prefs.appearance.interface_scale.factor();
                #[cfg(windows)]
                let (timeout, tolerance) = windows::title_double_click_metrics(self.native_hwnd, scale);
                #[cfg(not(windows))]
                let (timeout, tolerance) = (Duration::from_millis(350), Size::new(4.0 / scale, 4.0 / scale));
                if self.last_title_click.is_some_and(|(previous, origin)| {
                    title_double_click(now.duration_since(previous), origin, position, timeout, tolerance)
                }) {
                    self.last_title_click = None;
                    return self.update(Message::ToggleMaximize);
                }
                self.last_title_click = Some((now, position));
                return self.window_id.map_or_else(Task::none, window::drag);
            }
            Message::DragResize(direction) => {
                return if self.maximized || self.minimized {
                    Task::none()
                } else {
                    self.window_id
                        .map_or_else(Task::none, |id| window::drag_resize(id, direction))
                };
            }
            Message::NyanFrame(generation, frame) => {
                if self.animating() && generation == self.generation
                    && frame.is_none_or(|frame| frame == self.frame)
                {
                    self.frame = self.frames.next_frame(self.frame);
                }
            }
            Message::Scroll(list, start, relative) => {
                if list == List::Results && (self.search.scroll - relative).abs() > 0.005 {
                    self.search.scroll = relative;
                }
                if self.offsets[list as usize] == start {
                    return Task::none();
                }
                if list != List::Queue {
                    self.cache.allow_cooled_retries(Instant::now());
                }
                self.last_scroll_at = Instant::now();
                self.offsets[list as usize] = start;
                return self.fetch_pictures();
            }
            Message::Resize(id, size) => {
                self.width = size.width;
                self.height = size.height;
                self.discovery.library_resized();
                #[cfg(windows)]
                self.capture_window();
                #[cfg(not(windows))]
                if !self.maximized {
                    self.prefs.window.set_viewport(
                        size.width,
                        size.height,
                        self.prefs.appearance.interface_scale.factor(),
                    );
                }
                return Task::batch([
                    self.fetch_pictures(),
                    self.more_library(false),
                    minimized(id),
                    window::is_maximized(id).map(Message::Maximized),
                ]);
            }
            Message::Moved(_id, _position) => {
                self.last_title_click = None;
                #[cfg(windows)]
                self.capture_window();
                #[cfg(not(windows))]
                if !self.maximized && !self.minimized {
                    self.prefs.window.x = Some(_position.x);
                    self.prefs.window.y = Some(_position.y);
                }
            }
            Message::Rescaled(id) => {
                self.last_title_click = None;
                #[cfg(windows)]
                windows::apply_app_icons(self.native_hwnd);
                return window::size(id).map(move |size| Message::Resize(id, size));
            }
            Message::Focus(id, focused) => {
                if self.focused != focused {
                    self.focused = focused;
                }
                if focused && self.hidden_to_tray {
                    self.hidden_to_tray = false;
                    self.sync_visibility();
                }
                if !focused {
                    self.last_title_click = None;
                    self.queue_hover = ui::QueueHover::default();
                    self.track_hover.set(None, Instant::now(), false);
                    self.preview = None;
                    self.seek_hover = None;
                    self.close_context_menu();
                    self.search_focused = false;
                }
                return if focused {
                    Task::batch([
                        minimized(id), self.update(Message::CheckSoundCloudSession(false)),
                        self.refresh_override_badges(true),
                    ])
                } else { minimized(id) };
            }
            Message::Minimized(value) => {
                if self.minimized != value {
                    self.minimized = value;
                    self.reset_spectrum();
                    self.sync_visibility();
                }
            }
            Message::KeyboardShortcut(action) => {
                if self.background_shortcuts_enabled() {
                    return self.handle_message(*action);
                }
            }
            Message::FocusSettingsPicker(id) => return operation::focus(id),
            Message::RevealSettingsPicker(y) => {
                if self.page == Page::Settings && self.background_shortcuts_enabled() {
                    return operation::scroll_by(
                        ui::settings_scroll_id(),
                        operation::AbsoluteOffset { x: 0.0, y },
                    );
                }
            }
            Message::RevealSidebar(y) => {
                if self.height <= 620.0 && self.sidebar_keys_enabled() {
                    return operation::scroll_by(
                        ui::sidebar_navigation_id(),
                        operation::AbsoluteOffset { x: 0.0, y },
                    );
                }
            }
            Message::Tab(back) => {
                if self.page == Page::MyWave && self.discovery.wave_curate_open {
                    return self.move_curate_focus(back);
                }
                if self.browser_picker.is_some() { return self.focus_browser(!back, true); }
                if self.route_slide.is_some_and(RouteSlide::closing_artist_sheet) { return Task::none(); }
                if self.user_menu_open && self.context_menu.is_none() && self.settings_confirm.is_none() {
                    return operation::is_focused(iced::widget::Id::new("sidebar-settings"))
                        .then(move |settings| operation::focus(iced::widget::Id::new(
                            if settings { "sidebar-auth" } else { "sidebar-settings" },
                        )));
                }
                if !self.background_shortcuts_enabled() {
                    return Task::none();
                }
                let step = if back {
                    operation::focus_previous()
                } else {
                    operation::focus_next()
                };
                return step.chain(operation::is_focused(ui::search_id()).map(Message::TitleSearchFocusChanged));
            }
            Message::ArtistFocusPointer => self.artist_keyboard_focus_visible = false,
            Message::Dismiss => self.notice = None,
            Message::Opened(id) => {
                self.window_id = Some(id);
                #[cfg(windows)]
                let native = media::handle(id);
                #[cfg(not(windows))]
                let native = Task::none();
                #[cfg(windows)]
                let maximized = Task::none();
                #[cfg(not(windows))]
                let maximized = window::is_maximized(id).map(Message::Maximized);
                return Task::batch([native, minimized(id), maximized]);
            }
            #[cfg(windows)]
            Message::Hwnd(hwnd) => {
                self.native_hwnd = hwnd;
                windows::set_pan_window(hwnd, self.prefs.appearance.interface_scale.factor());
                let qa = self.qa.is_some();
                if qa {
                    qa_driver::retain_test_pointer(hwnd);
                }
                windows::initialize(hwnd, self.prefs.appearance.window_material, self.prefs.window,
                    qa_window_position().is_some(), qa);
                windows::apply_app_icons(hwnd);
                if release_check::restarted() || std::env::args_os().any(|arg| arg == "--from-electron") {
                    if let Some(root) = queue_root() {
                        self.handoff_window_registered = windows::register_handoff_window(hwnd, &root);
                    }
                }
                #[cfg(feature = "standalone")]
                release_check::window_ready();
                electron_handoff::notify_ready();
                let geometry = self.window_id.map_or_else(Task::none, |id| {
                    // После размещения через Win32 обновляем и флаг VISIBLE у winit.
                    // Иначе следующая смена размеров снова скрывает уже показанное окно.
                    window::set_mode(id, window::Mode::Windowed)
                        .chain(window::size(id).map(move |size| Message::Resize(id, size)))
                });
                let geometry = if release_check::supported() && self.qa.is_none()
                    && std::env::var_os("GOYMUSIC_ISOLATED_CHECK").is_none()
                {
                    let check = Task::perform(async {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        tokio::task::spawn_blocking(release_check::available).await.ok().flatten()
                    }, Message::ReleaseChecked);
                    Task::batch([geometry, check])
                } else { geometry };
                match media::Session::attach(hwnd) {
                    Ok((session, events)) => {
                        self.media = Some(session);
                        self.sync_media(true);
                        return Task::batch([events, geometry]);
                    }
                    Err(e) => self.notice = Some(format!("System media controls unavailable: {e}")),
                }
                return geometry;
            }
            _ => {}
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        let events = event::listen_with(|e, status, id| match e {
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let bits = (position.x.to_bits() as u64) | ((position.y.to_bits() as u64) << 32);
                LAST_CURSOR_BITS.store(bits, Ordering::Relaxed);
                None
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                Some(Message::TitleSearchPointer)
            }
            Event::Mouse(mouse::Event::ButtonPressed(_))
            | Event::Touch(iced::touch::Event::FingerPressed { .. }) => Some(Message::ArtistFocusPointer),
            Event::Window(window::Event::Focused) => Some(Message::Focus(id, true)),
            Event::Window(window::Event::Unfocused) => Some(Message::Focus(id, false)),
            Event::Window(window::Event::Resized(size)) => Some(Message::Resize(id, size)),
            Event::Window(window::Event::Moved(position)) => Some(Message::Moved(id, position)),
            Event::Window(window::Event::Rescaled(_)) => Some(Message::Rescaled(id)),
            Event::Window(window::Event::FileDropped(path)) => Some(Message::Files(vec![path])),
            Event::Window(window::Event::Opened { .. }) => Some(Message::Opened(id)),
            Event::Window(window::Event::CloseRequested) => Some(Message::CloseWindow),
            Event::Keyboard(keyboard::Event::KeyPressed { key, physical_key, modifiers, repeat, .. }) => {
                use keyboard::{key::{Code, Named as N, Physical}, Key, Modifiers};
                if !repeat && modifiers == (Modifiers::CTRL | Modifiers::SHIFT)
                    && (matches!(physical_key, Physical::Code(Code::KeyR))
                        || matches!(key.as_ref(), Key::Character("r" | "R")))
                {
                    return Some(Message::KeyboardShortcut(Box::new(Message::HardReload)));
                }
                let shortcut = |action| Some(Message::KeyboardShortcut(Box::new(action)));
                let plain_playback_key =
                    !modifiers.intersects(Modifiers::CTRL | Modifiers::ALT | Modifiers::LOGO);
                match key.as_ref() {
                    Key::Character("o") if modifiers.command() && status != event::Status::Captured => shortcut(Message::Pick),
                    Key::Character("f") if modifiers.command() && status != event::Status::Captured => shortcut(Message::FocusSearch),
                    Key::Named(N::Tab) if status != event::Status::Captured => Some(Message::Tab(modifiers.shift())),
                    Key::Named(N::MediaPlayPause) => Some(Message::Toggle),
                    Key::Named(N::MediaPlay) => Some(Message::SetPlaying(true)),
                    Key::Named(N::MediaPause) => Some(Message::SetPlaying(false)),
                    Key::Named(N::MediaStop) => Some(Message::Stop),
                    Key::Named(N::MediaTrackNext) => Some(Message::Next),
                    Key::Named(N::MediaTrackPrevious) => Some(Message::Previous),
                    Key::Named(N::Escape) if repeat => None,
                    Key::Named(N::Escape) => Some(Message::EscapeOverlay {
                        captured: status == event::Status::Captured,
                    }),
                    Key::Named(N::ArrowUp | N::ArrowDown) if plain_playback_key => Some(Message::TitleSearchArrow {
                        down: matches!(key.as_ref(), Key::Named(N::ArrowDown)),
                        captured: status == event::Status::Captured,
                    }),
                    _ if status == event::Status::Captured => None,
                    Key::Named(N::Space) if !repeat && modifiers.is_empty() => shortcut(Message::Toggle),
                    Key::Named(N::ArrowRight) if plain_playback_key => shortcut(Message::SeekBy(5.0)),
                    Key::Named(N::ArrowLeft) if plain_playback_key => shortcut(Message::SeekBy(-5.0)),
                    Key::Character("m") if plain_playback_key => shortcut(Message::Mute),
                    Key::Named(N::F5) => shortcut(Message::RefreshPage),
                    _ => None,
                }
            }
            _ => None,
        });
        let animation = self.animating().then(|| self.frames.cadence(self.frame)).flatten()
            .map(|(delay, frame)| {
                iced::time::every(delay).with((self.generation, frame))
                    .map(|((generation, frame), _)| Message::NyanFrame(generation, frame))
            });
        let spectrum_tick = ((self.eq_open || self.page == Page::Equalizer)
            && self.phase == Phase::Playing && !self.minimized && !self.hidden_to_tray)
            .then(|| iced::time::every(transport::SPECTRUM_INTERVAL).map(|_| Message::SpectrumTick));
        let smooth = self.needs_smooth_animation();
        let anim_tick = if smooth {
            Some(window::frames().map(Message::AnimTick))
        } else {
            // Пауза без подписки на кадры не является задержкой при отрисовке.
            self.last_anim_tick.set(None);
            None
        };
        let tray_sub = self
            .tray
            .as_ref()
            .map(|tray| tray.subscription().map(Message::TrayAction));
        let toast_expiry = self.toast_until.map(|deadline|
            iced::time::every(TOAST_LIFETIME).with(deadline)
                .map(|(deadline, _)| Message::ExpireToast(deadline))
        );
        let qa_poll = self
            .qa
            .as_ref()
            .is_some_and(|qa| !qa.is_finished() && !self.qa_waiting_for_sc())
            .then(|| iced::time::every(Duration::from_millis(80)).map(|_| Message::QaTick));
        let sc_timer = (self.sc_connected || self.sc_recheck_at.is_some()).then(||
            iced::time::every(Duration::from_secs(15)).map(|_| Message::CheckSoundCloudSession(false))
        );
        let history = (self.qa.is_none() && self.prefs.privacy.cutoff(now_secs()).is_some()).then(||
            iced::time::every(Duration::from_secs(4 * 3600)).map(|_| Message::HistoryCleanup)
        );
        #[cfg(windows)]
        let handoff_window_registered = self.handoff_window_registered;
        #[cfg(not(windows))]
        let handoff_window_registered = false;
        let handoff = (handoff_window_registered || self.pending_shared_track.is_some()).then(||
            iced::time::every(Duration::from_millis(250)).map(|_| Message::CheckHandoffLink));
        let update = self.update_job.as_ref().map(|_|
            iced::time::every(Duration::from_millis(200)).map(|_| Message::UpdateProgress));
        Subscription::batch(
            [Some(events), update, animation, anim_tick, spectrum_tick, tray_sub, toast_expiry, qa_poll, sc_timer, history, handoff]
                .into_iter()
                .flatten(),
        )
    }
}

fn legacy_home_role(title: &str) -> Option<&'static str> {
    let normalized = title.trim().to_lowercase().replace('\u{0451}', "\u{0435}");
    match normalized.as_str() {
        "listen again"
        | "слушать еще раз"
        | "послушать еще раз"
        | "послушайте еще раз" => Some("listen-again"),
        "quick picks"
        | "быстрый выбор"
        | "рекомендуем"
        | "миксы из треков" => Some("quick-picks"),
        _ => None,
    }
}

fn section_home_role(section: Option<&catalog::HomeSection>) -> Option<&'static str> {
    let section = section?;
    match section.home_role.as_deref() {
        Some("listen-again") => Some("listen-again"),
        Some("quick-picks") => Some("quick-picks"),
        _ => legacy_home_role(&section.title),
    }
}

fn normalize_listen_again(section: &mut catalog::HomeSection) {
    let Some(first_unpinned) = section.items.iter().position(|item| !item.is_pinned) else {
        return;
    };
    for item in section.items.iter_mut().skip(first_unpinned + 1) {
        item.is_pinned = false;
    }
}

fn center_artwork_retry_task(route: u64, at: Instant) -> Task<Message> {
    Task::perform(async move {
        tokio::time::sleep(at.saturating_duration_since(Instant::now())).await;
    }, move |_| Message::Home(home_view::Message::RetryArtwork { route, at }))
}

fn reset_entity_scroll(kind: entity_view::PageKind, route: Option<u64>) -> Task<Message> {
    route.map_or_else(Task::none, |route|
        operation::snap_to(entity_view::scroll_id(kind, route), operation::RelativeOffset::START))
}

fn home_shelf_identity(section: &catalog::HomeSection) -> (&str, &str, Option<&str>) {
    (&section.category, &section.title, section.items.first().map(|item| item.id.as_str()))
}

fn wave_provider(
    source: &'static str,
    seq: u64,
    request: impl FnOnce() -> Result<Vec<WaveStation>, String> + Send + 'static,
) -> Task<Message> {
    Task::perform(async move {
        tokio::task::spawn_blocking(request).await.unwrap_or_else(|_| Err("Could not load wave stations".into()))
    }, move |result| Message::WaveLoaded(seq, source, result))
}

#[derive(Clone, Debug)]
struct CollectionPinRequest {
    seq: u64,
    epoch: u64,
    id: String,
    alias: Option<String>,
    album: bool,
    title: String,
    pinned: bool,
}

#[derive(Default)]
struct CollectionPinReads(Vec<(CollectionPinRequest, CatalogCall)>);

impl CollectionPinReads {
    fn start(&mut self, next: &CollectionPinRequest) -> CatalogCall {
        self.0.retain(|(previous, call)| {
            let same = previous.epoch == next.epoch && previous.album == next.album
                && [Some(previous.id.as_str()), previous.alias.as_deref()].into_iter().flatten().any(|id|
                    entity_state::same_collection_pin_id(id, &next.id)
                        || next.alias.as_deref().is_some_and(|alias| entity_state::same_collection_pin_id(id, alias)));
            if same { call.cancel(); }
            !same
        });
        let call = CatalogCall::new();
        self.0.push((next.clone(), call.clone()));
        call
    }

    fn finish(&mut self, sequence: u64) -> bool {
        let Some(index) = self.0.iter().position(|(request, _)| request.seq == sequence) else { return false; };
        self.0.swap_remove(index);
        true
    }

    fn cancel_all(&mut self) {
        for (_, call) in self.0.drain(..) { call.cancel(); }
    }
}

#[test]
fn collection_feedback_reads_are_superseded_only_for_the_same_collection() {
    let mut reads = CollectionPinReads::default();
    let request = |seq, id: &str, alias: Option<&str>| CollectionPinRequest {
        seq, epoch: 7, id: id.into(), alias: alias.map(str::to_owned), album: true, title: "Fixture".into(), pinned: true,
    };
    reads.start(&request(1, "MPREfirst", Some("OLAKfirst")));
    reads.start(&request(2, "MPREsecond", Some("OLAKsecond")));
    assert!(reads.finish(1));
    reads.start(&request(3, "VLOLAKsecond", None));
    assert!(!reads.finish(2));
    assert!(reads.finish(3));
    assert!(!reads.finish(3));
    reads.start(&request(4, "MPREfirst", None));
    reads.cancel_all();
    assert!(!reads.finish(4));
}

fn collection_pin_action(pinned: bool) -> catalog::HomeFeedbackAction {
    if pinned { catalog::HomeFeedbackAction::Unpin } else { catalog::HomeFeedbackAction::Pin }
}

fn collection_pin_home_matches(item: &HomeItem, id: &str, alias: Option<&str>, album: bool) -> bool {
    if matches!(item.source.as_deref(), Some("soundcloud" | "yandex")) { return false; }
    let candidates = if album && matches!(item.item_type.as_str(), "album" | "ep" | "single") {
        [Some(item.id.as_str()), item.album_id.as_deref(), item.playlist_id.as_deref()]
    } else if !album && item.item_type == "playlist" {
        [Some(item.id.as_str()), item.playlist_id.as_deref(), None]
    } else { return false; };
    candidates.into_iter().flatten().any(|candidate| {
        entity_state::same_collection_pin_id(candidate, id)
            || alias.is_some_and(|alias| entity_state::same_collection_pin_id(candidate, alias))
    })
}

#[test]
fn collection_pin_home_matches_audio_alias_without_matching_unrelated_songs() {
    let mut item = HomeItem {
        id: "MPRElegacy".into(), item_type: "album".into(), display_type: None, title: "Fixture".into(),
        artists: vec![], artist_ids: vec![], thumb_url: None, album_id: None, playlist_id: Some("VLOLAKaudio".into()),
        year: None, description: None, is_pinned: true, duration: None, views: None, source: None,
    };
    assert!(collection_pin_home_matches(&item, "MPREnew", Some("OLAKaudio"), true));
    assert!(!collection_pin_home_matches(&item, "MPREnew", Some("OLAKother"), true));
    item.item_type = "song".into();
    assert!(!collection_pin_home_matches(&item, "MPREnew", Some("OLAKaudio"), true));
    item.item_type = "album".into();
    item.source = Some("yandex".into());
    assert!(!collection_pin_home_matches(&item, "MPREnew", Some("OLAKaudio"), true));
}

fn reset_youtube_home(home: &mut HomeState) -> bool {
    if home.source != HomeSource::YouTube {
        return false;
    }
    *home = HomeState {
        source: home.source,
        source_toggle_t: home.source_toggle_t,
        generation: home.generation.wrapping_add(1).max(1),
        data_generation: home.generation.wrapping_add(1).max(1),
        ..HomeState::default()
    };
    true
}

#[test]
fn youtube_home_reset_invalidates_responses_and_discards_account_content() {
    let mut home = HomeState {
        source: HomeSource::YouTube,
        source_toggle_t: 0.25,
        generation: 42,
        updating: true,
        ..HomeState::default()
    };
    home.page.continuation = Some("old-account".into());
    assert!(reset_youtube_home(&mut home));
    assert_ne!(home.generation, 42);
    assert_eq!(home.source_toggle_t, 0.25);
    assert!(!home.updating);
    assert!(home.page.continuation.is_none());
}

#[test]
fn youtube_home_reset_preserves_active_yandex_request() {
    let mut home = HomeState {
        source: HomeSource::Yandex,
        generation: 42,
        loading: true,
        ..HomeState::default()
    };
    assert!(!reset_youtube_home(&mut home));
    assert_eq!(home.generation, 42);
    assert!(home.loading);
}

fn order_home_sections(sections: &mut Vec<catalog::HomeSection>) {
    if sections.is_empty() {
        return;
    }
    let mut listen_idx: Option<(usize, bool)> = None;
    let mut quick_idx: Option<(usize, bool)> = None;
    for (idx, section) in sections.iter().enumerate() {
        let explicit = section.home_role.as_deref();
        let role = match explicit {
            Some("listen-again") => Some(("listen-again", true)),
            Some("quick-picks") => Some(("quick-picks", true)),
            _ => legacy_home_role(&section.title).map(|r| (r, false)),
        };
        if let Some((r, is_explicit)) = role {
            let slot = if r == "listen-again" {
                &mut listen_idx
            } else {
                &mut quick_idx
            };
            if slot.is_none() || (is_explicit && !slot.unwrap().1) {
                *slot = Some((idx, is_explicit));
            }
        }
    }
    let listen = listen_idx.map(|(i, _)| i);
    let quick = quick_idx.map(|(i, _)| i);
    if let Some(i) = listen {
        normalize_listen_again(&mut sections[i]);
    }
    if listen.is_none() && quick.is_none() {
        return;
    }
    let taken = std::mem::take(sections);
    let mut listen_sec = None;
    let mut quick_sec = None;
    let mut rest = Vec::with_capacity(taken.len());
    for (i, sec) in taken.into_iter().enumerate() {
        if Some(i) == listen {
            listen_sec = Some(sec);
        } else if Some(i) == quick {
            quick_sec = Some(sec);
        } else {
            rest.push(sec);
        }
    }
    if let Some(sec) = listen_sec {
        sections.push(sec);
    }
    if let Some(sec) = quick_sec {
        sections.push(sec);
    }
    sections.extend(rest);
}

#[test]
fn order_home_sections_promotes_listen_again_and_quick_picks() {
    let mk = |title: &str, role: Option<&str>| catalog::HomeSection {
        title: title.into(),
        category: "card".into(),
        home_role: role.map(str::to_owned),
        items: Vec::new(),
        feedback: HashMap::new(),
    };
    let mut sections = vec![
        mk("Trending", None),
        mk("Quick picks", Some("quick-picks")),
        mk("Послушать еще раз", None),
        mk("Mixed for you", None),
    ];
    order_home_sections(&mut sections);
    let titles: Vec<&str> = sections.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(
        titles,
        vec!["Послушать еще раз", "Quick picks", "Trending", "Mixed for you"]
    );
}

static LAST_CURSOR_BITS: AtomicU64 = AtomicU64::new(0);

fn youtube_cover_fallback(track: &Track) -> bool {
    track.needs_catalog() && track.id.len() == 11
        && track.id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn track_artwork_url(track: &Track) -> Option<std::borrow::Cow<'_, str>> {
    track.artwork.as_deref().map(str::trim).filter(|url| !url.is_empty())
        .map(std::borrow::Cow::Borrowed)
        .or_else(|| youtube_cover_fallback(track).then(|| {
            std::borrow::Cow::Owned(format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", track.id))
        }))
}

#[cfg(test)]
#[test]
fn track_artwork_treats_blank_source_like_missing_metadata() {
    let mut track = Track::from_saved_catalog("https://soundcloud.com/fixture/track".into(), String::new(), String::new());
    track.artwork = Some(" ".into());
    assert!(track_artwork_url(&track).is_none());
    track.id = "abcdefghijk".into();
    assert_eq!(track_artwork_url(&track).as_deref(), Some("https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg"));
}

fn ambient_handoff<T>(
    previous: Option<T>, retained: Option<T>, animate: bool, awaiting_image: bool,
) -> (Option<T>, f32, bool) {
    let previous = if animate { previous.or(retained) } else { None };
    let fade = if previous.is_some() { 0.0 } else { 1.0 };
    let waiting = previous.is_some() && awaiting_image;
    (previous, fade, waiting)
}

fn ambient_failure<K: Copy + Eq>(past: Option<(K, u8)>, key: K) -> (K, u8) {
    let attempts = past.filter(|(failed, _)| *failed == key).map_or(0, |(_, attempts)| attempts);
    (key, (attempts + 1).min(2))
}

#[cfg(test)]
#[test]
fn ambient_retains_the_visible_cover_through_rapid_track_changes() {
    let (previous, fade, waiting) = ambient_handoff(Some("A"), None, true, true);
    assert_eq!((previous, fade, waiting), (Some("A"), 0.0, true));
    assert_eq!(ambient_handoff(None, previous, true, true), (Some("A"), 0.0, true));
    assert_eq!(ambient_handoff(None, previous, true, false), (Some("A"), 0.0, false));
    assert_eq!(ambient_handoff(None, previous, false, true), (None, 1.0, false));
}

#[cfg(test)]
#[test]
fn ambient_retries_once_per_source_and_size() {
    let failure = ambient_failure(None, (1, 96));
    assert_eq!(failure, ((1, 96), 1));
    let failure = ambient_failure(Some(failure), (1, 96));
    assert_eq!(failure, ((1, 96), 2));
    assert_eq!(ambient_failure(Some(failure), (1, 80)), ((1, 80), 1));
    assert_eq!(ambient_failure(Some(failure), (2, 96)), ((2, 96), 1));
}

fn qa_window_position() -> Option<Point> {
    let value = std::env::var("GOYMUSIC_QA_POSITION").ok()?;
    let (x, y) = value.split_once(',')?;
    let (x, y) = (x.trim().parse::<f32>().ok()?, y.trim().parse::<f32>().ok()?);
    (x.is_finite() && y.is_finite() && x.abs() <= 1_000_000.0 && y.abs() <= 1_000_000.0)
        .then_some(Point::new(x, y))
}

fn title_double_click(elapsed: Duration, origin: Point, position: Point, timeout: Duration, tolerance: Size) -> bool {
    elapsed < timeout
        && (origin.x - position.x).abs() <= tolerance.width
        && (origin.y - position.y).abs() <= tolerance.height
}

#[cfg(test)]
#[test]
fn title_double_click_requires_nearby_presses() {
    let origin = Point::new(20.0, 15.0);
    let quick = Duration::from_millis(250);
    let timeout = Duration::from_millis(500);
    let tolerance = Size::new(4.0, 2.0);
    assert!(title_double_click(quick, origin, Point::new(23.0, 17.0), timeout, tolerance));
    assert!(!title_double_click(quick, origin, Point::new(23.0, 18.0), timeout, tolerance));
    assert!(!title_double_click(quick, origin, Point::new(320.0, 15.0), timeout, tolerance));
    assert!(!title_double_click(timeout, origin, origin, timeout, tolerance));
}

fn last_cursor_pos(fallback_w: f32, fallback_h: f32) -> (f32, f32) {
    let bits = LAST_CURSOR_BITS.load(Ordering::Relaxed);
    if bits == 0 {
        return ((fallback_w * 0.5).max(16.0), (fallback_h * 0.4).max(40.0));
    }
    let x = f32::from_bits(bits as u32);
    let y = f32::from_bits((bits >> 32) as u32);
    if x.is_finite() && y.is_finite() {
        (x, y)
    } else {
        ((fallback_w * 0.5).max(16.0), (fallback_h * 0.4).max(40.0))
    }
}

fn liked_cache_path() -> Option<PathBuf> {
    preferences::equalizer_path()
        .and_then(|p| p.parent().map(|dir| dir.join("liked_cache.json")))
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum CachedLikes {
    Ids(Vec<String>),
    LocalOnly { ids: Vec<String> },
}

fn load_liked_cache() -> (HashSet<String>, bool) {
    // Ошибка чтения не должна разрешать повторный импорт после очистки.
    liked_cache_path().and_then(|path| library_db::load_ids(path.parent()?).ok())
        .unwrap_or_else(|| (HashSet::new(), true))
}

fn save_liked_cache(ids: &HashSet<String>, skip_import: bool) -> bool {
    liked_cache_path().and_then(|path| library_db::save_ids(path.parent()?, ids, skip_import).ok()).is_some()
}

fn service_token_path(name: &str) -> Option<PathBuf> {
    preferences::equalizer_path().and_then(|p| p.parent().map(|dir| dir.join(name)))
}

// При обновлении сессии чтение может ждать записи на диск. Вызывать в рабочем потоке.
fn soundcloud_request_token(connected: bool) -> Option<String> {
    connected.then(|| load_service_token("sc_token.txt")).flatten()
}

fn load_service_token(name: &str) -> Option<String> {
    if name == "sc_token.txt" {
        if let Some(token) = sc_auth::token() { return Some(token); }
    }
    let path = service_token_path(name)?;
    let text = std::fs::read_to_string(path).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn clear_service_token(name: &str) {
    if let Some(path) = service_token_path(name) {
        let _ = std::fs::remove_file(path);
    }
}

fn copy_to_clipboard(text: &str) -> bool {
    #[cfg(windows)]
    {
        use std::io::Write;
        use std::os::windows::process::CommandExt;
        if let Ok(mut child) = std::process::Command::new("clip")
            .creation_flags(0x0800_0000)
            .stdin(std::process::Stdio::piped())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            return child.wait().is_ok_and(|s| s.success());
        }
        false
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        false
    }
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

fn format_day_header(secs: u64) -> String {
    const WEEKDAYS: [&str; 7] = ["THU", "FRI", "SAT", "SUN", "MON", "TUE", "WED"];
    const MONTHS: [&str; 12] = [
        "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
    ];
    let days = (secs / SECONDS_PER_DAY) as i64;
    let wd = WEEKDAYS[days.rem_euclid(7) as usize];
    let (_, month, day) = civil_from_days(days);
    let mon = MONTHS[(month.saturating_sub(1) as usize).min(11)];
    format!("{wd}, {mon} {day}")
}

fn format_duration_clock(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn format_hhmm(secs: u64) -> String {
    let sod = secs % SECONDS_PER_DAY;
    format!("{:02}:{:02}", sod / 3600, (sod % 3600) / 60)
}

fn project_history(store: &HistoryStore) -> Vec<discovery_view::HistoryEntry> {
    let today = now_secs() / SECONDS_PER_DAY;
    // Одинаковая запись может встречаться тысячи раз с разными датами и временем прослушивания.
    let mut tracks = HashMap::new();
    store.entries().iter().map(|entry| {
        let metadata = (
            &entry.id, &entry.source, &entry.title, &entry.artist, &entry.artwork, &entry.duration,
            &entry.info.album, &entry.info.album_id, &entry.info.artists, &entry.info.artist_ids,
        );
        let track = tracks.entry(metadata).or_insert_with(|| history_entity_track(entry));
        project_history_entry(entry, today, track.clone())
    }).collect()
}

fn release_inactive_history(state: &mut discovery_view::DiscoveryState, page: Page, slide: Option<RouteSlide>) {
    // Уходящая страница нужна до конца перехода или пока ее не заменит следующий переход.
    if state.history_materialized && page != Page::History
        && !slide.is_some_and(|slide| slide.outgoing.page == Page::History)
    {
        state.release_history_projection();
    }
}

fn history_matches_track_id(entry: &HistoryRecord, id: &str) -> bool {
    if entry.source.as_deref() == Some("local") {
        id.strip_prefix("local:") == Some(entry.id.trim_start_matches("local:"))
    } else {
        entry.id == id
    }
}

fn history_track(entry: &HistoryRecord) -> Track {
    let mut track = if entry.source.as_deref() == Some("local") {
        Track::local_path(PathBuf::from(entry.id.trim_start_matches("local:")))
    } else {
        Track::from_saved_catalog(entry.id.clone(), entry.title.clone(), entry.artist.clone())
    };
    track.artwork = entry.artwork.clone();
    track.duration = entry.duration.clone();
    track.album = entry.info.album.clone();
    track
}

fn history_wave_seed(store: &HistoryStore) -> Option<Track> {
    store.entries().iter().find(|entry| entry.source.as_deref() != Some("local"))
        .map(|entry| history_track(entry))
}

fn history_entity_track(entry: &HistoryRecord) -> EntityTrack {
    EntityTrack::new(crate::catalog::EntityTrackData {
        track: history_track(entry),
        artists: if !entry.info.artists.is_empty() {
            entry.info.artists.clone()
        } else if entry.artist.is_empty() {
            Vec::new()
        } else {
            vec![Some(entry.artist.clone())]
        },
        artist_ids: entry.info.artist_ids.clone(),
        album: entry.info.album.clone(),
        album_id: entry.info.album_id.clone(),
        playlist_id: None,
        audio_playlist_id: None,
        duration: entry.duration.clone(),
        like_status: None,
        is_available: Some(true),
        views: None,
        is_popular: false,
    })
}

fn project_history_entry(entry: &HistoryRecord, today: u64, track: EntityTrack) -> discovery_view::HistoryEntry {
    discovery_view::HistoryEntry {
        key: entry.key(),
        listened_seconds: entry.info.listened_seconds,
        track,
        played_today: entry.played_at_secs / SECONDS_PER_DAY == today,
        played_at_ms: entry.played_at_secs.saturating_mul(1000),
        day_label: format_day_header(entry.played_at_secs),
        time_label: format_hhmm(entry.played_at_secs),
    }
}

#[cfg(test)]
#[test]
fn history_projection_waits_for_the_outgoing_page_and_preserves_return_state() {
    let mut state = discovery_view::DiscoveryState::default();
    state.history_search = "demo".into();
    state.history_liked_only = true;
    state.history_viewports.insert(7, Default::default());
    state.ensure_history(|| Vec::with_capacity(4000));

    release_inactive_history(&mut state, Page::Home, Some(history_test_slide(Page::History)));
    assert!(state.history_materialized);
    assert!(state.history.capacity() >= 4000);

    release_inactive_history(&mut state, Page::Home, None);
    assert!(!state.history_materialized);
    assert_eq!(state.history.capacity(), 0);
    assert_eq!(state.history_search, "demo");
    assert!(state.history_liked_only);
    assert!(state.history_viewports.contains_key(&7));
}

#[cfg(test)]
#[test]
fn history_projection_releases_during_replaced_slides_and_without_animation() {
    let mut state = discovery_view::DiscoveryState::default();
    state.ensure_history(Vec::new);
    release_inactive_history(&mut state, Page::Home, Some(history_test_slide(Page::History)));
    assert!(state.history_materialized);

    release_inactive_history(&mut state, Page::History, Some(history_test_slide(Page::Home)));
    assert!(state.history_materialized);

    release_inactive_history(&mut state, Page::Home, Some(history_test_slide(Page::History)));
    release_inactive_history(&mut state, Page::Settings, Some(history_test_slide(Page::Home)));
    assert!(!state.history_materialized);

    state.ensure_history(Vec::new);
    release_inactive_history(&mut state, Page::Settings, None);
    assert!(!state.history_materialized);
}

#[cfg(test)]
fn history_test_slide(outgoing: Page) -> RouteSlide {
    RouteSlide {
        outgoing: CenterPage { page: outgoing, instance: 1, entity: None },
        back: false,
        artist_sheet: None,
        edge_from: 1.0,
        started: Instant::now(),
        progress: 0.25,
    }
}

#[cfg(test)]
#[test]
fn cold_history_reads_latest_records_without_materializing_the_list() {
    let mut store = HistoryStore::default();
    let record = |id: &str, source: &str, played_at_secs| StoredHistoryEntry {
        info: history_store::PlayInfo { album: Some("Fixture album".into()), ..Default::default() },
        id: id.into(), title: "Fixture".into(), artist: "Artist".into(), artwork: None,
        duration: Some("2:34".into()), played_at_secs, source: Some(source.into()),
    };
    store.record(record("catalog-first", "youtube", 1));
    store.record(record("catalog-newest", "youtube", 2));
    store.record(record("old-style-local.mp3", "local", 3));

    let mut view = discovery_view::DiscoveryState::default();
    view.update_materialized_history(|| panic!("unused History must stay unloaded"));
    let seed = history_wave_seed(&store).unwrap();
    assert_eq!(seed.id, "catalog-newest");
    let remote = store.entries().iter().find(|entry| history_matches_track_id(entry, &seed.id)).unwrap();
    assert_eq!(history_entity_track(remote).album.as_deref(), Some("Fixture album"));
    assert!(history_matches_track_id(&store.entries()[0], "local:old-style-local.mp3"));
    assert!(!view.history_materialized);

    let key = remote.key();
    assert_eq!(store.advance_listening(7, &seed.id, key), Some((1, 7)));
    view.ensure_history(|| project_history(&store));
    assert_eq!(view.history.len(), 3);
    assert_eq!(view.history[1].key, key);
    assert_eq!(view.history[1].listened_seconds, 7);

    store.record(record("catalog-newest", "youtube", 100));
    let mut renamed = record("catalog-newest", "youtube", 200);
    renamed.artist = "Different credits".into();
    store.record(renamed);
    let history = project_history(&store);
    assert!(std::ptr::eq(&*history[1].track, &*history[3].track));
    assert_ne!(history[1].key, history[3].key);
    assert_ne!(history[1].listened_seconds, history[3].listened_seconds);
    assert_eq!(history[0].track.track.artist, "Different credits");
    assert_eq!(history[1].track.track.artist, "Artist");
}

fn minimized(id: window::Id) -> Task<Message> {
    window::is_minimized(id).map(|m| Message::Minimized(m.unwrap_or(false)))
}

impl Drop for Deck {
    fn drop(&mut self) {
        self.save_profile();
    }
}

fn animations_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(system_animations_enabled)
}

#[cfg(windows)]
fn system_animations_enabled() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION,
    };
    let mut enabled = 1i32;
    // The SPI contract writes one BOOL to this pointer.
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut enabled as *mut i32).cast(),
            0,
        );
    }
    enabled != 0
}
#[cfg(not(windows))]
fn system_animations_enabled() -> bool {
    true
}

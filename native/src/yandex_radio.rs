use super::{catalog, discovery_view, qa_driver, yandex_collection, CatalogCall, Deck, EntityTrack,
    Language, Message, Page, Phase, QueueEntryId, Task, Track};
use super::{WaveStart, WaveStartPhase};
use catalog::YandexFeedbackKind;
use std::{collections::HashMap, sync::mpsc};

const PREFETCH_TRACKS: usize = 2;

enum Request {
    Feedback(catalog::YandexFeedback),
    Next(String, CatalogCall, tokio::sync::oneshot::Sender<Result<catalog::YandexWaveBatch, String>>),
}

pub(super) struct Station {
    id: String,
    source: String,
    seq: u64,
    cursor: String,
    batches: HashMap<String, Option<String>>,
    sender: mpsc::Sender<Request>,
    call: CatalogCall,
    batch_call: Option<CatalogCall>,
    advance: Option<u64>,
    stalled_generation: Option<u64>,
    empty_batches: u8,
    started_generation: Option<u64>,
    playing: Option<Playing>,
}

struct Playing {
    id: String,
    time: super::history_store::ListenedTime,
    seconds: u64,
}

impl Station {
    fn new(id: String, seq: u64, cursor: String) -> Result<Self, String> {
        let (sender, receiver) = mpsc::channel();
        let station = id.clone();
        let call = CatalogCall::new();
        let worker_call = call.clone();
        std::thread::Builder::new().name("yandex-wave".into()).spawn(move || {
            // Сохраняем порядок отчетов и запроса следующей порции.
            while let Ok(request) = receiver.recv() {
                match request {
                    Request::Feedback(feedback) => catalog::yandex_rotor_feedback(station.clone(), feedback, worker_call.clone()),
                    Request::Next(cursor, call, reply) => {
                        let _ = reply.send(catalog::yandex_wave_tracks(station.clone(), Some(cursor), call));
                    }
                }
            }
        }).map_err(|error| error.to_string())?;
        let source = format!("yandex-station-{}", id.replace(':', "-"));
        Ok(Self { id, source, seq, cursor, batches: HashMap::new(), sender, call,
            batch_call: None, advance: None, stalled_generation: None, empty_batches: 0, started_generation: None, playing: None })
    }

    fn feedback(&self, event: YandexFeedbackKind, track: Option<&str>, batch: Option<String>, played: Option<u64>) {
        let feedback = catalog::YandexFeedback {
            event,
            yandex_id: track.and_then(yandex_collection::track_id).map(str::to_owned),
            batch_id: batch.or_else(|| track.and_then(|id| self.batches.get(id)).cloned().flatten()),
            played,
        };
        let _ = self.sender.send(Request::Feedback(feedback));
    }

    fn remember(&mut self, id: &str, batch: &Option<String>) -> bool {
        if self.batches.contains_key(id) { return false; }
        self.batches.insert(id.to_owned(), batch.clone());
        true
    }
}

fn station_cursor(tracks: &[EntityTrack]) -> Option<String> {
    tracks.iter().rev().find_map(|row| yandex_collection::track_id(&row.track.id)).map(str::to_owned)
}

impl Deck {
    pub(super) fn open_yandex_genre(&mut self, item: catalog::HomeItem) -> Task<Message> {
        if !self.prefs.yandex_enabled { return Task::none(); }
        self.set_page(Page::MyWave);
        self.cancel_wave_start();
        self.cancel_curated_mix();
        self.discovery.wave_yandex_genre = Some((item.id, item.title));
        self.discovery.wave_source = discovery_view::WaveSource::Yandex;
        self.discovery.wave_filter = discovery_view::WaveFilter::Yandex;
        self.discovery.wave_stations.clear();
        self.discovery.wave_station_artwork.clear();
        self.discovery.wave_selected_id = None;
        self.discovery.wave_active = false;
        self.fetch_wave()
    }

    pub(super) fn clear_yandex_genre(&mut self) -> bool {
        if self.discovery.wave_yandex_genre.take().is_none() { return false; }
        self.wave_seq = self.wave_seq.wrapping_add(1);
        self.discovery.wave_loading = false;
        self.discovery.wave_error = None;
        self.discovery.wave_stations.clear();
        self.discovery.wave_station_artwork.clear();
        self.discovery.wave_selected_id = None;
        true
    }

    pub(super) fn yandex_genre_loaded(&mut self, result: Result<Vec<catalog::WaveStation>, String>) -> Task<Message> {
        if self.page != Page::MyWave || self.discovery.wave_yandex_genre.is_none() { return Task::none(); }
        self.discovery.wave_loading = false;
        match result {
            Ok(stations) if !stations.is_empty() => {
                self.discovery.wave_stations = stations;
                self.discovery.select_wave_filter_station();
                self.fetch_pictures()
            }
            Ok(_) => {
                self.discovery.wave_error = Some(match self.prefs.appearance.language {
                    Language::En => "No stations for this genre",
                    Language::Ru => "Для этого жанра нет станций",
                }.into());
                Task::none()
            }
            Err(_) => self.yandex_station_failed(),
        }
    }

    pub(super) fn start_yandex_station(&mut self, id: String) -> Task<Message> {
        if !self.yandex_ready() || self.yandex_updating || qa_driver::live_soundcloud() {
            self.discovery.wave_error = Some(self.yandex_station_error().into());
            return Task::none();
        }
        if self.yandex_station.as_ref().is_some_and(|station| station.id == id &&
            self.queue.source_id() == Some(station.source.as_str())) && self.ready()
        {
            self.discovery.wave_active = true;
            return self.update(Message::Toggle);
        }
        if !valid_station_id(&id) { return self.yandex_station_failed(); }
        self.cancel_wave_start();
        self.discovery.wave_active = false;
        self.discovery.wave_error = None;
        self.yandex_station_seq = self.yandex_station_seq.wrapping_add(1);
        let seq = self.yandex_station_seq;
        let generation = self.generation;
        let auth = self.yandex_auth_revision;
        let call = CatalogCall::new();
        self.yandex_station_call = Some(call.clone());
        self.wave_start = Some(WaveStart { id: id.clone(), phase: WaveStartPhase::Yandex(seq) });
        Task::perform(async move {
            tokio::task::spawn_blocking(move || catalog::yandex_wave_tracks(id, None, call))
                .await.map_err(|error| error.to_string())?
        }, move |result| Message::YandexStationLoaded(seq, generation, auth, result))
    }

    pub(super) fn yandex_station_loaded(&mut self, seq: u64, generation: u64, auth: u64,
        result: Result<catalog::YandexWaveBatch, String>) -> Task<Message>
    {
        let Some(id) = self.finish_wave_start(WaveStartPhase::Yandex(seq)) else { return Task::none(); };
        self.yandex_station_call = None;
        if generation != self.generation || auth != self.yandex_auth_revision || !self.yandex_ready() {
            return Task::none();
        }
        let Ok(batch) = result else { return self.yandex_station_failed(); };
        let Some(cursor) = station_cursor(&batch.tracks) else { return self.yandex_station_failed(); };
        let Ok(mut station) = Station::new(id.clone(), seq, cursor) else { return self.yandex_station_failed(); };
        let batch_id = batch.id.clone();
        let tracks = self.yandex_station_tracks(&mut station, batch, false);
        let Some(first) = self.replace_queue(tracks, 0, Some(station.source.clone())) else {
            return self.yandex_station_failed();
        };
        self.queue.set_autoplay(true);
        self.invalidate_recommendations();
        self.wave_autoplay_pending = false;
        self.discovery.wave_selected_id = Some(id.clone());
        self.discovery.wave_active = true;
        self.discovery.wave_error = None;
        station.feedback(YandexFeedbackKind::RadioStarted, None, batch_id, None);
        self.yandex_station = Some(station);
        self.play_wave_start(id, |deck| deck.begin(first))
    }

    fn yandex_station_tracks(&mut self, station: &mut Station, batch: catalog::YandexWaveBatch, extending: bool) -> Vec<Track> {
        batch.tracks.into_iter().filter_map(|row| {
            if row.is_available == Some(false) || !self.playable_source(&row.track)
                || (extending && self.queue.iter().any(|(_, queued)| queued.id == row.track.id))
                || !station.remember(&row.track.id, &batch.id) { return None; }
            self.record_track_credits(&row.track, &row.artists, &row.artist_ids);
            self.record_album_id(&row.track.id, row.album_id.as_deref());
            Some(row.into_track())
        }).collect()
    }

    pub(super) fn fetch_yandex_station(&mut self, advance: bool, force: bool) -> Task<Message> {
        if !self.yandex_ready() || self.yandex_updating || !self.queue.autoplay() {
            return Task::none();
        }
        let Some(station) = self.yandex_station.as_mut() else { return Task::none(); };
        if self.queue.source_id() != Some(station.source.as_str()) { return Task::none(); }
        let Some(index) = self.queue.current_index() else { return Task::none(); };
        if !force && !advance && self.queue.len().saturating_sub(index + 1) > PREFETCH_TRACKS {
            return Task::none();
        }
        if !force && !advance && station.stalled_generation == Some(self.generation) {
            return Task::none();
        }
        if advance { station.advance = Some(self.generation); }
        if station.batch_call.is_some() { return Task::none(); }
        let (reply, result) = tokio::sync::oneshot::channel();
        let call = CatalogCall::new();
        if station.sender.send(Request::Next(station.cursor.clone(), call.clone(), reply)).is_err() {
            station.advance = None;
            return self.yandex_station_failed();
        }
        station.batch_call = Some(call);
        let seq = station.seq;
        Task::perform(async move { result.await.unwrap_or_else(|error| Err(error.to_string())) },
            move |result| Message::YandexStationMore(seq, result))
    }

    pub(super) fn yandex_station_more(&mut self, seq: u64, result: Result<catalog::YandexWaveBatch, String>) -> Task<Message> {
        if !self.yandex_ready() || !self.yandex_station.as_ref().is_some_and(|station| station.seq == seq
            && self.queue.source_id() == Some(station.source.as_str())) { return Task::none(); }
        let mut station = self.yandex_station.take().unwrap();
        station.batch_call = None;
        let advance = station.advance.take() == Some(self.generation);
        let previous_cursor = station.cursor.clone();
        let tracks = match result {
            Ok(batch) => {
                if let Some(cursor) = station_cursor(&batch.tracks) { station.cursor = cursor; }
                self.yandex_station_tracks(&mut station, batch, true)
            }
            Err(_) => Vec::new(),
        };
        if tracks.is_empty() {
            if station.cursor != previous_cursor && station.empty_batches < 2 && self.queue.autoplay() {
                station.empty_batches += 1;
                self.yandex_station = Some(station);
                return self.fetch_yandex_station(advance, true);
            }
            station.stalled_generation = Some(self.generation);
            self.yandex_station = Some(station);
            if advance { return self.yandex_station_failed(); }
            return Task::none();
        }
        station.empty_batches = 0;
        station.stalled_generation = None;
        self.yandex_station = Some(station);
        let mut first: Option<QueueEntryId> = None;
        for track in tracks {
            let id = self.queue.append(track);
            first.get_or_insert(id);
        }
        if let Some(first) = first {
            self.discovery.wave_error = None;
            if advance && self.queue.autoplay() { return self.continue_queue(first); }
            self.revision += 1;
            self.save_queue();
            return self.fetch_pictures();
        }
        Task::none()
    }

    pub(super) fn update_yandex_station_clock(&mut self, generation: u64, position: f64, playing: bool) {
        let track = self.queue.current().map(|(_, track)| track.id.as_str());
        let Some(station) = self.yandex_station.as_mut() else { return; };
        if let Some(id) = track.filter(|id| playing && station.batches.contains_key(*id)) {
            if station.started_generation != Some(generation) {
                station.feedback(YandexFeedbackKind::TrackStarted, Some(id), None, None);
                station.started_generation = Some(generation);
                station.playing = Some(Playing { id: id.to_owned(), time: Default::default(), seconds: 0 });
            }
        }
        if let Some(current) = &mut station.playing {
            current.seconds += current.time.advance(self.position, position,
                !self.seeking && (self.phase == Phase::Playing || playing));
        }
    }

    pub(super) fn finish_yandex_station_track(&mut self, ended: bool) {
        if let Some(station) = self.yandex_station.as_mut() {
            if let Some(played) = station.playing.take() {
                if ended { station.started_generation = None; }
                let event = if ended { YandexFeedbackKind::TrackFinished } else { YandexFeedbackKind::Skip };
                station.feedback(event, Some(&played.id), None, Some(played.seconds));
            }
        }
    }

    pub(super) fn clear_yandex_station_advance(&mut self) {
        if let Some(station) = self.yandex_station.as_mut() { station.advance = None; }
    }

    pub(super) fn leave_yandex_station(&mut self, cancel: bool) {
        if let Some(station) = self.yandex_station.take() {
            if let Some(call) = &station.batch_call { call.cancel(); }
            if cancel { station.call.cancel(); }
            if self.discovery.wave_selected_id.as_deref() == Some(station.id.as_str()) {
                self.discovery.wave_active = false;
            }
        }
    }

    pub(super) fn yandex_station_waiting(&self) -> bool {
        self.yandex_station.as_ref().is_some_and(|station| station.advance == Some(self.generation))
    }

    pub(super) fn yandex_station_playing_id(&self) -> Option<&str> {
        let station = self.yandex_station.as_ref()?;
        let id = self.track()?.id.as_str();
        (self.queue.source_id() == Some(station.source.as_str()) && station.batches.contains_key(id))
            .then_some(station.id.as_str())
    }

    fn yandex_station_error(&self) -> &'static str {
        match self.prefs.appearance.language {
            Language::En => "Could not load the Yandex Music station. Try again.",
            Language::Ru => "Не удалось загрузить станцию Яндекс Музыки. Попробуйте снова.",
        }
    }

    fn yandex_station_failed(&mut self) -> Task<Message> {
        self.discovery.wave_error = Some(self.yandex_station_error().into());
        Task::none()
    }
}

fn valid_station_id(id: &str) -> bool {
    id.split_once(':').is_some_and(|(kind, tag)| {
        matches!(kind, "user" | "genre" | "activity" | "mood" | "epoch" | "personal" | "theme" | "author" | "local" | "editorial")
            && !tag.is_empty() && tag.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    })
}

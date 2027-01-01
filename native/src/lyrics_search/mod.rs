#[cfg(test)]
use std::io::Read;
use std::sync::{mpsc, Arc, LazyLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Deserializer};
use url::Url;

use super::{check_call, youtube_video_id, CatalogCall, LyricsData};

mod genius;
mod netease;
mod query;
mod similarity;
use query::Query;

const TIMEOUT: Duration = Duration::from_secs(30);
const RESERVE_DELAY: Duration = Duration::from_millis(350);
const MISS: &str = "Lyrics not found";
static HTTP: LazyLock<ureq::Agent> = LazyLock::new(crate::sc_likes::agent);
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(6);

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Candidate {
    track_name: Option<String>,
    artist_name: Option<String>,
    duration: Option<serde_json::Value>,
    plain_lyrics: Option<String>,
    synced_lyrics: Option<String>,
    instrumental: Option<bool>,
}

impl Candidate {
    fn lyrics(self, exact: bool) -> Option<LyricsData> {
        let instrumental = exact && self.instrumental == Some(true);
        let mut data = LyricsData::from_text(
            Some("lrclib".into()),
            false,
            self.synced_lyrics.as_deref(),
            self.plain_lyrics.as_deref(),
        );
        if data.lines.iter().any(|line| !line.text.trim().is_empty()) {
            return Some(data);
        }
        data.instrumental = instrumental;
        instrumental.then_some(data)
    }
}

struct Candidates<'a>(&'a Query);

impl<'de> serde::de::Visitor<'de> for Candidates<'_> {
    type Value = Option<Candidate>;

    fn expecting(&self, fmt: &mut std::fmt::Formatter) -> std::fmt::Result {
        fmt.write_str("a list of lyrics results")
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(
        self,
        mut results: A,
    ) -> Result<Self::Value, A::Error> {
        let query = self.0;
        let title = query.title.to_lowercase();
        let artist = query.artist.to_lowercase();
        let mut best = None;
        let mut best_score = -1.;
        for _ in 0..50 {
            let Some(row) = results.next_element::<Candidate>()? else {
                return Ok(best);
            };
            let name = row.track_name.as_deref().unwrap_or("");
            let performer = row.artist_name.as_deref().unwrap_or("");
            if name.chars().nth(512).is_some() || performer.chars().nth(512).is_some() {
                continue;
            }
            let similarity = similarity::ratio(&name.to_lowercase(), &title);
            let mut score = 2. * similarity;
            if !artist.is_empty() {
                score += similarity::ratio(&performer.to_lowercase(), &artist);
            }
            let duration = row
                .duration
                .as_ref()
                .and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse::<f64>().ok()));
            if let (Some(a), Some(b)) = (duration, query.duration) {
                if a > 0. && (a - f64::from(b)).abs() <= 3. {
                    score += 1.;
                }
            }
            if row.synced_lyrics.as_ref().is_some_and(|s| !s.is_empty()) {
                score += 0.5;
            }
            if score > best_score {
                best_score = score;
                best = (similarity >= 0.5).then_some(row);
            }
        }
        while results.next_element::<serde::de::IgnoredAny>()?.is_some() {}
        Ok(best)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Provider {
    Exact,
    Search,
    Ovh,
    Youtube,
    Netease,
    Genius,
}

struct Lookup {
    query: Query,
    track: Option<String>,
}

impl Lookup {
    fn yandex_id(&self) -> Option<&str> {
        self.track
            .as_deref()
            .and_then(crate::yandex_collection::track_id)
    }

    fn youtube_id(&self) -> Option<&str> {
        self.track.as_deref().filter(|s| youtube_video_id(s))
    }

    fn fetch(&self, source: Provider, timeout: Duration, call: &CatalogCall) -> Outcome {
        let deadline = Instant::now() + timeout;
        let get = |url| {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or(UNAVAILABLE)?;
            read_response(&HTTP, url, remaining, call)
        };
        let url = match source {
            Provider::Exact => self.query.exact().ok_or(MISS)?,
            Provider::Search => self.query.search().ok_or(MISS)?,
            Provider::Ovh => self.query.ovh().ok_or(MISS)?,
            Provider::Youtube => {
                let id = self.youtube_id().ok_or(MISS)?;
                let deadline = deadline.min(Instant::now() + Duration::from_secs(10));
                let _slot = wait_slot(&SLOTS, deadline, call)?;
                return super::yt_catalog::lyrics::read(id, call, deadline)?
                    .ok_or_else(|| MISS.into());
            }
            Provider::Netease => return netease::fetch(&self.query, get),
            Provider::Genius => return genius::fetch(&self.query, get),
        };
        let bytes = get(url)?;
        parse_response(source, &bytes, &self.query).ok_or_else(|| MISS.into())
    }
}

fn parse_response(source: Provider, bytes: &[u8], query: &Query) -> Option<LyricsData> {
    match source {
        Provider::Exact => serde_json::from_slice::<Candidate>(bytes)
            .ok()?
            .lyrics(true),
        Provider::Search => {
            let mut reader = serde_json::Deserializer::from_slice(bytes);
            let best = (&mut reader).deserialize_seq(Candidates(query)).ok()??;
            reader.end().ok()?;
            best.lyrics(false)
        }
        Provider::Ovh => {
            #[derive(Deserialize)]
            struct Payload {
                lyrics: String,
            }
            let data: Payload = serde_json::from_slice(bytes).ok()?;
            let plain = data.lyrics.trim();
            (!plain.is_empty())
                .then(|| LyricsData::from_text(Some("lyrics.ovh".into()), false, None, Some(plain)))
        }
        Provider::Genius | Provider::Youtube | Provider::Netease => None,
    }
}

const UNAVAILABLE: &str = "Lyrics provider unavailable";
type Outcome = Result<LyricsData, String>;

fn wait_slot<'a>(
    slots: &'a tokio::sync::Semaphore,
    deadline: Instant,
    call: &CatalogCall,
) -> Result<tokio::sync::SemaphorePermit<'a>, String> {
    loop {
        check_call(call)?;
        if let Ok(permit) = slots.try_acquire() {
            return Ok(permit);
        }
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or(UNAVAILABLE)?;
        std::thread::sleep(remaining.min(Duration::from_millis(20)));
    }
}

fn read_response(
    agent: &ureq::Agent,
    url: Url,
    timeout: Duration,
    call: &CatalogCall,
) -> Result<Vec<u8>, String> {
    let deadline = Instant::now() + timeout;
    // Отмененное чтение еще может держать соединение до сетевого таймаута.
    let _slot = wait_slot(&SLOTS, deadline, call)?;
    let limit = if url.host_str() == Some("api.lyrics.ovh") {
        6
    } else {
        5
    };
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .ok_or(UNAVAILABLE)?;
    let page = url.host_str() == Some("genius.com") && !url.path().starts_with("/api/");
    let mut request = agent
        .get(url.as_str())
        .config()
        .timeout_global(Some(remaining.min(Duration::from_secs(limit))))
        .timeout_connect(Some(remaining.min(Duration::from_secs(3))))
        .build()
        .header("User-Agent", "GoyMusic-Native/lyrics")
        .header(
            "Accept",
            if page {
                "text/html"
            } else {
                "application/json, text/plain;q=0.9"
            },
        );
    if url.host_str() == Some("music.163.com") {
        request = request.header("Referer", "https://music.163.com/");
    }
    let mut response = request.call().map_err(|_| UNAVAILABLE)?;
    match response.status().as_u16() {
        200 => {}
        404 => return Err(MISS.into()),
        _ => return Err(UNAVAILABLE.into()),
    }
    let max_bytes = match url.host_str() {
        Some("genius.com") if !page => 512 * 1024,
        Some("music.163.com") if url.path() == "/api/search/pc" => 512 * 1024,
        _ => 2 * 1024 * 1024,
    };
    super::read_catalog_body(
        response.body_mut(),
        max_bytes,
        || check_call(call),
        UNAVAILABLE,
    )
}

fn priority(data: &LyricsData) -> u8 {
    if data.instrumental {
        return 1;
    }
    if data.lines.iter().all(|l| l.text.trim().is_empty()) {
        return 0;
    }
    if data.synced {
        return 5;
    }
    match data.source.as_deref() {
        Some("lyrics.ovh") => 2,
        Some("genius") => 3,
        _ => 4,
    }
}

type ReadSource = fn(&Lookup, Provider, Duration, &CatalogCall) -> Outcome;

fn race(
    lookup: Arc<Lookup>,
    parent: &CatalogCall,
    fetch: ReadSource,
    delay: Duration,
    deadline: Instant,
) -> Outcome {
    check_call(parent)?;
    let start = Instant::now();
    let (tx, rx) = mpsc::channel();
    let child = CatalogCall::new();
    let start_read = |provider: Provider| {
        let tx = tx.clone();
        let data = Arc::clone(&lookup);
        let call = child.clone();
        let started = std::thread::Builder::new()
            .name("lyrics-source".into())
            .spawn(move || {
                let response = check_call(&call).and_then(|_| {
                    let remaining = deadline
                        .checked_duration_since(Instant::now())
                        .ok_or(UNAVAILABLE)?;
                    fetch(&data, provider, remaining, &call)
                });
                let _ = tx.send(response);
            });
        started.is_ok()
    };
    let mut pending = 0;
    for source in [Provider::Exact, Provider::Search] {
        pending += usize::from(start_read(source));
    }
    let mut other_started = false;
    let mut genius_started = false;
    let mut ovh_started = false;
    let valid_query = lookup.query.valid(false);
    let mut best = None;
    let mut score = 0;
    let mut error = MISS;
    // Даем LRCLIB фору, чтобы не запрашивать другие источники при быстром точном совпадении.
    let result = loop {
        if let Err(e) = check_call(parent) {
            break Err(e);
        }
        let now = Instant::now();
        if score == 5 || now >= deadline {
            break best.ok_or_else(|| UNAVAILABLE.to_owned());
        }
        if !other_started && (pending == 0 || now >= start + delay) {
            other_started = true;
            if valid_query {
                pending += usize::from(start_read(Provider::Netease));
            }
            if lookup.youtube_id().is_some() {
                pending += usize::from(start_read(Provider::Youtube));
            }
        }
        if other_started
            && !genius_started
            && valid_query
            && score < 2
            && (pending == 0 || deadline - now <= Duration::from_secs(11))
        {
            genius_started = true;
            pending += usize::from(start_read(Provider::Genius));
        }
        // Медленный резервный источник может занять весь бюджет запроса.
        if other_started
            && !ovh_started
            && score < 2
            && (pending == 0 || deadline - now <= Duration::from_secs(6))
        {
            ovh_started = true;
            pending += usize::from(start_read(Provider::Ovh));
        }
        if pending == 0 {
            break best.ok_or_else(|| error.into());
        }
        match rx.recv_timeout(Duration::from_millis(25).min(deadline - now)) {
            Ok(reply) => {
                pending -= 1;
                match reply {
                    Ok(data) => {
                        let rank = priority(&data);
                        if rank > score {
                            score = rank;
                            best = Some(data);
                        }
                    }
                    Err(reason) if reason != MISS => error = UNAVAILABLE,
                    Err(_) => {}
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break best.ok_or_else(|| UNAVAILABLE.into())
            }
        }
    };
    child.cancel();
    result
}

pub(super) fn lookup(
    track: Option<String>,
    title: String,
    artist: String,
    duration: Option<u32>,
    call: &CatalogCall,
) -> Outcome {
    if title.trim().is_empty() {
        return Err("Missing track title".into());
    }
    check_call(call)?;
    let deadline = Instant::now() + TIMEOUT;
    let query = Query::new(&title, &artist, duration.filter(|&s| s > 0));
    let mut lookup = Lookup { query, track };
    // Для Яндекса сначала проверяем текст по ID, не отправляя название другим провайдерам.
    if let Some(id) = lookup.yandex_id() {
        let timeout =
            Duration::from_secs(8).min(deadline.saturating_duration_since(Instant::now()));
        let result =
            super::yandex_catalog::lyrics::lookup(id, call, timeout, |url, remaining, call| {
                read_response(&HTTP, url, remaining, call)
            });
        check_call(call)?;
        if let Ok(Some(data)) = result {
            if priority(&data) > 0 {
                return Ok(data);
            }
        }
        lookup.track = None;
    }
    race(
        Arc::new(lookup),
        call,
        Lookup::fetch,
        RESERVE_DELAY,
        deadline,
    )
}

#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Env var that enables headless QA script execution when set to a script path.
pub const QA_SCRIPT_ENV: &str = "GOYMUSIC_QA_SCRIPT";

pub fn live_soundcloud() -> bool {
    std::env::var_os(QA_SCRIPT_ENV).is_some()
        && std::env::var("GOYMUSIC_QA_SC_READ").as_deref() == Ok("1")
}

#[cfg(windows)]
pub fn retain_test_pointer(hwnd: isize) {
    use windows_sys::Win32::{
        Foundation::HWND,
        UI::Shell::{DefSubclassProc, SetWindowSubclass},
    };

    // На отдельном рабочем столе Windows сразу шлет WM_MOUSELEAVE после тестового
    // перемещения. Сохраняем координату до следующего события этого окна.
    unsafe extern "system" fn test_pointer(
        window: HWND, message: u32, w: usize, l: isize, _: usize, _: usize,
    ) -> isize {
        const WM_MOUSELEAVE: u32 = 0x02a3;
        // Ненулевой w оставляет явно отправленный тестом выход из окна.
        if message == WM_MOUSELEAVE && w == 0 {
            return 0;
        }
        unsafe { DefSubclassProc(window, message, w, l) }
    }

    if hwnd != 0 && !live_soundcloud() && std::env::var("GOYMUSIC_QA_TEST_POINTER").as_deref() == Ok("1") {
        unsafe { SetWindowSubclass(hwnd as HWND, Some(test_pointer), 1, 0); }
    }
}

/// Top-level pages that a QA script can navigate to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QaPage {
    Home,
    NewReleases,
    Liked,
    Local,
    MyWave,
    History,
    Library,
    Settings,
    Equalizer,
}

/// Side panel state controlled by a QA script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QaPanel {
    Lyrics,
    Queue,
    Close,
}

/// Lyrics display mode toggled by a QA script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QaLyricsMode {
    Synced,
    Static,
    Comments,
}

/// Sidebar collapse state controlled by a QA script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QaSidebar {
    Collapse,
    Expand,
}

/// Parsed instruction from a line-based QA script.
#[derive(Debug, Clone, PartialEq)]
pub enum QaCommand {
    Wait(u64),
    WaitHome(u64),
    WaitPlaying(u64),
    Page(QaPage),
    Panel(QaPanel),
    LyricsMode(QaLyricsMode),
    PlayFirstSong,
    PlaySongIndex(usize),
    PlayYoutube(String),
    PlayLocal(usize),
    CycleRepeat,
    SeekPercent(f32),
    OpenFirstAlbum,
    OpenFirstPlaylist,
    OpenFirstArtist,
    Search(String),
    ToggleEqualizer,
    ToggleHistoryCharts,
    ScrollQueue(f32),
    ScrollHome(f32),
    ScrollSettings(f32),
    Back,
    Sidebar(QaSidebar),
    HoverCard(Option<usize>),
    HoverSong(Option<usize>),
    HoverShelf(Option<usize>),
    HoverQueue(Option<usize>),
    HoverTrack(Option<usize>),
    Lang(String),
    Resize { width: u32, height: u32 },
    Screenshot(PathBuf),
    SoundCloudArtist,
    SoundCloudAlbum,
    SoundCloudPlaylist,
    SoundCloudStations,
    SoundCloudQueue,
    WaitSoundCloud,
    FocusSoundCloudAccess,
    FocusSoundCloudRefresh,
    SoundCloudLogin,
    SoundCloudRefresh,
    QueueLiked,
    PerfReset,
    PerfReport(PathBuf),
    Quit,
}

#[derive(Debug, Clone, Copy)]
enum WaitCondition {
    Home { deadline: Instant },
    Playing { deadline: Instant },
}

/// Stateful queue runner for zero-mouse-stealing in-app QA automation.
///
/// QA mode enforces 0.0 MUTED volume (0 dB silence) in the host app so automated
/// runs never play audible sound.
#[derive(Debug, Clone)]
pub struct QaRunner {
    commands: VecDeque<QaCommand>,
    source_path: Option<PathBuf>,
    delay_until: Option<Instant>,
    condition: Option<WaitCondition>,
    awaiting_screenshot: bool,
    finished: bool,
    last_warning: Option<String>,
    pub playback_probe: Option<PlaybackProbe>,
    pub seek_started: Option<Instant>,
    pub last_seek_ms: Option<u128>,
    pub gapless_repeats: u64,
}

#[derive(Debug, Clone)]
pub struct PlaybackProbe {
    pub generation: u64,
    started: Instant,
    pub first_audio_ms: Option<u64>,
    pub loopback: Option<bool>,
    pub rejected: bool,
}

impl PlaybackProbe {
    pub fn new(generation: u64) -> Self {
        Self { generation, started: Instant::now(), first_audio_ms: None, loopback: None, rejected: false }
    }

    pub fn ready(&self, generation: u64) -> bool {
        !self.rejected && self.generation == generation && self.first_audio_ms.is_some()
    }

    pub fn presented(&mut self, generation: u64) {
        if !self.rejected && self.generation == generation && self.first_audio_ms.is_none() {
            self.first_audio_ms = Some(self.started.elapsed().as_millis() as u64);
        }
    }
}

impl QaRunner {
    /// Builds a runner by parsing raw script text line by line.
    pub fn from_script(script: &str) -> Result<Self, String> {
        let commands = parse_script(script)?;
        Ok(Self::from_commands(commands, None))
    }

    /// Loads and parses a QA script file from disk.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, String> {
        let path_ref = path.as_ref();
        let text = std::fs::read_to_string(path_ref)
            .map_err(|err| format!("Failed to read QA script '{}': {err}", path_ref.display()))?;
        let commands = parse_script(&text)?;
        Ok(Self::from_commands(commands, Some(path_ref.to_path_buf())))
    }

    /// Creates a runner directly from pre-parsed commands.
    pub fn from_commands(commands: Vec<QaCommand>, source_path: Option<PathBuf>) -> Self {
        let finished = commands.is_empty();
        Self {
            commands: VecDeque::from(commands),
            source_path,
            delay_until: None,
            condition: None,
            awaiting_screenshot: false,
            finished,
            last_warning: None,
            playback_probe: None,
            seek_started: None,
            last_seek_ms: None,
            gapless_repeats: 0,
        }
    }

    /// Returns the script file path if loaded from disk.
    pub fn source_path(&self) -> Option<&Path> {
        self.source_path.as_deref()
    }

    /// Number of commands still queued (excluding an active wait timer/condition).
    pub fn remaining(&self) -> usize {
        self.commands.len()
    }

    /// Whether the script has finished executing.
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Peeks at the next queued command without advancing.
    pub fn peek(&self) -> Option<&QaCommand> {
        self.commands.front()
    }

    /// Directly pops the next queued command and marks finished when drained.
    pub fn pop_next(&mut self) -> Option<QaCommand> {
        let cmd = self.commands.pop_front();
        if self.commands.is_empty() && !self.awaiting_screenshot && self.delay_until.is_none() && self.condition.is_none() {
            self.finished = true;
        }
        cmd
    }

    /// Clears the in-flight screenshot barrier after PNG capture finishes.
    pub fn complete_screenshot(&mut self) {
        self.awaiting_screenshot = false;
    }

    /// Marks the runner as finished (for example after handling a fatal error).
    pub fn mark_finished(&mut self) {
        self.finished = true;
        self.delay_until = None;
        self.condition = None;
        self.awaiting_screenshot = false;
    }

    /// Returns and clears the latest non-fatal warning (such as a wait timeout).
    pub fn take_warning(&mut self) -> Option<String> {
        self.last_warning.take()
    }

    /// Advances internal waits and returns the next actionable command if ready.
    ///
    /// Wait commands (`wait`, `wait_home`, `wait_playing`) are managed internally and
    /// never yielded to the caller. `Screenshot` pauses further commands until
    /// `complete_screenshot()` is called. `Quit` marks the runner finished.
    pub fn poll_next(&mut self, now: Instant, home_ready: bool, playing: bool) -> Option<QaCommand> {
        if self.finished || self.awaiting_screenshot {
            return None;
        }

        if let Some(until) = self.delay_until {
            if now < until {
                return None;
            }
            self.delay_until = None;
        }

        if let Some(cond) = self.condition {
            match cond {
                WaitCondition::Home { deadline } => {
                    if home_ready {
                        self.condition = None;
                    } else if now >= deadline {
                        self.condition = None;
                        self.last_warning = Some("QA wait_home timed out; continuing".to_owned());
                    } else {
                        return None;
                    }
                }
                WaitCondition::Playing { deadline } => {
                    if playing {
                        self.condition = None;
                    } else if now >= deadline {
                        self.condition = None;
                        self.last_warning = Some("QA wait_playing timed out; continuing".to_owned());
                    } else {
                        return None;
                    }
                }
            }
        }

        loop {
            let Some(cmd) = self.commands.pop_front() else {
                self.finished = true;
                return None;
            };

            match cmd {
                QaCommand::Wait(ms) => {
                    if ms > 0 {
                        self.delay_until = Some(now + Duration::from_millis(ms));
                        return None;
                    }
                }
                QaCommand::WaitHome(timeout_ms) => {
                    if !home_ready {
                        if timeout_ms == 0 {
                            self.last_warning = Some("QA wait_home timed out; continuing".to_owned());
                        } else {
                            self.condition = Some(WaitCondition::Home {
                                deadline: now + Duration::from_millis(timeout_ms),
                            });
                            return None;
                        }
                    }
                }
                QaCommand::WaitPlaying(timeout_ms) => {
                    if !playing {
                        if timeout_ms == 0 {
                            self.last_warning = Some("QA wait_playing timed out; continuing".to_owned());
                        } else {
                            self.condition = Some(WaitCondition::Playing {
                                deadline: now + Duration::from_millis(timeout_ms),
                            });
                            return None;
                        }
                    }
                }
                QaCommand::Screenshot(path) => {
                    self.awaiting_screenshot = true;
                    return Some(QaCommand::Screenshot(path));
                }
                QaCommand::Quit => {
                    self.finished = true;
                    return Some(QaCommand::Quit);
                }
                other => return Some(other),
            }
        }
    }
}

/// Checks CLI args (`--qa-script <path>` or `--qa-script=<path>`) and `GOYMUSIC_QA_SCRIPT`.
/// Returns `Ok(None)` when QA mode is inactive.
pub fn from_env_or_args() -> Result<Option<QaRunner>, String> {
    let args: Vec<String> = std::env::args().collect();
    let env_value = std::env::var(QA_SCRIPT_ENV).ok();
    let Some(path) = resolve_script_path_from(&args, env_value.as_deref())? else {
        return Ok(None);
    };
    QaRunner::from_file(path).map(Some)
}

/// Resolves the QA script path from explicit CLI args and optional env var text.
pub fn resolve_script_path_from(
    args: &[String],
    env_value: Option<&str>,
) -> Result<Option<PathBuf>, String> {
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        if arg == "--qa-script" {
            let value = iter
                .next()
                .ok_or_else(|| "Missing path after --qa-script".to_owned())?;
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err("Empty path after --qa-script".to_owned());
            }
            return Ok(Some(PathBuf::from(trimmed)));
        }
        if let Some(rest) = arg.strip_prefix("--qa-script=") {
            let trimmed = rest.trim();
            if trimmed.is_empty() {
                return Err("Empty path in --qa-script=<path>".to_owned());
            }
            return Ok(Some(PathBuf::from(trimmed)));
        }
    }

    if let Some(raw) = env_value {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Ok(Some(PathBuf::from(trimmed)));
        }
    }

    Ok(None)
}

/// Parses an entire QA script, ignoring blank lines and `#` comment lines.
pub fn parse_script(script: &str) -> Result<Vec<QaCommand>, String> {
    let mut commands = Vec::new();
    for (idx, raw_line) in script.lines().enumerate() {
        let line_no = idx + 1;
        let line = if idx == 0 {
            raw_line.strip_prefix('\u{feff}').unwrap_or(raw_line)
        } else {
            raw_line
        };
        match parse_line(line) {
            Ok(Some(cmd)) => commands.push(cmd),
            Ok(None) => {}
            Err(err) => return Err(format!("Line {line_no}: {err}")),
        }
    }
    Ok(commands)
}

/// Parses a single line of a QA script. Returns `Ok(None)` for blank lines and `#` comments.
pub fn parse_line(raw: &str) -> Result<Option<QaCommand>, String> {
    let line = raw.trim();
    if line.is_empty() || line.starts_with('#') {
        return Ok(None);
    }

    let (key, value) = match line.split_once(':') {
        Some((k, v)) => (k.trim(), Some(v.trim())),
        None => (line, None),
    };

    let cmd = match key {
        "wait" => {
            let ms = parse_u64_arg(key, value)?;
            QaCommand::Wait(ms)
        }
        "wait_home" => {
            let ms = parse_u64_arg(key, value)?;
            QaCommand::WaitHome(ms)
        }
        "wait_playing" => {
            let ms = parse_u64_arg(key, value)?;
            QaCommand::WaitPlaying(ms)
        }
        "page" => {
            let arg = require_arg(key, value)?;
            QaCommand::Page(parse_page(arg)?)
        }
        "panel" => {
            let arg = require_arg(key, value)?;
            QaCommand::Panel(parse_panel(arg)?)
        }
        "lyrics_mode" => {
            let arg = require_arg(key, value)?;
            QaCommand::LyricsMode(parse_lyrics_mode(arg)?)
        }
        "play_first_song" => {
            reject_arg(key, value)?;
            QaCommand::PlayFirstSong
        }
        "play_youtube" => {
            let id = require_arg(key, value)?;
            if id.len() != 11 || !id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')) {
                return Err("Invalid YouTube video ID".into());
            }
            QaCommand::PlayYoutube(id.to_owned())
        }
        "cycle_repeat" => {
            reject_arg(key, value)?;
            QaCommand::CycleRepeat
        }
        "play_local" => {
            let index = require_arg(key, value)?.parse::<usize>().map_err(|_| "Invalid local track index")?;
            QaCommand::PlayLocal(index)
        }
        "play_song_index" => {
            let arg = require_arg(key, value)?;
            let idx = arg
                .parse::<usize>()
                .map_err(|_| format!("Invalid index for play_song_index: '{arg}'"))?;
            QaCommand::PlaySongIndex(idx)
        }
        "seek" => {
            let arg = require_arg(key, value)?;
            let pct = parse_percent(key, arg)?;
            QaCommand::SeekPercent(pct)
        }
        "open_first_album" => {
            reject_arg(key, value)?;
            QaCommand::OpenFirstAlbum
        }
        "open_first_playlist" => {
            reject_arg(key, value)?;
            QaCommand::OpenFirstPlaylist
        }
        "open_first_artist" => {
            reject_arg(key, value)?;
            QaCommand::OpenFirstArtist
        }
        "search" => {
            let arg = require_arg(key, value)?;
            QaCommand::Search(arg.to_owned())
        }
        "toggle_equalizer" => {
            reject_arg(key, value)?;
            QaCommand::ToggleEqualizer
        }
        "toggle_history_charts" => {
            reject_arg(key, value)?;
            QaCommand::ToggleHistoryCharts
        }
        "scroll_queue" => {
            let arg = require_arg(key, value)?;
            QaCommand::ScrollQueue(parse_finite_f32(key, arg)?)
        }
        "back" => {
            reject_arg(key, value)?;
            QaCommand::Back
        }
        "scroll_settings" => {
            let arg = require_arg(key, value)?;
            QaCommand::ScrollSettings(parse_finite_f32(key, arg)?)
        }
        "scroll_home" => {
            let arg = require_arg(key, value)?;
            QaCommand::ScrollHome(parse_finite_f32(key, arg)?)
        }
        "sidebar" => {
            let arg = require_arg(key, value)?;
            QaCommand::Sidebar(parse_sidebar(arg)?)
        }
        "hover_card" => QaCommand::HoverCard(parse_optional_index(key, value)?),
        "hover_song" => QaCommand::HoverSong(parse_optional_index(key, value)?),
        "hover_shelf" => QaCommand::HoverShelf(parse_optional_index(key, value)?),
        "hover_queue" => QaCommand::HoverQueue(parse_optional_index(key, value)?),
        "hover_track" => QaCommand::HoverTrack(parse_optional_index(key, value)?),
        "lang" => {
            let arg = require_arg(key, value)?;
            match arg {
                "en" | "ru" => QaCommand::Lang(arg.to_owned()),
                other => return Err(format!("Invalid lang '{other}' (expected en or ru)")),
            }
        }
        "resize" => {
            let arg = require_arg(key, value)?;
            let (width, height) = parse_size(arg)?;
            QaCommand::Resize { width, height }
        }
        "screenshot" => {
            let arg = require_arg(key, value)?;
            let path = PathBuf::from(arg);
            if !path.is_absolute() {
                return Err(format!("screenshot path must be absolute: '{arg}'"));
            }
            QaCommand::Screenshot(path)
        }
        "soundcloud_artist" => QaCommand::SoundCloudArtist,
        "soundcloud_album" => QaCommand::SoundCloudAlbum,
        "soundcloud_playlist" => QaCommand::SoundCloudPlaylist,
        "soundcloud_stations" => QaCommand::SoundCloudStations,
        "soundcloud_queue" => QaCommand::SoundCloudQueue,
        "focus_sc_access" | "focus_sc_refresh" => {
            reject_arg(key, value)?;
            if key == "focus_sc_access" { QaCommand::FocusSoundCloudAccess }
            else { QaCommand::FocusSoundCloudRefresh }
        }
        "wait_soundcloud" => QaCommand::WaitSoundCloud,
        "soundcloud_login" => QaCommand::SoundCloudLogin,
        "soundcloud_refresh" => QaCommand::SoundCloudRefresh,
        "queue_liked" => {
            reject_arg(key, value)?;
            QaCommand::QueueLiked
        }
        "perf_reset" => {
            reject_arg(key, value)?;
            QaCommand::PerfReset
        }
        "perf_report" => {
            let arg = require_arg(key, value)?;
            let path = PathBuf::from(arg);
            if !path.is_absolute() {
                return Err(format!("perf_report path must be absolute: '{arg}'"));
            }
            QaCommand::PerfReport(path)
        }
        "quit" => {
            reject_arg(key, value)?;
            QaCommand::Quit
        }
        other => return Err(format!("Unknown QA command '{other}'")),
    };

    Ok(Some(cmd))
}

/// Writes RGBA8 screenshot bytes (as returned by `iced::window::screenshot`) to a PNG file.
pub fn save_screenshot_png(
    path: impl AsRef<Path>,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err(format!("Invalid screenshot dimensions: {width}x{height}"));
    }
    let expected_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| format!("Screenshot dimensions overflow: {width}x{height}"))?;
    if rgba.len() != expected_len {
        return Err(format!(
            "Screenshot buffer size mismatch: got {} bytes, expected {expected_len} for {width}x{height} RGBA",
            rgba.len()
        ));
    }

    let path_ref = path.as_ref();
    if let Some(parent) = path_ref.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| {
                format!(
                    "Failed to create screenshot directory '{}': {err}",
                    parent.display()
                )
            })?;
        }
    }

    image::save_buffer(path_ref, rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|err| format!("Failed to save screenshot '{}': {err}", path_ref.display()))
}

fn require_arg<'a>(command: &str, value: Option<&'a str>) -> Result<&'a str, String> {
    match value {
        Some(v) if !v.is_empty() => Ok(v),
        _ => Err(format!("Command '{command}' requires an argument")),
    }
}

fn reject_arg(command: &str, value: Option<&str>) -> Result<(), String> {
    if value.is_some() {
        return Err(format!("Command '{command}' does not accept arguments"));
    }
    Ok(())
}

fn parse_u64_arg(command: &str, value: Option<&str>) -> Result<u64, String> {
    let arg = require_arg(command, value)?;
    arg.parse::<u64>()
        .map_err(|_| format!("Invalid integer for {command}: '{arg}'"))
}

fn parse_optional_index(command: &str, value: Option<&str>) -> Result<Option<usize>, String> {
    let arg = require_arg(command, value)?;
    if arg == "none" {
        return Ok(None);
    }
    let idx = arg
        .parse::<usize>()
        .map_err(|_| format!("Invalid index for {command}: '{arg}' (expected integer or none)"))?;
    Ok(Some(idx))
}

fn parse_page(arg: &str) -> Result<QaPage, String> {
    match arg {
        "home" => Ok(QaPage::Home),
        "new_releases" => Ok(QaPage::NewReleases),
        "liked" => Ok(QaPage::Liked),
        "local" => Ok(QaPage::Local),
        "my_wave" => Ok(QaPage::MyWave),
        "history" => Ok(QaPage::History),
        "library" => Ok(QaPage::Library),
        "settings" => Ok(QaPage::Settings),
        "equalizer" => Ok(QaPage::Equalizer),
        other => Err(format!("Invalid page '{other}'")),
    }
}

fn parse_panel(arg: &str) -> Result<QaPanel, String> {
    match arg {
        "lyrics" => Ok(QaPanel::Lyrics),
        "queue" => Ok(QaPanel::Queue),
        "close" => Ok(QaPanel::Close),
        other => Err(format!("Invalid panel '{other}'")),
    }
}

fn parse_lyrics_mode(arg: &str) -> Result<QaLyricsMode, String> {
    match arg {
        "synced" => Ok(QaLyricsMode::Synced),
        "static" => Ok(QaLyricsMode::Static),
        "comments" => Ok(QaLyricsMode::Comments),
        other => Err(format!("Invalid lyrics_mode '{other}'")),
    }
}

fn parse_sidebar(arg: &str) -> Result<QaSidebar, String> {
    match arg {
        "collapse" => Ok(QaSidebar::Collapse),
        "expand" => Ok(QaSidebar::Expand),
        other => Err(format!("Invalid sidebar action '{other}'")),
    }
}

fn parse_finite_f32(command: &str, arg: &str) -> Result<f32, String> {
    let val = arg
        .parse::<f32>()
        .map_err(|_| format!("Invalid number for {command}: '{arg}'"))?;
    if !val.is_finite() {
        return Err(format!("Value for {command} must be finite: '{arg}'"));
    }
    Ok(val)
}

fn parse_percent(command: &str, arg: &str) -> Result<f32, String> {
    let pct = parse_finite_f32(command, arg)?;
    if !(0.0..=100.0).contains(&pct) {
        return Err(format!(
            "Percent for {command} must be between 0 and 100: '{arg}'"
        ));
    }
    Ok(pct)
}

fn parse_size(arg: &str) -> Result<(u32, u32), String> {
    let (w_str, h_str) = arg
        .split_once('x')
        .or_else(|| arg.split_once('X'))
        .ok_or_else(|| format!("Invalid resize value '{arg}' (expected <w>x<h>)"))?;
    let width = w_str
        .trim()
        .parse::<u32>()
        .map_err(|_| format!("Invalid width in resize '{arg}'"))?;
    let height = h_str
        .trim()
        .parse::<u32>()
        .map_err(|_| format!("Invalid height in resize '{arg}'"))?;
    if width == 0 || height == 0 {
        return Err(format!("Resize dimensions must be > 0: '{arg}'"));
    }
    Ok((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn abs_test_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(name)
    }

    #[test]
    fn parses_every_supported_command() {
        let shot = abs_test_path("goymusic_qa_shot.png");
        let perf = abs_test_path("goymusic_qa_perf.json");
        let script = format!(
            "\
# Header comment

wait:250
wait_home:5000
wait_playing:8000
page:home
page:new_releases
page:liked
page:local
page:my_wave
page:history
page:library
page:settings
page:equalizer
panel:lyrics
panel:queue
panel:close
lyrics_mode:synced
lyrics_mode:static
lyrics_mode:comments
play_first_song
play_song_index:3
seek:0
seek:55.5
seek:100
open_first_album
open_first_playlist
open_first_artist
search:usedcvnt remix
toggle_equalizer
toggle_history_charts
scroll_queue:320.5
scroll_home:-120
focus_sc_access
focus_sc_refresh
scroll_settings:910
back
sidebar:collapse
sidebar:expand
hover_card:0
hover_card:none
hover_song:2
hover_song:none
hover_shelf:1
hover_shelf:none
hover_queue:4
hover_queue:none
hover_track:5
hover_track:none
lang:en
lang:ru
resize:1280x720
screenshot:{}
perf_report:{}
quit
",
            shot.display(),
            perf.display()
        );

        let commands = parse_script(&script).expect("valid script should parse");
        assert_eq!(
            commands,
            vec![
                QaCommand::Wait(250),
                QaCommand::WaitHome(5000),
                QaCommand::WaitPlaying(8000),
                QaCommand::Page(QaPage::Home),
                QaCommand::Page(QaPage::NewReleases),
                QaCommand::Page(QaPage::Liked),
                QaCommand::Page(QaPage::Local),
                QaCommand::Page(QaPage::MyWave),
                QaCommand::Page(QaPage::History),
                QaCommand::Page(QaPage::Library),
                QaCommand::Page(QaPage::Settings),
                QaCommand::Page(QaPage::Equalizer),
                QaCommand::Panel(QaPanel::Lyrics),
                QaCommand::Panel(QaPanel::Queue),
                QaCommand::Panel(QaPanel::Close),
                QaCommand::LyricsMode(QaLyricsMode::Synced),
                QaCommand::LyricsMode(QaLyricsMode::Static),
                QaCommand::LyricsMode(QaLyricsMode::Comments),
                QaCommand::PlayFirstSong,
                QaCommand::PlaySongIndex(3),
                QaCommand::SeekPercent(0.0),
                QaCommand::SeekPercent(55.5),
                QaCommand::SeekPercent(100.0),
                QaCommand::OpenFirstAlbum,
                QaCommand::OpenFirstPlaylist,
                QaCommand::OpenFirstArtist,
                QaCommand::Search("usedcvnt remix".to_owned()),
                QaCommand::ToggleEqualizer,
                QaCommand::ToggleHistoryCharts,
                QaCommand::ScrollQueue(320.5),
                QaCommand::ScrollHome(-120.0),
                QaCommand::FocusSoundCloudAccess,
                QaCommand::FocusSoundCloudRefresh,
                QaCommand::ScrollSettings(910.0),
                QaCommand::Back,
                QaCommand::Sidebar(QaSidebar::Collapse),
                QaCommand::Sidebar(QaSidebar::Expand),
                QaCommand::HoverCard(Some(0)),
                QaCommand::HoverCard(None),
                QaCommand::HoverSong(Some(2)),
                QaCommand::HoverSong(None),
                QaCommand::HoverShelf(Some(1)),
                QaCommand::HoverShelf(None),
                QaCommand::HoverQueue(Some(4)),
                QaCommand::HoverQueue(None),
                QaCommand::HoverTrack(Some(5)),
                QaCommand::HoverTrack(None),
                QaCommand::Lang("en".to_owned()),
                QaCommand::Lang("ru".to_owned()),
                QaCommand::Resize {
                    width: 1280,
                    height: 720,
                },
                QaCommand::Screenshot(shot),
                QaCommand::PerfReport(perf),
                QaCommand::Quit,
            ]
        );
    }

    #[test]
    fn ignores_comments_blank_lines_and_utf8_bom() {
        let script = "\u{feff}\n   # indented comment\r\n\t\r\n  page:home  \r\n# trailing";
        let commands = parse_script(script).expect("comments and blanks ignored");
        assert_eq!(commands, vec![QaCommand::Page(QaPage::Home)]);
    }

    #[test]
    fn preserves_windows_drive_colon_in_screenshot_path() {
        let cmd = parse_line("screenshot:C:\\Temp\\qa\\home.png")
            .expect("valid")
            .expect("non-empty");
        if cfg!(windows) {
            assert_eq!(
                cmd,
                QaCommand::Screenshot(PathBuf::from("C:\\Temp\\qa\\home.png"))
            );
        }
    }

    #[test]
    fn rejects_invalid_commands_and_arguments() {
        let invalid = [
            "unknown_cmd",
            "wait",
            "wait:abc",
            "wait:-1",
            "wait_home:",
            "wait_playing:nope",
            "page:discover",
            "panel:settings",
            "lyrics_mode:plain",
            "play_first_song:1",
            "play_song_index:-2",
            "play_song_index:two",
            "seek",
            "seek:",
            "seek:-0.1",
            "seek:100.1",
            "seek:NaN",
            "seek:inf",
            "seek:half",
            "open_first_album:0",
            "open_first_playlist:extra",
            "open_first_artist:1",
            "search",
            "search:   ",
            "toggle_equalizer:on",
            "toggle_history_charts:1",
            "scroll_queue",
            "scroll_queue:",
            "scroll_queue:abc",
            "scroll_queue:NaN",
            "scroll_settings:NaN",
            "focus_sc_access:extra",
            "focus_sc_refresh:extra",
            "back:extra",
            "scroll_home:inf",
            "scroll_home:down",
            "sidebar:toggle",
            "hover_card",
            "hover_card:",
            "hover_card:-1",
            "hover_card:first",
            "hover_song:abc",
            "hover_shelf:null",
            "hover_queue:",
            "hover_track:one",
            "lang:de",
            "resize:1280",
            "resize:0x720",
            "resize:1280x0",
            "resize:1280x720x2",
            "screenshot:",
            "screenshot:relative/shot.png",
            "perf_report:",
            "perf_report:relative/perf.json",
            "quit:now",
        ];

        for line in invalid {
            assert!(
                parse_line(line).is_err(),
                "expected error for invalid line: {line}"
            );
        }
    }

    #[test]
    fn script_errors_include_line_number() {
        let script = "# ok\n\npage:home\npage:bogus\n";
        let err = parse_script(script).expect_err("should fail on line 4");
        assert!(err.starts_with("Line 4:"), "unexpected error: {err}");
    }

    #[test]
    fn runner_advances_through_waits_screenshots_and_quit() {
        let shot = abs_test_path("goymusic_runner_test.png");
        let script = format!(
            "\
wait_home:500
page:home
wait:200
wait_playing:300
screenshot:{}
page:settings
quit
",
            shot.display()
        );
        let mut runner = QaRunner::from_script(&script).expect("valid runner");
        let t0 = Instant::now();

        // WaitHome blocks until home_ready becomes true.
        assert_eq!(runner.poll_next(t0, false, false), None);
        assert_eq!(runner.poll_next(t0 + Duration::from_millis(100), false, false), None);
        assert_eq!(
            runner.poll_next(t0 + Duration::from_millis(150), true, false),
            Some(QaCommand::Page(QaPage::Home))
        );

        // Wait(200) arms at t0 + 160 and holds until t0 + 360.
        assert_eq!(runner.poll_next(t0 + Duration::from_millis(160), true, false), None);
        assert_eq!(runner.poll_next(t0 + Duration::from_millis(359), true, false), None);

        // WaitPlaying(300) arms at t0 + 360 and times out at t0 + 660.
        assert_eq!(runner.poll_next(t0 + Duration::from_millis(360), true, false), None);
        assert_eq!(runner.poll_next(t0 + Duration::from_millis(659), true, false), None);
        assert_eq!(
            runner.poll_next(t0 + Duration::from_millis(660), true, false),
            Some(QaCommand::Screenshot(shot))
        );
        assert!(runner.take_warning().is_some());

        // Screenshot pauses progression until complete_screenshot() is called.
        assert_eq!(runner.poll_next(t0 + Duration::from_millis(700), true, true), None);
        runner.complete_screenshot();
        assert_eq!(
            runner.poll_next(t0 + Duration::from_millis(700), true, true),
            Some(QaCommand::Page(QaPage::Settings))
        );
        assert_eq!(
            runner.poll_next(t0 + Duration::from_millis(700), true, true),
            Some(QaCommand::Quit)
        );
        assert!(runner.is_finished());
        assert_eq!(runner.poll_next(t0 + Duration::from_millis(800), true, true), None);
    }

    #[test]
    fn explicit_tracks_reject_paths_and_stale_audio() {
        assert_eq!(parse_line("play_youtube:Ab-9C_DEf01").unwrap(), Some(QaCommand::PlayYoutube("Ab-9C_DEf01".into())));
        assert_eq!(parse_line("play_local:0").unwrap(), Some(QaCommand::PlayLocal(0)));
        assert_eq!(parse_line("cycle_repeat").unwrap(), Some(QaCommand::CycleRepeat));
        assert!(parse_line("cycle_repeat:1").is_err());
        for command in ["play_youtube:invalid", "play_youtube:1234567890/", "play_local:../track", "play_local:-1"] {
            assert!(parse_line(command).is_err());
        }
        let mut probe = PlaybackProbe::new(8);
        probe.presented(7);
        assert!(probe.first_audio_ms.is_none());
        assert!(!probe.ready(8));
        probe.presented(8);
        assert!(probe.ready(8));
        assert!(!probe.ready(9));
        probe.rejected = true;
        assert!(!probe.ready(8));
    }

    #[test]
    fn wait_playing_resumes_immediately_when_playing() {
        let mut runner =
            QaRunner::from_script("wait_playing:5000\npanel:lyrics").expect("valid runner");
        let t0 = Instant::now();
        assert_eq!(runner.poll_next(t0, true, false), None);
        assert_eq!(
            runner.poll_next(t0 + Duration::from_millis(50), true, true),
            Some(QaCommand::Panel(QaPanel::Lyrics))
        );
        assert_eq!(runner.take_warning(), None);
    }

    #[test]
    fn pop_next_drains_queue_in_order() {
        let mut runner =
            QaRunner::from_script("page:liked\npanel:queue\nquit").expect("valid runner");
        assert_eq!(runner.remaining(), 3);
        assert_eq!(runner.peek(), Some(&QaCommand::Page(QaPage::Liked)));
        assert_eq!(runner.pop_next(), Some(QaCommand::Page(QaPage::Liked)));
        assert_eq!(runner.pop_next(), Some(QaCommand::Panel(QaPanel::Queue)));
        assert!(!runner.is_finished());
        assert_eq!(runner.pop_next(), Some(QaCommand::Quit));
        assert!(runner.is_finished());
        assert_eq!(runner.pop_next(), None);
    }

    #[test]
    fn resolves_cli_arg_over_env_var() {
        let args = vec![
            "goymusic-native.exe".to_owned(),
            "--qa-script".to_owned(),
            "C:\\cli.qa".to_owned(),
        ];
        assert_eq!(
            resolve_script_path_from(&args, Some("C:\\env.qa")).unwrap(),
            Some(PathBuf::from("C:\\cli.qa"))
        );

        let args_eq = vec![
            "goymusic-native.exe".to_owned(),
            "--qa-script=C:\\eq.qa".to_owned(),
        ];
        assert_eq!(
            resolve_script_path_from(&args_eq, Some("C:\\env.qa")).unwrap(),
            Some(PathBuf::from("C:\\eq.qa"))
        );

        let args_none = vec!["goymusic-native.exe".to_owned()];
        assert_eq!(
            resolve_script_path_from(&args_none, Some("C:\\env.qa")).unwrap(),
            Some(PathBuf::from("C:\\env.qa"))
        );
        assert_eq!(
            resolve_script_path_from(&args_none, Some("   ")).unwrap(),
            None
        );
        assert_eq!(resolve_script_path_from(&args_none, None).unwrap(), None);

        let args_missing = vec!["goymusic-native.exe".to_owned(), "--qa-script".to_owned()];
        assert!(resolve_script_path_from(&args_missing, None).is_err());
    }

    #[test]
    fn save_screenshot_png_writes_valid_rgba_png() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("nested").join("shot.png");
        let rgba = vec![
            255, 0, 0, 255,
            0, 255, 0, 255,
            0, 0, 255, 255,
            255, 255, 255, 255,
        ];
        save_screenshot_png(&path, 2, 2, &rgba).expect("save png");
        let decoded = image::open(&path).expect("open saved png").to_rgba8();
        assert_eq!(decoded.dimensions(), (2, 2));
        assert_eq!(decoded.as_raw(), &rgba);

        assert!(save_screenshot_png(&path, 2, 2, &[0u8; 4]).is_err());
        assert!(save_screenshot_png(&path, 0, 2, &[]).is_err());
    }
}

pub(crate) fn p95_index(len: usize) -> usize {
    len.saturating_mul(95).div_ceil(100).saturating_sub(1)
}

#[test]
fn report_percentile_selects_the_nearest_rank_for_small_samples() {
    assert_eq!(p95_index(0), 0);
    assert_eq!(p95_index(1), 0);
    assert_eq!(p95_index(20), 18);
    assert_eq!(p95_index(100), 94);
    assert_eq!(p95_index(256), 243);
    assert!(QaRunner::from_script("perf_reset").is_ok());
    assert!(QaRunner::from_script("perf_reset:1").is_err());
}

use std::{env, fs, io::{self, Read}, path::PathBuf};
use serde::{Deserialize, Serialize};
use crate::appearance::Appearance;

pub const MIN_WINDOW_WIDTH: f32 = 1024.0;
pub const MIN_WINDOW_HEIGHT: f32 = 700.0;

/// Windows stores physical screen bounds; other platforms use pre-app logical units.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct WindowState {
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
    pub dpi: Option<u32>,
}

impl Default for WindowState {
    fn default() -> Self {
        Self { x: None, y: None, width: MIN_WINDOW_WIDTH, height: MIN_WINDOW_HEIGHT, maximized: false, dpi: None }
    }
}

impl WindowState {
    /// Non-Windows stored dimensions use logical units before application zoom.
    pub fn viewport(self, application_scale: f32) -> (f32, f32) {
        let scale = application_scale.max(0.01);
        (self.width / scale, self.height / scale)
    }

    pub fn set_viewport(&mut self, width: f32, height: f32, application_scale: f32) {
        let scale = application_scale.max(0.01);
        self.width = width * scale;
        self.height = height * scale;
    }

    pub fn sanitized(mut self) -> Self {
        let defaults = Self::default();
        self.width = if self.width.is_finite() {
            self.width.clamp(MIN_WINDOW_WIDTH, 32768.0)
        } else {
            defaults.width
        };
        self.height = if self.height.is_finite() {
            self.height.clamp(MIN_WINDOW_HEIGHT, 32768.0)
        } else {
            defaults.height
        };
        let valid_position = self.x.zip(self.y).is_some_and(|(x, y)| {
            x.is_finite() && y.is_finite() && x.abs() <= 1_000_000.0 && y.abs() <= 1_000_000.0
        });
        if !valid_position {
            self.x = None;
            self.y = None;
        }
        self.dpi = self.dpi.filter(|dpi| (48..=768).contains(dpi));
        self
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct RadioSources {
    pub youtube: bool,
    pub soundcloud: bool,
    pub yandex: bool,
}

impl Default for RadioSources {
    fn default() -> Self {
        Self { youtube: true, soundcloud: false, yandex: false }
    }
}

impl RadioSources {
    pub fn effective(self, soundcloud_enabled: bool, yandex_enabled: bool) -> Self {
        let soundcloud = self.soundcloud && soundcloud_enabled;
        let yandex = self.yandex && yandex_enabled;
        Self { youtube: self.youtube || !(soundcloud || yandex), soundcloud, yandex }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Preferences {
    pub privacy: crate::history_store::Privacy,
    pub nyan: bool,
    pub ambient: bool,
    pub volume: f32,
    pub normalization_enabled: bool,
    pub close_to_tray: bool,
    pub local_folder: Option<PathBuf>,
    pub yandex_enabled: bool,
    pub soundcloud_enabled: bool,
    pub radio_sources: RadioSources,
    pub sc_browser: Option<PathBuf>,
    pub sc_local_likes: bool,
    pub sidebar_collapsed: bool,
    pub search_history: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub wave_curated_moods: Vec<String>,
    pub window: WindowState,
    #[serde(flatten)]
    pub appearance: Appearance,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            privacy: Default::default(),
            nyan: true,
            ambient: true,
            volume: 0.75,
            normalization_enabled: true,
            close_to_tray: true,
            local_folder: None,
            yandex_enabled: false,
            soundcloud_enabled: false,
            radio_sources: RadioSources::default(),
            sc_browser: None,
            sc_local_likes: false,
            sidebar_collapsed: false,
            search_history: Vec::new(),
            wave_curated_moods: Vec::new(),
            window: WindowState::default(),
            appearance: Appearance::default(),
        }
    }
}

fn profile_path(name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    let base = env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    base.map(|p| p.join("GoyMusic-Native").join(name))
}

fn path() -> Option<PathBuf> { profile_path("appearance.json") }

pub fn equalizer_path() -> Option<PathBuf> { profile_path("equalizer.json") }

impl Preferences {
    pub fn new_profile() -> Self {
        Self {
            soundcloud_enabled: true,
            radio_sources: RadioSources { soundcloud: true, ..RadioSources::default() },
            ..Self::default()
        }
    }

    fn seed_from_electron(&mut self, sc: Option<&str>, ya: Option<&str>, volume: Option<&str>) {
        if let Some(flag @ ("1" | "0")) = sc {
            self.soundcloud_enabled = flag == "1";
            self.radio_sources.soundcloud = self.soundcloud_enabled;
        }
        if let Some(flag @ ("1" | "0")) = ya {
            self.yandex_enabled = flag == "1";
            self.radio_sources.yandex = self.yandex_enabled;
        }
        if let Some(gain) = volume.and_then(|s| s.parse::<f32>().ok()).filter(|n| (0.0..=1.0).contains(n)) {
            self.volume = gain;
        }
    }

    pub fn read() -> Self {
        let file = path();
        if file.as_ref().is_some_and(|p| matches!(p.try_exists(), Ok(false))) {
            let mut initial = Self::new_profile();
            if std::env::args_os().any(|arg| arg == "--from-electron")
                && env::var_os("GOYMUSIC_NATIVE_HANDOFF").as_deref() == Some(std::ffi::OsStr::new("1")) {
                let read = |key| env::var(key).ok();
                initial.seed_from_electron(read("GOYMUSIC_IMPORT_SC").as_deref(),
                    read("GOYMUSIC_IMPORT_YA").as_deref(), read("GOYMUSIC_IMPORT_VOLUME").as_deref());
            }
            return initial;
        }
        let mut saved = file.and_then(|p| fs::File::open(p).ok())
            .and_then(|file| serde_json::from_reader::<_, Self>(file.take(16384)).ok())
            .unwrap_or_default();
        saved.search_history.truncate(3);
        saved.wave_curated_moods.truncate(crate::discovery_view::WaveFilter::CURATE_POOL.len());
        saved.volume = saved.volume.clamp(0.0, 1.0);
        saved.window = saved.window.sanitized();
        saved
    }

    pub fn save(&self) -> io::Result<()> {
        let path = path().ok_or_else(|| io::Error::other("Preview settings folder is unavailable"))?;
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        crate::profile_writer::write_json(&mut temp, self)?;
        temp.persist(path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_switch_preserves_sources_and_muted_volume() {
        let mut prefs = Preferences::new_profile();
        prefs.seed_from_electron(Some("0"), Some("1"), Some("0"));
        assert!(!prefs.soundcloud_enabled && prefs.yandex_enabled);
        assert!(prefs.radio_sources.yandex && !prefs.radio_sources.soundcloud);
        prefs.seed_from_electron(None, None, Some("NaN"));
        assert_eq!(prefs.volume, 0.0);
    }

    #[test]
    fn normalization_preference_defaults_on_and_remembers_off() {
        let previous: Preferences = serde_json::from_str("{}").unwrap();
        assert!(previous.normalization_enabled);
        let prefs = Preferences { normalization_enabled: false, ..previous };
        let saved = serde_json::to_string(&prefs).unwrap();
        let restored: Preferences = serde_json::from_str(&saved).unwrap();
        assert!(!restored.normalization_enabled);
    }

    #[test]
    fn radio_sources_round_trip_and_respect_service_availability() {
        let enabled = RadioSources { youtube: false, soundcloud: true, yandex: true };
        let persisted = Preferences { radio_sources: enabled, ..Preferences::default() };
        let restored: Preferences = serde_json::from_slice(&serde_json::to_vec(&persisted).unwrap()).unwrap();
        assert_eq!(restored.radio_sources, enabled);
        assert_eq!(restored.radio_sources.effective(false, false), RadioSources::default());
        assert_eq!(restored.radio_sources.effective(true, false),
            RadioSources { youtube: false, soundcloud: true, yandex: false });
        let old: Preferences = serde_json::from_str(r#"{"soundcloud_enabled":true}"#).unwrap();
        assert_eq!(old.radio_sources, RadioSources::default());
    }

    #[test]
    fn defaults_match_deck_requirements() {
        let prefs = Preferences::default();
        assert!(prefs.nyan);
        assert!(prefs.ambient);
        assert_eq!(prefs.volume, 0.75);
        assert!(prefs.close_to_tray);
        assert_eq!(prefs.local_folder, None);
        assert!(!prefs.yandex_enabled);
        assert!(!prefs.soundcloud_enabled);
    }

    #[test]
    fn new_deck_has_both_sources_and_keeps_saved_opt_out() {
        let deck = Preferences::new_profile();
        assert!(deck.soundcloud_enabled && deck.radio_sources.soundcloud && deck.radio_sources.youtube);
        let previous: Preferences = serde_json::from_str(r#"{"soundcloud_enabled":false}"#).unwrap();
        assert!(!previous.soundcloud_enabled);
    }

    #[test]
    fn old_appearance_json_loads_with_new_defaults() {
        let prefs: Preferences = serde_json::from_str(
            r#"{"layout":"classic","volume":0.5,"ambient":false}"#,
        ).unwrap();
        assert!(prefs.nyan);
        assert!(!prefs.ambient);
        assert_eq!(prefs.volume, 0.5);
        assert!(prefs.close_to_tray);
        assert_eq!(prefs.local_folder, None);
        assert!(!prefs.yandex_enabled);
        assert!(!prefs.soundcloud_enabled);
    }

    #[test]
    fn window_restore_rejects_invalid_numbers_and_partial_positions() {
        let state = WindowState {
            x: Some(40.0),
            y: None,
            width: f32::NAN,
            height: f32::INFINITY,
            maximized: true,
            dpi: Some(0),
        }.sanitized();
        assert_eq!(state.x, None);
        assert_eq!(state.y, None);
        assert_eq!(state.width, WindowState::default().width);
        assert_eq!(state.height, WindowState::default().height);
        assert!(state.maximized);
        assert_eq!(state.dpi, None);

        let oversized = WindowState {
            width: 40000.0,
            height: 40000.0,
            ..WindowState::default()
        }.sanitized();
        assert_eq!(oversized.width, 32768.0);
        assert_eq!(oversized.height, 32768.0);
    }

    #[test]
    fn window_dimensions_roundtrip_application_zoom_without_changing_minimum() {
        let mut state = WindowState { width: 1536.0, height: 1050.0, ..WindowState::default() };
        assert_eq!(state.viewport(1.0), (1536.0, 1050.0));
        assert_eq!(state.viewport(1.5), (1024.0, 700.0));

        let (width, height) = state.viewport(1.5);
        state.set_viewport(width, height, 1.5);
        assert_eq!(state.width, 1536.0);
        assert_eq!(state.height, 1050.0);
        assert_eq!(state.sanitized().viewport(1.5), (1024.0, 700.0));
    }

    #[test]
    fn window_restore_preserves_negative_monitor_coordinates() {
        let state = WindowState { x: Some(-1920.0), y: Some(-120.0), ..WindowState::default() }.sanitized();
        assert_eq!(state.x, Some(-1920.0));
        assert_eq!(state.y, Some(-120.0));
        assert_eq!(state.width, 1024.0);
        assert_eq!(state.height, 700.0);
    }

    #[test]
    fn legacy_window_geometry_without_dpi_remains_readable() {
        let state: WindowState = serde_json::from_str(
            r#"{"x":-1900,"y":10,"width":1100,"height":720,"maximized":true}"#,
        ).unwrap();
        assert_eq!((state.x, state.y, state.width, state.height, state.dpi),
            (Some(-1900.0), Some(10.0), 1100.0, 720.0, None));
        assert!(state.maximized);
    }
}

use std::{fs, io::{self, Read}, path::Path, sync::LazyLock};

use serde::Serialize;

use crate::audio::dsp::{Band, BandType};

pub const MIN_FREQUENCY: f64 = 20.0;
pub const MAX_FREQUENCY: f64 = 20_000.0;
pub const DEFAULT_Q: f64 = 1.0;
const MAX_STATE_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct EqualizerPreset {
    pub id: String,
    pub name: String,
    pub bands: Vec<Band>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EqualizerState {
    pub active_id: Option<String>,
    pub bands: Vec<Band>,
    pub saved: Vec<EqualizerPreset>,
}

fn band(frequency: f64, gain: f64, kind: BandType, q: f64) -> Band {
    Band { frequency, gain, kind, q }
}

fn valid_band(band: &Band) -> bool {
    band.frequency.is_finite() && band.gain.is_finite() && band.q.is_finite()
        && band.coefficients(48_000).is_some()
}

pub fn builtin_presets() -> &'static [EqualizerPreset] {
    static PRESETS: LazyLock<Vec<EqualizerPreset>> = LazyLock::new(|| vec![
        EqualizerPreset {
            id: "builtin:flat".into(), name: "Flat".into(), bands: vec![
                band(120.0, 0.0, BandType::LowShelf, DEFAULT_Q),
                band(300.0, 0.0, BandType::Peaking, DEFAULT_Q),
                band(1000.0, 0.0, BandType::Peaking, DEFAULT_Q),
                band(3000.0, 0.0, BandType::Peaking, DEFAULT_Q),
                band(6000.0, 0.0, BandType::Peaking, DEFAULT_Q),
                band(10000.0, 0.0, BandType::HighShelf, DEFAULT_Q),
            ],
        },
        EqualizerPreset {
            id: "builtin:bass".into(), name: "Bass Boost".into(), bands: vec![
                band(120.0, 3.5, BandType::LowShelf, DEFAULT_Q),
                band(300.0, -1.0, BandType::Peaking, 0.9),
            ],
        },
        EqualizerPreset {
            id: "builtin:rock".into(), name: "Rock".into(), bands: vec![
                band(110.0, 2.0, BandType::LowShelf, DEFAULT_Q),
                band(350.0, -1.5, BandType::Peaking, 0.85),
                band(3000.0, 1.5, BandType::Peaking, DEFAULT_Q),
                band(9000.0, 1.5, BandType::HighShelf, DEFAULT_Q),
            ],
        },
        EqualizerPreset {
            id: "builtin:vocals".into(), name: "Vocal Focus".into(), bands: vec![
                band(120.0, -2.0, BandType::LowShelf, DEFAULT_Q),
                band(300.0, -1.0, BandType::Peaking, DEFAULT_Q),
                band(2500.0, 2.0, BandType::Peaking, 0.8),
            ],
        },
        EqualizerPreset {
            id: "builtin:warm".into(), name: "Warm".into(), bands: vec![
                band(220.0, 1.5, BandType::Peaking, 0.7),
                band(6000.0, -2.0, BandType::HighShelf, DEFAULT_Q),
            ],
        },
    ]);
    &PRESETS
}

pub fn flat_preset() -> &'static EqualizerPreset {
    &builtin_presets()[0]
}

fn saved_preset(name: String, bands: Vec<Band>) -> EqualizerPreset {
    EqualizerPreset { id: format!("saved:{name}"), name, bands }
}

impl Default for EqualizerState {
    fn default() -> Self {
        Self {
            active_id: Some(flat_preset().id.clone()),
            bands: flat_preset().bands.clone(),
            saved: Vec::new(),
        }
    }
}

impl EqualizerState {
    pub fn apply_preset(&mut self, preset: &EqualizerPreset) {
        if !preset.bands.iter().all(valid_band) { return; }
        self.bands.clone_from(&preset.bands);
        self.active_id = Some(preset.id.clone());
    }

    pub fn save_preset(&mut self, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() || self.saved.iter().any(|preset| preset.name == name)
            || !self.bands.iter().all(valid_band)
        {
            return false;
        }
        let preset = saved_preset(name.to_owned(), self.bands.clone());
        self.active_id = Some(preset.id.clone());
        self.saved.push(preset);
        true
    }

    pub fn delete_preset(&mut self, id: &str) {
        let previous_len = self.saved.len();
        self.saved.retain(|preset| preset.id != id);
        if self.saved.len() != previous_len && self.active_id.as_deref() == Some(id) {
            self.active_id = None;
        }
    }

    pub fn set_band(
        &mut self,
        index: usize,
        gain: f64,
        frequency: Option<f64>,
        kind: Option<BandType>,
        q: Option<f64>,
    ) {
        let Some(previous) = self.bands.get(index).copied() else { return };
        let updated = Band {
            gain,
            frequency: frequency.unwrap_or(previous.frequency),
            kind: kind.unwrap_or(previous.kind),
            q: q.unwrap_or(previous.q),
        };
        if updated == previous || !valid_band(&updated) { return; }
        self.bands[index] = updated;
        self.active_id = None;
    }

    pub fn add_band(&mut self, frequency: f64, gain: f64) {
        if !frequency.is_finite() || !gain.is_finite() { return; }
        self.bands.push(band(
            frequency.clamp(MIN_FREQUENCY, MAX_FREQUENCY),
            gain,
            BandType::Peaking,
            DEFAULT_Q,
        ));
        self.active_id = None;
    }

    pub fn remove_band(&mut self, index: usize) {
        if index < self.bands.len() {
            self.bands.remove(index);
            self.active_id = None;
        }
    }

    pub fn read(path: &Path) -> Self {
        let mut bytes = Vec::new();
        let Ok(file) = fs::File::open(path) else { return Self::default() };
        if file.take(MAX_STATE_BYTES as u64 + 1).read_to_end(&mut bytes).is_err()
            || bytes.len() > MAX_STATE_BYTES
        {
            return Self::default();
        }
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            return Self::default();
        };
        Self::from_json(&value)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if !self.bands.iter().all(valid_band)
            || !self.saved.iter().all(|preset| preset.bands.iter().all(valid_band))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Equalizer contains invalid DSP parameters",
            ));
        }
        let dir = path.parent().filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        crate::profile_writer::write_json(&mut temp, &EqualizerDto::from_state(self))?;
        temp.persist(path)?;
        Ok(())
    }

    fn from_json(value: &serde_json::Value) -> Self {
        let saved: Vec<EqualizerPreset> = value.get("saved").and_then(serde_json::Value::as_array)
            .map(|records| records.iter().filter_map(|record| {
                let name = record.get("name")?.as_str()?.to_owned();
                let bands = read_bands(record.get("bands")?)?;
                // Старый selector добавлял этот пустой встроенный элемент в библиотеку.
                if record.get("id").and_then(serde_json::Value::as_str).is_none()
                    && name == "Flat" && bands.is_empty()
                {
                    return None;
                }
                Some(saved_preset(name, bands))
            }).collect())
            .unwrap_or_default();

        match value.get("selection") {
            Some(serde_json::Value::String(id)) => {
                let preset = builtin_presets().iter().find(|preset| &preset.id == id)
                    .or_else(|| saved.iter().find(|preset| &preset.id == id));
                match preset {
                    Some(preset) => Self {
                        active_id: Some(preset.id.clone()),
                        bands: preset.bands.clone(),
                        saved,
                    },
                    None => Self { saved, ..Self::default() },
                }
            }
            Some(selection @ serde_json::Value::Array(_)) => match read_bands(selection) {
                Some(bands) => Self { active_id: None, bands, saved },
                None => Self { saved, ..Self::default() },
            },
            _ => Self { saved, ..Self::default() },
        }
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum BandTypeDto {
    LowShelf,
    Peaking,
    HighShelf,
}

#[derive(Serialize)]
struct BandDto {
    frequency: f64,
    gain: f64,
    #[serde(rename = "type")]
    kind: BandTypeDto,
    #[serde(rename = "Q")]
    q: f64,
}

impl From<BandType> for BandTypeDto {
    fn from(kind: BandType) -> Self {
        match kind {
            BandType::LowShelf => Self::LowShelf,
            BandType::Peaking => Self::Peaking,
            BandType::HighShelf => Self::HighShelf,
        }
    }
}

impl From<&Band> for BandDto {
    fn from(band: &Band) -> Self {
        Self { frequency: band.frequency, gain: band.gain, kind: band.kind.into(), q: band.q }
    }
}

fn read_bands(value: &serde_json::Value) -> Option<Vec<Band>> {
    value.as_array()?.iter().map(|value| {
        let frequency = value.get("frequency")?.as_f64()?;
        let gain = value.get("gain")?.as_f64()?;
        let kind = match value.get("type")?.as_str()? {
            "lowshelf" => BandType::LowShelf,
            "peaking" => BandType::Peaking,
            "highshelf" => BandType::HighShelf,
            _ => return None,
        };
        let q = value.get("Q").and_then(serde_json::Value::as_f64)
            .filter(|q| q.is_finite()).unwrap_or(DEFAULT_Q);
        (frequency.is_finite() && gain.is_finite()).then_some(Band { frequency, gain, kind, q })
    }).collect()
}

#[derive(Serialize)]
#[serde(untagged)]
enum SelectionDto {
    Id(String),
    Bands(Vec<BandDto>),
}

#[derive(Serialize)]
struct SavedPresetDto {
    id: Option<String>,
    name: String,
    bands: Vec<BandDto>,
}

#[derive(Serialize)]
struct EqualizerDto {
    saved: Vec<SavedPresetDto>,
    selection: Option<SelectionDto>,
}

impl EqualizerDto {
    fn from_state(state: &EqualizerState) -> Self {
        let selection = match &state.active_id {
            Some(id) => SelectionDto::Id(id.clone()),
            None => SelectionDto::Bands(state.bands.iter().map(BandDto::from).collect()),
        };
        let saved = state.saved.iter().map(|preset| SavedPresetDto {
            id: Some(preset.id.clone()),
            name: preset.name.clone(),
            bands: preset.bands.iter().map(BandDto::from).collect(),
        }).collect();
        Self { saved, selection: Some(selection) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_match_reference() {
        let presets = builtin_presets();
        assert_eq!(presets.iter().map(|preset| preset.id.as_str()).collect::<Vec<_>>(), [
            "builtin:flat", "builtin:bass", "builtin:rock", "builtin:vocals", "builtin:warm",
        ]);
        assert_eq!(presets[0].bands, [
            band(120.0, 0.0, BandType::LowShelf, 1.0),
            band(300.0, 0.0, BandType::Peaking, 1.0),
            band(1000.0, 0.0, BandType::Peaking, 1.0),
            band(3000.0, 0.0, BandType::Peaking, 1.0),
            band(6000.0, 0.0, BandType::Peaking, 1.0),
            band(10000.0, 0.0, BandType::HighShelf, 1.0),
        ]);
        assert_eq!(presets[1].bands, [
            band(120.0, 3.5, BandType::LowShelf, 1.0),
            band(300.0, -1.0, BandType::Peaking, 0.9),
        ]);
        assert_eq!(presets[2].bands, [
            band(110.0, 2.0, BandType::LowShelf, 1.0),
            band(350.0, -1.5, BandType::Peaking, 0.85),
            band(3000.0, 1.5, BandType::Peaking, 1.0),
            band(9000.0, 1.5, BandType::HighShelf, 1.0),
        ]);
        assert_eq!(presets[3].bands, [
            band(120.0, -2.0, BandType::LowShelf, 1.0),
            band(300.0, -1.0, BandType::Peaking, 1.0),
            band(2500.0, 2.0, BandType::Peaking, 0.8),
        ]);
        assert_eq!(presets[4].bands, [
            band(220.0, 1.5, BandType::Peaking, 0.7),
            band(6000.0, -2.0, BandType::HighShelf, 1.0),
        ]);
    }

    #[test]
    fn edits_and_deletion_preserve_custom_semantics() {
        let mut state = EqualizerState::default();
        state.set_band(1, 2.0, None, None, Some(2.7));
        assert_eq!(state.active_id, None);
        assert_eq!(state.bands[1].q, 2.7);
        state.add_band(30_000.0, -3.0);
        assert_eq!(state.bands.last().unwrap().frequency, MAX_FREQUENCY);
        state.remove_band(0);
        assert_eq!(state.bands.len(), 6);

        assert!(state.save_preset("  My preset  "));
        assert!(!state.save_preset("My preset"));
        assert!(!state.save_preset("   "));
        let id = state.active_id.clone().unwrap();
        let bands = state.bands.clone();
        state.delete_preset(&id);
        assert_eq!(state.active_id, None);
        assert_eq!(state.bands, bands);
        assert!(state.saved.is_empty());
    }

    #[test]
    fn active_and_custom_selection_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profile").join("equalizer.json");
        let mut state = EqualizerState::default();
        assert!(state.save_preset("Rock"));
        state.save(&path).unwrap();
        assert_eq!(EqualizerState::read(&path), state);

        state.set_band(0, -2.0, None, None, None);
        state.save(&path).unwrap();
        let restored = EqualizerState::read(&path);
        assert_eq!(restored, state);
        assert_eq!(restored.active_id, None);
    }

    #[test]
    fn read_is_bounded_and_old_bands_get_default_q() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("equalizer.json");
        fs::write(&path, vec![b' '; MAX_STATE_BYTES + 1]).unwrap();
        assert_eq!(EqualizerState::read(&path), EqualizerState::default());

        fs::write(&path, r#"{
            "saved":[{"name":"Rock","bands":[{"frequency":140,"gain":-2.5,"type":"lowshelf"}]}],
            "selection":"saved:Rock"
        }"#).unwrap();
        let restored = EqualizerState::read(&path);
        assert_eq!(restored.active_id.as_deref(), Some("saved:Rock"));
        assert_eq!(restored.bands[0].q, DEFAULT_Q);
    }

    #[test]
    fn malformed_presets_and_selection_do_not_discard_valid_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("equalizer.json");
        let mut value = serde_json::json!({
            "saved": [
                {"name":"Rock","bands":[
                    {"frequency":140,"gain":-2.5,"type":"lowshelf","Q":null},
                    {"frequency":450,"gain":1,"type":"peaking","Q":"wide"}
                ]},
                {"name":"Bad type","bands":[
                    {"frequency":100,"gain":1,"type":"unknown"}
                ]},
                {"bands":[]},
                {"name":"Missing bands"},
                {"name":"Numeric","bands":[
                    {"frequency":200,"gain":1,"type":"peaking","Q":2.7}
                ]}
            ],
            "selection": "saved:Rock"
        });
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        let restored = EqualizerState::read(&path);
        assert_eq!(restored.saved.iter().map(|preset| preset.name.as_str()).collect::<Vec<_>>(), [
            "Rock", "Numeric",
        ]);
        assert_eq!(restored.active_id.as_deref(), Some("saved:Rock"));
        assert!(restored.bands.iter().all(|band| band.q == DEFAULT_Q));
        assert_eq!(restored.saved[1].bands[0].q, 2.7);

        value["selection"] = serde_json::json!([
            {"frequency":100,"gain":1,"type":"unknown"}
        ]);
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        let restored = EqualizerState::read(&path);
        assert_eq!(restored.active_id.as_deref(), Some("builtin:flat"));
        assert_eq!(restored.bands, flat_preset().bands);
        assert_eq!(restored.saved.len(), 2);
    }

    #[test]
    fn invalid_dsp_parameters_are_rejected_without_data_loss() {
        let mut state = EqualizerState::default();
        let original = state.clone();
        state.set_band(0, f64::NAN, None, None, None);
        state.set_band(0, f64::MAX, None, None, None);
        state.set_band(0, 1.0, None, None, Some(f64::INFINITY));
        state.set_band(1, 1.0, None, None, Some(0.0));
        state.set_band(1, 1.0, None, None, Some(f64::MIN_POSITIVE));
        state.add_band(f64::NAN, 1.0);
        state.add_band(100.0, f64::INFINITY);
        state.apply_preset(&EqualizerPreset {
            id: "saved:invalid".into(),
            name: "Invalid".into(),
            bands: vec![band(100.0, f64::NAN, BandType::Peaking, DEFAULT_Q)],
        });
        assert_eq!(state, original);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("equalizer.json");
        fs::write(&path, b"keep").unwrap();
        state.bands[0].gain = f64::MAX;
        let error = state.save(&path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read(&path).unwrap(), b"keep");
    }
}

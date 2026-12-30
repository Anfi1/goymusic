use iced::Color;
use serde::{Deserialize, Deserializer, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum SidebarStyle {
    #[default]
    New,
    Classic,
}

impl SidebarStyle {
    pub const ALL: [Self; 2] = [Self::New, Self::Classic];

    pub const fn classic() -> Self { Self::Classic }

    pub const fn label(self) -> &'static str {
        match self {
            Self::New => "New",
            Self::Classic => "Classic",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(try_from = "u16", into = "u16")]
pub enum InterfaceScale {
    #[default]
    Percent100,
    Percent110,
    Percent125,
    Percent150,
}

impl InterfaceScale {
    pub const ALL: [Self; 4] = [
        Self::Percent100,
        Self::Percent110,
        Self::Percent125,
        Self::Percent150,
    ];

    pub const fn percent(self) -> u16 {
        match self {
            Self::Percent100 => 100,
            Self::Percent110 => 110,
            Self::Percent125 => 125,
            Self::Percent150 => 150,
        }
    }

    pub fn factor(self) -> f32 { self.percent() as f32 / 100.0 }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Percent100 => "100%",
            Self::Percent110 => "110%",
            Self::Percent125 => "125%",
            Self::Percent150 => "150%",
        }
    }
}

impl TryFrom<u16> for InterfaceScale {
    type Error = &'static str;

    fn try_from(percent: u16) -> Result<Self, Self::Error> {
        match percent {
            100 => Ok(Self::Percent100),
            110 => Ok(Self::Percent110),
            125 => Ok(Self::Percent125),
            150 => Ok(Self::Percent150),
            _ => Err("interface scale must be 100, 110, 125, or 150"),
        }
    }
}

impl From<InterfaceScale> for u16 {
    fn from(scale: InterfaceScale) -> Self { scale.percent() }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum DeckDimming {
    Light,
    Dim,
    #[default]
    Original,
}

impl DeckDimming {
    pub const ALL: [Self; 3] = [Self::Light, Self::Dim, Self::Original];

    pub const fn surface_alpha(self, light: f32, dim: f32, original: f32) -> f32 {
        match self {
            Self::Light => light,
            Self::Dim => dim,
            Self::Original => original,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::Dim => "Darker",
            Self::Original => "Like Classic",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum TransitionSpeed {
    #[default]
    #[serde(rename = "ultra", alias = "ultrafast")]
    UltraFast,
    Fast,
    Medium,
    Slow,
}

impl TransitionSpeed {
    pub const ALL: [Self; 4] = [Self::UltraFast, Self::Fast, Self::Medium, Self::Slow];

    pub const fn millis(self) -> u64 {
        match self {
            Self::UltraFast => 120,
            Self::Fast => 260,
            Self::Medium => 305,
            Self::Slow => 350,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::UltraFast => "Ultra fast",
            Self::Fast => "Fast",
            Self::Medium => "Medium",
            Self::Slow => "Slow",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum PlaybackTimeMode {
    #[default]
    Right,
    Tooltip,
}

impl PlaybackTimeMode {
    pub const ALL: [Self; 2] = [Self::Right, Self::Tooltip];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Right => "Right side",
            Self::Tooltip => "At cursor",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    En,
    Ru,
}

impl Language {
    pub const ALL: [Self; 2] = [Self::En, Self::Ru];

    pub const fn label(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Ru => "Русский",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum WindowMaterial {
    #[default]
    Mica,
    Acrylic,
    Solid,
}

impl WindowMaterial {
    pub const ALL: [Self; 3] = [Self::Mica, Self::Acrylic, Self::Solid];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Mica => "Mica",
            Self::Acrylic => "Acrylic",
            Self::Solid => "Solid",
        }
    }
}

/// Единая палитра Deck из `src/styles/theme.css`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeckPalette {
    pub floor: Color,
    pub crust: Color,
    pub base: Color,
    pub mantle: Color,
    pub raised: Color,
    pub scrim: Color,
    pub panel_alpha: f32,
    pub main_alpha: f32,
    pub player_alpha: f32,
    pub text_main: Color,
    pub text_sub: Color,
    pub text_dim: Color,
    pub accent: Color,
    pub accent_hover: Color,
    pub on_accent: Color,
    pub border: Color,
    pub border_subtle: Color,
    pub danger: Color,
    pub success: Color,
    pub warning: Color,
    pub badge_top: Color,
    pub brand_soundcloud: Color,
    pub brand_youtube: Color,
    pub brand_yandex: Color,
    cover_color: Option<Color>,
}

fn mix_rgb(base: Color, other: Color, weight: f32) -> Color {
    let remaining = 1.0 - weight;
    Color::from_rgb(
        base.r * remaining + other.r * weight,
        base.g * remaining + other.g * weight,
        base.b * remaining + other.b * weight,
    )
}

impl DeckPalette {
    pub const fn for_dimming(dimming: DeckDimming) -> Self {
        let (crust, base, mantle, raised, scrim, panel_alpha, main_alpha, player_alpha, text_main, text_sub, text_dim) =
            match dimming {
                DeckDimming::Light => (
                    Color::from_rgb8(0x13, 0x15, 0x16),
                    Color::from_rgb8(0x17, 0x19, 0x1a),
                    Color::from_rgb8(0x21, 0x24, 0x25),
                    Color::from_rgb8(0x2a, 0x2d, 0x2d),
                    Color::from_rgb8(0x17, 0x19, 0x1a),
                    0.12,
                    0.20,
                    0.30,
                    Color::from_rgb8(0xe9, 0xeb, 0xea),
                    Color::from_rgb8(0xc9, 0xcf, 0xcc),
                    Color::from_rgb8(0xb3, 0xbb, 0xb8),
                ),
                DeckDimming::Dim => (
                    Color::from_rgb8(0x14, 0x15, 0x15),
                    Color::from_rgb8(0x18, 0x19, 0x19),
                    Color::from_rgb8(0x21, 0x23, 0x23),
                    Color::from_rgb8(0x29, 0x2b, 0x2b),
                    Color::from_rgb8(0x0b, 0x0c, 0x0c),
                    0.24,
                    0.30,
                    0.42,
                    Color::from_rgb8(0xe2, 0xe4, 0xe3),
                    Color::from_rgb8(0xba, 0xc0, 0xbd),
                    Color::from_rgb8(0x9d, 0xa5, 0xa1),
                ),
                DeckDimming::Original => (
                    Color::from_rgb8(0x14, 0x14, 0x14),
                    Color::from_rgb8(0x19, 0x19, 0x19),
                    Color::from_rgb8(0x21, 0x21, 0x21),
                    Color::from_rgb8(0x28, 0x28, 0x28),
                    Color::BLACK,
                    0.35,
                    0.40,
                    0.55,
                    Color::from_rgb8(0xdc, 0xdc, 0xdc),
                    Color::from_rgb8(0xb2, 0xb2, 0xb2),
                    Color::from_rgb8(0x99, 0x99, 0x99),
                ),
            };
        Self {
            floor: match dimming {
                DeckDimming::Original => base,
                DeckDimming::Dim => Color::from_rgb8(0x28, 0x2c, 0x2b),
                DeckDimming::Light => Color::from_rgb8(0x36, 0x3e, 0x3c),
            },
            crust,
            base,
            mantle,
            raised,
            scrim,
            panel_alpha,
            main_alpha,
            player_alpha,
            text_main,
            text_sub,
            text_dim,
            accent: Color::from_rgb8(0xa6, 0xd5, 0xc6),
            accent_hover: Color::from_rgb8(0xbe, 0xe4, 0xd8),
            on_accent: Color::from_rgb8(0x15, 0x1a, 0x18),
            border: Color::from_rgba(1.0, 1.0, 1.0, 0.10),
            border_subtle: Color::from_rgba(1.0, 1.0, 1.0, 0.05),
            danger: Color::from_rgb8(0xf3, 0x8b, 0xa8),
            success: Color::from_rgb8(0xa6, 0xe3, 0xa1),
            warning: Color::from_rgb8(0xf9, 0xe2, 0xaf),
            badge_top: Color::from_rgb8(0xff, 0x5f, 0x57),
            brand_soundcloud: Color::from_rgb8(0xff, 0x55, 0x00),
            brand_youtube: Color::from_rgb8(0xff, 0x00, 0x00),
            brand_yandex: Color::from_rgb8(0xff, 0xee, 0x00),
            cover_color: None,
        }
    }

    pub fn with_cover_rgb(mut self, rgb: Option<[u8; 3]>) -> Self {
        self.cover_color = rgb.map(|[r, g, b]| Color::from_rgb8(r, g, b));
        self
    }

    fn ink(self) -> Color {
        self.cover_color.unwrap_or(self.accent)
    }

    pub fn row_highlight(self, selected: bool) -> Color {
        Color {
            a: if selected { 0.21 } else { 0.19 },
            ..mix_rgb(self.accent, self.ink(), 0.42)
        }
    }

    pub fn popover(self) -> Color {
        mix_rgb(self.mantle, self.ink(), 0.16)
    }

    pub fn sheet(self) -> Color {
        let art_average = self.cover_color.map(|color| mix_rgb(Color::BLACK, color, 0.5));
        let wash = mix_rgb(self.floor, art_average.unwrap_or(self.floor), 0.48);
        mix_rgb(wash, self.scrim, self.main_alpha)
    }

    pub const fn scrim_panel(self) -> Color {
        Color { a: self.panel_alpha, ..self.scrim }
    }

    pub fn panel_divider(self) -> Color {
        // Между панелями остается зазор в один пиксель. Линия должна лежать на той же подложке.
        let panel = self.scrim_panel();
        let line = self.border_subtle;
        let underneath = panel.a * (1.0 - line.a);
        let alpha = line.a + underneath;
        let mut color = mix_rgb(panel, line, line.a / alpha.max(f32::EPSILON));
        color.a = alpha;
        color
    }

    pub const fn scrim_main(self) -> Color {
        Color { a: self.main_alpha, ..self.scrim }
    }

    pub const fn scrim_player(self) -> Color {
        Color { a: self.player_alpha, ..self.scrim }
    }

    pub const fn accent_soft(self) -> Color {
        Color { a: 0.12, ..self.accent }
    }

    pub const fn hover(self) -> Color {
        Color { a: 0.12, ..self.accent }
    }
}

// Старые конфиги могли содержать `"sidebar_buttons": null` (раньше было Option<SidebarStyle>).
fn deserialize_sidebar_buttons<'de, D>(deserializer: D) -> Result<SidebarStyle, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<SidebarStyle>::deserialize(deserializer)?.unwrap_or(SidebarStyle::Classic))
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Appearance {
    #[serde(deserialize_with = "deserialize_sidebar_buttons")]
    pub sidebar_buttons: SidebarStyle,
    pub sidebar_width: SidebarStyle,
    pub deck_dimming: DeckDimming,
    pub transition_speed: TransitionSpeed,
    pub playback_time: PlaybackTimeMode,
    pub interface_scale: InterfaceScale,
    pub window_material: WindowMaterial,
    pub language: Language,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            sidebar_buttons: SidebarStyle::Classic,
            sidebar_width: SidebarStyle::New,
            deck_dimming: DeckDimming::Original,
            transition_speed: TransitionSpeed::UltraFast,
            playback_time: PlaybackTimeMode::Right,
            interface_scale: InterfaceScale::Percent100,
            window_material: WindowMaterial::Mica,
            language: Language::En,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShellMetrics {
    pub title_height: f32,
    pub player_height: f32,
    pub sidebar_width: f32,
    pub right_panel_width: f32,
    pub right_panel_overlay: bool,
}

impl Appearance {
    pub const fn palette(&self) -> DeckPalette {
        DeckPalette::for_dimming(self.deck_dimming)
    }

    pub fn metrics(&self, effective_width: f32, collapsed: bool) -> ShellMetrics {
        let narrow = effective_width <= 899.0;
        let sidebar_width = match (self.sidebar_width, collapsed) {
            (SidebarStyle::Classic, true) => 72.0,
            (SidebarStyle::New, true) => 58.0,
            (SidebarStyle::Classic, false) => 200.0,
            (SidebarStyle::New, false) => (effective_width * 0.17).clamp(176.0, 212.0),
        };
        ShellMetrics {
            title_height: 32.0,
            player_height: if narrow { 104.0 } else { 88.0 },
            sidebar_width,
            right_panel_width: (effective_width * 0.22).clamp(248.0, 320.0),
            right_panel_overlay: narrow,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preferences::{Preferences, WindowState};

    #[test]
    fn defaults_match_deck_reference_screenshot() {
        let appearance = Appearance::default();
        assert_eq!(appearance.sidebar_buttons, SidebarStyle::Classic);
        assert_eq!(appearance.sidebar_width, SidebarStyle::New);
        assert_eq!(appearance.deck_dimming, DeckDimming::Original);
        assert_eq!(appearance.transition_speed, TransitionSpeed::UltraFast);
        assert_eq!(appearance.playback_time, PlaybackTimeMode::Right);
        assert_eq!(appearance.interface_scale, InterfaceScale::Percent100);
        assert_eq!(appearance.window_material, WindowMaterial::Mica);
        assert_eq!(appearance.language, Language::En);
    }

    #[test]
    fn legacy_preferences_ignore_layout_and_null_sidebar_buttons() {
        let prefs: Preferences = serde_json::from_str(
            r#"{"layout":"classic","sidebar_buttons":null,"nyan":false,"ambient":false,"volume":0.4}"#,
        ).unwrap();

        assert!(!prefs.nyan);
        assert!(!prefs.ambient);
        assert_eq!(prefs.volume, 0.4);
        assert!(prefs.close_to_tray);
        assert_eq!(prefs.local_folder, None);
        assert!(!prefs.yandex_enabled);
        assert!(!prefs.soundcloud_enabled);
        assert_eq!(prefs.appearance, Appearance::default());
        assert_eq!(prefs.appearance.sidebar_buttons, SidebarStyle::Classic);
        assert_eq!(prefs.appearance.sidebar_width, SidebarStyle::New);
        assert_eq!(prefs.appearance.deck_dimming, DeckDimming::Original);
        assert_eq!(prefs.appearance.transition_speed, TransitionSpeed::UltraFast);
        assert_eq!(prefs.appearance.playback_time, PlaybackTimeMode::Right);
        assert_eq!(prefs.appearance.interface_scale, InterfaceScale::Percent100);
        assert_eq!(prefs.appearance.language, Language::En);
    }

    #[test]
    fn appearance_json_roundtrips_all_fields() {
        let prefs = Preferences {
            privacy: Default::default(),
            nyan: true,
            ambient: false,
            volume: 0.6,
            normalization_enabled: true,
            close_to_tray: false,
            local_folder: Some(std::path::PathBuf::from("D:/Music")),
            yandex_enabled: true,
            soundcloud_enabled: true,
            radio_sources: crate::preferences::RadioSources::default(),
            sc_browser: None,
            sc_local_likes: false,
            sidebar_collapsed: false,
            search_history: Vec::new(),
            wave_curated_moods: Vec::new(),
            window: WindowState::default(),
            appearance: Appearance {
                sidebar_buttons: SidebarStyle::New,
                sidebar_width: SidebarStyle::Classic,
                deck_dimming: DeckDimming::Dim,
                transition_speed: TransitionSpeed::Medium,
                playback_time: PlaybackTimeMode::Tooltip,
                interface_scale: InterfaceScale::Percent125,
                window_material: WindowMaterial::Acrylic,
                language: Language::Ru,
            },
        };

        let json = serde_json::to_value(&prefs).unwrap();
        assert!(json.get("layout").is_none());
        assert_eq!(json["nyan"], true);
        assert_eq!(json["ambient"], false);
        assert_eq!(json["volume"].as_f64().unwrap() as f32, prefs.volume);
        assert_eq!(json["close_to_tray"], false);
        assert_eq!(json["local_folder"], "D:/Music");
        assert_eq!(json["yandex_enabled"], true);
        assert_eq!(json["soundcloud_enabled"], true);
        assert_eq!(json["sidebar_buttons"], "new");
        assert_eq!(json["sidebar_width"], "classic");
        assert_eq!(json["deck_dimming"], "dim");
        assert_eq!(json["transition_speed"], "medium");
        assert_eq!(json["playback_time"], "tooltip");
        assert_eq!(json["interface_scale"], 125);
        assert_eq!(json["window_material"], "acrylic");
        assert_eq!(json["language"], "ru");
        assert_eq!(serde_json::from_value::<Preferences>(json).unwrap(), prefs);
    }

    #[test]
    fn deck_metrics_match_reference_at_overlay_boundary() {
        let appearance = Appearance::default();
        let narrow = appearance.metrics(899.0, false);
        assert_eq!(narrow.title_height, 32.0);
        assert_eq!(narrow.player_height, 104.0);
        assert_eq!(narrow.right_panel_width, 248.0);
        assert!(narrow.right_panel_overlay);

        let wide = appearance.metrics(900.0, false);
        assert_eq!(wide.title_height, 32.0);
        assert_eq!(wide.player_height, 88.0);
        assert!(!wide.right_panel_overlay);
    }

    #[test]
    fn deck_right_panel_uses_independent_css_clamp() {
        let appearance = Appearance::default();
        assert_eq!(appearance.metrics(1127.0, false).right_panel_width, 248.0);
        assert_eq!(appearance.metrics(1200.0, false).right_panel_width, 264.0);
        assert_eq!(appearance.metrics(1455.0, false).right_panel_width, 320.0);
    }

    #[test]
    fn sidebar_styles_have_independent_width_formulas() {
        let mut appearance = Appearance::default();
        assert_eq!(appearance.metrics(1035.0, false).sidebar_width, 176.0);
        assert_eq!(appearance.metrics(1200.0, false).sidebar_width, 204.0);
        assert_eq!(appearance.metrics(1248.0, false).sidebar_width, 212.0);

        appearance.sidebar_width = SidebarStyle::Classic;
        assert_eq!(appearance.metrics(899.0, false).sidebar_width, 200.0);
        assert_eq!(appearance.metrics(1600.0, false).sidebar_width, 200.0);
        assert_eq!(appearance.metrics(1200.0, true).sidebar_width, 72.0);

        appearance.sidebar_width = SidebarStyle::New;
        assert_eq!(appearance.metrics(1200.0, true).sidebar_width, 58.0);
    }

    #[test]
    fn metrics_consume_effective_width_without_reapplying_scale() {
        let scaled = Appearance {
            interface_scale: InterfaceScale::Percent150,
            ..Appearance::default()
        };
        assert_eq!(scaled.interface_scale.factor(), 1.5);
        assert_eq!(scaled.metrics(899.0, false), Appearance {
            interface_scale: InterfaceScale::Percent100,
            ..scaled
        }.metrics(899.0, false));
    }

    #[test]
    fn transition_speed_timings_match_deck_spec() {
        assert_eq!(TransitionSpeed::UltraFast.millis(), 120);
        assert_eq!(TransitionSpeed::Fast.millis(), 260);
        assert_eq!(TransitionSpeed::Medium.millis(), 305);
        assert_eq!(TransitionSpeed::Slow.millis(), 350);
        assert_eq!(
            serde_json::from_str::<TransitionSpeed>(r#""ultrafast""#).unwrap(),
            TransitionSpeed::UltraFast
        );
        assert_eq!(
            serde_json::to_string(&TransitionSpeed::UltraFast).unwrap(),
            r#""ultra""#
        );
    }

    #[test]
    fn original_palette_matches_like_classic_tokens() {
        let p = DeckPalette::for_dimming(DeckDimming::Original);
        assert_eq!(p.crust, Color::from_rgb8(0x14, 0x14, 0x14));
        assert_eq!(p.base, Color::from_rgb8(0x19, 0x19, 0x19));
        assert_eq!(p.mantle, Color::from_rgb8(0x21, 0x21, 0x21));
        assert_eq!(p.raised, Color::from_rgb8(0x28, 0x28, 0x28));
        assert_eq!(p.scrim, Color::BLACK);
        assert_eq!(p.panel_alpha, 0.35);
        assert_eq!(p.main_alpha, 0.40);
        assert_eq!(p.player_alpha, 0.55);
        assert_eq!(p.text_main, Color::from_rgb8(0xdc, 0xdc, 0xdc));
        assert_eq!(p.text_sub, Color::from_rgb8(0xb2, 0xb2, 0xb2));
        assert_eq!(p.text_dim, Color::from_rgb8(0x99, 0x99, 0x99));
    }

    #[test]
    fn deck_tint_without_a_cover_keeps_the_accent_and_floor() {
        let p = DeckPalette::for_dimming(DeckDimming::Original).with_cover_rgb(None);
        assert_eq!(p.ink(), p.accent);
        assert_color(p.row_highlight(false), [166.0, 213.0, 198.0], 0.19);
        assert_color(p.row_highlight(true), [166.0, 213.0, 198.0], 0.21);
        assert_color(p.sheet(), [15.0, 15.0, 15.0], 1.0);
    }

    #[test]
    fn deck_cover_tints_hover_selected_popover_and_sheet_without_recoloring_the_accent() {
        let p = DeckPalette::for_dimming(DeckDimming::Original).with_cover_rgb(Some([255, 64, 0]));
        assert_color(p.accent, [166.0, 213.0, 198.0], 1.0);
        assert_color(p.row_highlight(false), [203.38, 150.42, 114.84], 0.19);
        assert_color(p.row_highlight(true), [203.38, 150.42, 114.84], 0.21);
        assert_color(p.popover(), [68.52, 37.96, 27.72], 1.0);
        assert_color(p.sheet(), [44.52, 17.016, 7.8], 1.0);
    }

    fn assert_color(color: Color, expected: [f32; 3], alpha: f32) {
        for (actual, expected) in [color.r, color.g, color.b].into_iter().zip(expected) {
            assert!((actual * 255.0 - expected).abs() < 0.005);
        }
        assert_eq!(color.a, alpha);
    }
}

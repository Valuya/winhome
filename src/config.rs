use anyhow::{Context, Result};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

use crate::glob;
use crate::shell::ShellWindow;

/// A screen name maps to one or more aliases. The first alias that matches a
/// connected screen wins, so you can list the home monitor and the work monitor
/// under the same name.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Aliases {
    One(String),
    Many(Vec<String>),
}

impl Aliases {
    pub fn as_slice(&self) -> Vec<&str> {
        match self {
            Aliases::One(s) => vec![s.as_str()],
            Aliases::Many(v) => v.iter().map(|s| s.as_str()).collect(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Match {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
}

impl Match {
    fn is_empty(&self) -> bool {
        self.class.is_none()
            && self.instance.is_none()
            && self.title.is_none()
            && self.app_id.is_none()
            && self.app_name.is_none()
    }

    fn matches(&self, w: &ShellWindow) -> bool {
        let check = |pat: &Option<String>, text: &str| match pat {
            Some(p) => glob::matches_exact_or_glob(p, text),
            None => true,
        };
        check(&self.class, &w.wm_class)
            && check(&self.instance, &w.wm_class_instance)
            && check(&self.app_id, &w.app_id_stem())
            && check(&self.app_name, &w.app_name)
            && match &self.title {
                // Titles are volatile, so a bare title is treated as "contains".
                Some(p) if glob::has_wildcard(p) => glob::matches(p, &w.title),
                Some(p) => glob::matches(&format!("*{p}*"), &w.title),
                None => true,
            }
    }
}

/// Where on its screen a window goes, as a named layout or as fractions of the
/// screen's work area (the part not covered by the top bar and the dock).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Place {
    Preset(PlacePreset),
    Area(FractionRect),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlacePreset {
    Maximized,
    LeftHalf,
    RightHalf,
    TopHalf,
    BottomHalf,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    LeftThird,
    MiddleThird,
    RightThird,
    LeftTwoThirds,
    RightTwoThirds,
    Center,
}

impl PlacePreset {
    pub const ALL: [PlacePreset; 15] = [
        PlacePreset::Maximized,
        PlacePreset::LeftHalf,
        PlacePreset::RightHalf,
        PlacePreset::TopHalf,
        PlacePreset::BottomHalf,
        PlacePreset::TopLeft,
        PlacePreset::TopRight,
        PlacePreset::BottomLeft,
        PlacePreset::BottomRight,
        PlacePreset::LeftThird,
        PlacePreset::MiddleThird,
        PlacePreset::RightThird,
        PlacePreset::LeftTwoThirds,
        PlacePreset::RightTwoThirds,
        PlacePreset::Center,
    ];

    pub fn rect(self) -> FractionRect {
        let (x, y, width, height) = match self {
            PlacePreset::Maximized => (0.0, 0.0, 1.0, 1.0),
            PlacePreset::LeftHalf => (0.0, 0.0, 0.5, 1.0),
            PlacePreset::RightHalf => (0.5, 0.0, 0.5, 1.0),
            PlacePreset::TopHalf => (0.0, 0.0, 1.0, 0.5),
            PlacePreset::BottomHalf => (0.0, 0.5, 1.0, 0.5),
            PlacePreset::TopLeft => (0.0, 0.0, 0.5, 0.5),
            PlacePreset::TopRight => (0.5, 0.0, 0.5, 0.5),
            PlacePreset::BottomLeft => (0.0, 0.5, 0.5, 0.5),
            PlacePreset::BottomRight => (0.5, 0.5, 0.5, 0.5),
            PlacePreset::LeftThird => (0.0, 0.0, 1.0 / 3.0, 1.0),
            PlacePreset::MiddleThird => (1.0 / 3.0, 0.0, 1.0 / 3.0, 1.0),
            PlacePreset::RightThird => (2.0 / 3.0, 0.0, 1.0 / 3.0, 1.0),
            PlacePreset::LeftTwoThirds => (0.0, 0.0, 2.0 / 3.0, 1.0),
            PlacePreset::RightTwoThirds => (1.0 / 3.0, 0.0, 2.0 / 3.0, 1.0),
            PlacePreset::Center => (0.125, 0.1, 0.75, 0.8),
        };
        FractionRect {
            x,
            y,
            width,
            height,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PlacePreset::Maximized => "Maximized",
            PlacePreset::LeftHalf => "Left half",
            PlacePreset::RightHalf => "Right half",
            PlacePreset::TopHalf => "Top half",
            PlacePreset::BottomHalf => "Bottom half",
            PlacePreset::TopLeft => "Top left",
            PlacePreset::TopRight => "Top right",
            PlacePreset::BottomLeft => "Bottom left",
            PlacePreset::BottomRight => "Bottom right",
            PlacePreset::LeftThird => "Left third",
            PlacePreset::MiddleThird => "Middle third",
            PlacePreset::RightThird => "Right third",
            PlacePreset::LeftTwoThirds => "Left two thirds",
            PlacePreset::RightTwoThirds => "Right two thirds",
            PlacePreset::Center => "Centered",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FractionRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl FractionRect {
    pub fn is_valid(&self) -> bool {
        let values = [self.x, self.y, self.width, self.height];
        values.iter().all(|value| value.is_finite())
            && self.x >= 0.0
            && self.y >= 0.0
            && self.width > 0.0
            && self.height > 0.0
            && self.x + self.width <= 1.0001
            && self.y + self.height <= 1.0001
    }

    /// Close enough that moving the window would be churn, not a fix.
    pub fn roughly_equals(&self, other: &FractionRect) -> bool {
        const TOLERANCE: f64 = 0.02;
        (self.x - other.x).abs() < TOLERANCE
            && (self.y - other.y).abs() < TOLERANCE
            && (self.width - other.width).abs() < TOLERANCE
            && (self.height - other.height).abs() < TOLERANCE
    }

    /// Rounded to what a human would type, so saved configs stay readable.
    pub fn rounded(&self) -> FractionRect {
        let round = |value: f64| (value * 1000.0).round() / 1000.0;
        FractionRect {
            x: round(self.x),
            y: round(self.y),
            width: round(self.width),
            height: round(self.height),
        }
    }
}

impl Place {
    pub fn rect(&self) -> FractionRect {
        match self {
            Place::Preset(preset) => preset.rect(),
            Place::Area(rect) => *rect,
        }
    }

    pub fn label(&self) -> String {
        match self {
            Place::Preset(preset) => preset.label().to_string(),
            Place::Area(rect) => format!(
                "{:.0}% × {:.0}% at {:.0}%, {:.0}%",
                rect.width * 100.0,
                rect.height * 100.0,
                rect.x * 100.0,
                rect.y * 100.0
            ),
        }
    }

    /// The preset this rectangle is, if it is one; otherwise a custom area.
    pub fn from_rect(rect: FractionRect) -> Place {
        PlacePreset::ALL
            .iter()
            .copied()
            .find(|preset| preset.rect().roughly_equals(&rect))
            .map(Place::Preset)
            .unwrap_or_else(|| Place::Area(rect.rounded()))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WindowRule {
    /// Human label. Doubles as the matcher when `match` is absent.
    pub window: String,
    /// Name of a screen declared in `screens`. Absent: the window stays on
    /// whatever screen it is on (useful for shortcut-only rules).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<String>,
    /// Where on that screen the window goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    /// Command that starts the app when `winhome focus` finds no window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<String>,
    /// GNOME accelerator, e.g. "<Ctrl><Super>c", bound to `winhome focus`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    #[serde(default, rename = "match", skip_serializing_if = "Option::is_none")]
    pub matcher: Option<Match>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub disabled: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl WindowRule {
    pub fn matches(&self, w: &ShellWindow) -> bool {
        if self.disabled {
            return false;
        }
        match &self.matcher {
            Some(m) if !m.is_empty() => m.matches(w),
            _ => {
                let name = &self.window;
                glob::matches_exact_or_glob(name, &w.app_name)
                    || glob::matches_exact_or_glob(name, &w.wm_class)
                    || glob::matches_exact_or_glob(name, &w.wm_class_instance)
                    || glob::matches_exact_or_glob(name, &w.app_id_stem())
                    || (glob::has_wildcard(name) && glob::matches(name, &w.title))
            }
        }
    }

    /// Explicit matchers beat name-only ones when several rules fit.
    pub fn specificity(&self) -> u8 {
        match &self.matcher {
            Some(m) if !m.is_empty() => 2,
            _ => 1,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Options {
    /// Follow the user around: when they drag a window to another screen,
    /// record that as its new home.
    #[serde(default = "default_true")]
    pub autosave: bool,
    /// Place newly opened windows on their home screen.
    #[serde(default = "default_true")]
    pub place_new_windows: bool,
    /// Where unlisted windows go. `null` means "leave them alone".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_screen: Option<String>,
    /// Window names that autosave must never add or touch.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore: Vec<String>,
    /// Grace period after a screen is plugged/unplugged before restoring.
    #[serde(default = "default_settle")]
    pub settle_ms: u64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn default_true() -> bool {
    true
}
fn default_settle() -> u64 {
    1500
}

impl Default for Options {
    fn default() -> Self {
        Self {
            autosave: true,
            place_new_windows: true,
            default_screen: None,
            ignore: Vec::new(),
            settle_ms: default_settle(),
            extra: Map::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(rename = "//", default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<Value>,
    /// screen name -> alias(es) identifying the physical screen.
    #[serde(default)]
    pub screens: IndexMap<String, Aliases>,
    /// screen name -> brightness and contrast to set when it is plugged in.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub screen_settings: IndexMap<String, ScreenSettings>,
    /// Ordered rules; the most specific match wins, ties go to the first.
    #[serde(default)]
    pub windows: Vec<WindowRule>,
    #[serde(default)]
    pub options: Options,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            comment: Some(Value::String(
                "winhome config — see https://github.com/Valuya/winhome".into(),
            )),
            screens: IndexMap::new(),
            screen_settings: IndexMap::new(),
            windows: Vec::new(),
            options: Options::default(),
            extra: Map::new(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading config {}", path.display()))?;
        let cfg: Config = serde_json::from_str(&text)
            .with_context(|| format!("parsing config {}", path.display()))?;
        Ok(cfg)
    }

    pub fn load_or_default(path: &Path) -> Result<Self> {
        if path.exists() {
            Self::load(path)
        } else {
            Ok(Self::default())
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)
            .with_context(|| format!("writing config {}", path.display()))?;
        Ok(())
    }

    pub fn rule_for(&self, w: &ShellWindow) -> Option<(usize, &WindowRule)> {
        self.rule_for_with_claims(w, &IndexMap::new())
    }

    /// Like `rule_for`, but a window that `winhome focus` launched for a rule
    /// belongs to that rule first: several Chrome profiles look identical
    /// from the outside, and this is the only way to tell them apart.
    pub fn rule_for_with_claims(
        &self,
        window: &ShellWindow,
        claims: &IndexMap<String, Vec<String>>,
    ) -> Option<(usize, &WindowRule)> {
        let claimed_by = claims
            .iter()
            .find(|(_, window_ids)| window_ids.contains(&window.id))
            .map(|(rule_name, _)| rule_name);
        if let Some(rule_name) = claimed_by {
            if let Some(found) = self
                .windows
                .iter()
                .enumerate()
                .find(|(_, rule)| !rule.disabled && rule.window.eq_ignore_ascii_case(rule_name))
            {
                return Some(found);
            }
        }
        self.windows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.matches(window))
            .max_by_key(|(i, r)| (r.specificity(), usize::MAX - i))
    }

    pub fn rule_named(&self, name: &str) -> Option<(usize, &WindowRule)> {
        self.windows
            .iter()
            .enumerate()
            .find(|(_, rule)| rule.window.eq_ignore_ascii_case(name))
    }

    pub fn is_ignored(&self, w: &ShellWindow) -> bool {
        self.options.ignore.iter().any(|pat| {
            glob::matches_exact_or_glob(pat, &w.app_name)
                || glob::matches_exact_or_glob(pat, &w.wm_class)
                || (glob::has_wildcard(pat) && glob::matches(pat, &w.title))
        })
    }
}

pub fn default_config_path() -> PathBuf {
    base_dir("XDG_CONFIG_HOME", ".config").join("winhome/config.json")
}

pub fn default_cache_path() -> PathBuf {
    base_dir("XDG_CACHE_HOME", ".cache").join("winhome/cache.json")
}

fn base_dir(env: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(env) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => {
            let home = std::env::var_os("HOME").unwrap_or_default();
            PathBuf::from(home).join(fallback)
        }
    }
}

/// What a screen should be set to when it shows up, in percent of its range.
/// A field left out is left alone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brightness: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contrast: Option<u8>,
}

impl ScreenSettings {
    pub fn is_empty(&self) -> bool {
        self.brightness.is_none() && self.contrast.is_none()
    }
}

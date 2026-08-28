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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowRule {
    /// Human label. Doubles as the matcher when `match` is absent.
    pub window: String,
    /// Name of a screen declared in `screens`.
    pub screen: String,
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
        self.windows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.matches(w))
            .max_by_key(|(i, r)| (r.specificity(), usize::MAX - i))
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

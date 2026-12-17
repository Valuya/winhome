//! Machine-written bookkeeping: stable screen ids, the connector/EDID details
//! behind them, and which named screen each layout resolved to last time.
//! Not meant to be edited by hand; delete it and nothing breaks.

use anyhow::{Context, Result};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::shell::Screen;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CachedScreen {
    #[serde(default)]
    pub connector: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub product: String,
    #[serde(default)]
    pub serial: String,
    #[serde(default)]
    pub builtin: bool,
    #[serde(default)]
    pub resolved_as: Option<String>,
    #[serde(default)]
    pub last_seen: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Cache {
    #[serde(rename = "//", default)]
    pub comment: String,
    /// stable screen id -> what we know about it
    #[serde(default)]
    pub screens: IndexMap<String, CachedScreen>,
    /// layout signature -> screen name -> stable screen id
    #[serde(default)]
    pub layouts: IndexMap<String, IndexMap<String, String>>,
    /// rule name -> ids of windows `winhome focus` started for it. Window ids
    /// only live for a session; stale ones are dropped when seen.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub launched: IndexMap<String, Vec<String>>,
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Identifies a set of connected screens, order-independent.
pub fn layout_signature(screens: &[Screen]) -> String {
    let mut ids: Vec<&str> = screens.iter().map(|s| s.id.as_str()).collect();
    ids.sort_unstable();
    ids.join("+")
}

impl Cache {
    pub fn load_or_default(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_else(|| Cache {
                comment: "winhome cache — generated, safe to delete".into(),
                ..Default::default()
            })
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path).with_context(|| format!("writing cache {}", path.display()))?;
        Ok(())
    }

    pub fn remember(&mut self, screens: &[Screen], resolved: &IndexMap<String, String>) {
        let stamp = now();
        for s in screens {
            let entry = self.screens.entry(s.id.clone()).or_default();
            entry.connector = s.connector.clone();
            entry.display_name = s.display_name.clone();
            entry.vendor = s.vendor.clone();
            entry.product = s.product.clone();
            entry.serial = s.serial.clone();
            entry.builtin = s.builtin;
            entry.last_seen = stamp;
            entry.resolved_as = resolved
                .iter()
                .find(|(_, id)| *id == &s.id)
                .map(|(name, _)| name.clone());
        }
        if !resolved.is_empty() {
            self.layouts
                .insert(layout_signature(screens), resolved.clone());
        }
        if self.comment.is_empty() {
            self.comment = "winhome cache — generated, safe to delete".into();
        }
    }

    pub fn remembered_layout(&self, screens: &[Screen]) -> Option<&IndexMap<String, String>> {
        self.layouts.get(&layout_signature(screens))
    }
}

impl Cache {
    /// Forget launched-window ids that no longer exist.
    pub fn prune_launched(&mut self, live_window_ids: &[String]) {
        for window_ids in self.launched.values_mut() {
            window_ids.retain(|window_id| live_window_ids.contains(window_id));
        }
        self.launched.retain(|_, window_ids| !window_ids.is_empty());
    }

    pub fn claim(&mut self, rule_name: &str, window_id: &str) {
        for window_ids in self.launched.values_mut() {
            window_ids.retain(|existing| existing != window_id);
        }
        let window_ids = self.launched.entry(rule_name.to_string()).or_default();
        window_ids.push(window_id.to_string());
    }
}

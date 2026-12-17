//! winhome: put windows back on their screen, and at their spot on it, on
//! GNOME/Wayland. The CLI (`winhome`) and the settings app
//! (`winhome-settings`) are both thin layers over this library.

pub mod cache;
pub mod capture;
pub mod config;
pub mod daemon;
pub mod focus;
pub mod glob;
pub mod resolve;
pub mod screen_control;
pub mod shell;
pub mod shortcuts;

use config::{Config, Match};
use shell::ShellWindow;

pub const EXTENSION_UUID: &str = "winhome@valuya.be";
pub const EXTENSION_JS: &str = include_str!("../extension/winhome@valuya.be/extension.js");
pub const EXTENSION_METADATA: &str =
    include_str!("../extension/winhome@valuya.be/metadata.json");
/// The bridge version this build of winhome was written against.
pub const WANTED_BRIDGE_VERSION: u32 = 2;

/// Pick a human name for a window that has no rule yet, disambiguating with an
/// explicit matcher only when the obvious name is already taken.
pub fn new_rule_identity(cfg: &Config, w: &ShellWindow) -> (String, Option<Match>) {
    let base = w.friendly_name();
    let taken = cfg
        .windows
        .iter()
        .any(|r| r.window.eq_ignore_ascii_case(&base));
    if !taken {
        return (base, None);
    }

    let title = w.short_title();
    let name = if title.is_empty() {
        format!("{base} ({})", w.id)
    } else {
        format!("{base} · {title}")
    };
    let matcher = Match {
        class: (!w.wm_class.is_empty()).then(|| w.wm_class.clone()),
        title: (!w.title.is_empty()).then(|| w.title.clone()),
        ..Default::default()
    };
    (name, Some(matcher))
}

/// Where GNOME Shell looks for this user's copy of the bridge extension.
/// Follows `XDG_DATA_HOME` like gnome-shell itself does.
pub fn extension_directory() -> anyhow::Result<std::path::PathBuf> {
    let data_home = match std::env::var_os("XDG_DATA_HOME") {
        Some(value) if !value.is_empty() => std::path::PathBuf::from(value),
        _ => {
            let home = std::env::var_os("HOME")
                .ok_or_else(|| anyhow::anyhow!("HOME is not set"))?;
            std::path::PathBuf::from(home).join(".local/share")
        }
    };
    Ok(data_home.join("gnome-shell/extensions").join(EXTENSION_UUID))
}

/// What is on disk, as opposed to what gnome-shell has loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionOnDisk {
    Missing,
    /// Same files as this build of winhome ships.
    Current,
    /// Installed, but from another build of winhome.
    Different,
}

pub fn extension_on_disk() -> ExtensionOnDisk {
    let Ok(directory) = extension_directory() else {
        return ExtensionOnDisk::Missing;
    };
    match std::fs::read_to_string(directory.join("extension.js")) {
        Err(_) => ExtensionOnDisk::Missing,
        Ok(script) if script == EXTENSION_JS => ExtensionOnDisk::Current,
        Ok(_) => ExtensionOnDisk::Different,
    }
}

#[derive(Debug, Clone)]
pub struct InstalledExtension {
    pub directory: std::path::PathBuf,
    /// `None` when enabling was not asked for.
    pub enabled: Option<bool>,
}

/// Write the bridge extension's files and, if asked, enable it. gnome-shell
/// only loads it at the next login on Wayland.
pub fn install_extension(enable: bool) -> anyhow::Result<InstalledExtension> {
    use anyhow::Context;
    let directory = extension_directory()?;
    std::fs::create_dir_all(&directory)
        .with_context(|| format!("creating {}", directory.display()))?;
    std::fs::write(directory.join("extension.js"), EXTENSION_JS)?;
    std::fs::write(directory.join("metadata.json"), EXTENSION_METADATA)?;
    let enabled = enable.then(|| {
        std::process::Command::new("gnome-extensions")
            .args(["enable", EXTENSION_UUID])
            .status()
            .is_ok_and(|status| status.success())
    });
    Ok(InstalledExtension { directory, enabled })
}

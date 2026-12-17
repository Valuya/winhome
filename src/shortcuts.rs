//! Keyboard shortcuts live in GNOME's own custom-keybinding list (Settings →
//! Keyboard → Custom Shortcuts), so they work with no winhome process
//! running. winhome owns only the entries whose path starts with `winhome-`
//! and leaves every other custom shortcut alone.

use anyhow::{bail, Context, Result};
use std::path::PathBuf;
use std::process::Command;

use crate::config::Config;

const MEDIA_KEYS_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";
const CUSTOM_KEYBINDING_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding";
const CUSTOM_KEYBINDINGS_KEY: &str = "custom-keybindings";
const KEYBINDING_BASE_PATH: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/";
const OWNED_PREFIX: &str = "winhome-";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    pub rule: String,
    pub binding: String,
}

/// Rules that want a shortcut, in config order, without duplicates.
pub fn wanted(config: &Config) -> Vec<Shortcut> {
    let mut shortcuts: Vec<Shortcut> = Vec::new();
    for rule in config.windows.iter().filter(|rule| !rule.disabled) {
        let Some(binding) = rule.shortcut.as_deref().map(str::trim).filter(|b| !b.is_empty())
        else {
            continue;
        };
        if shortcuts
            .iter()
            .any(|existing| existing.binding.eq_ignore_ascii_case(binding))
        {
            continue;
        }
        shortcuts.push(Shortcut {
            rule: rule.window.clone(),
            binding: binding.to_string(),
        });
    }
    shortcuts
}

/// Rewrite winhome's custom shortcuts to match the config. Returns the
/// shortcuts now installed.
pub fn sync(config: &Config) -> Result<Vec<Shortcut>> {
    let shortcuts = wanted(config);
    let winhome = winhome_executable();

    let current_paths = read_paths()?;
    let foreign_paths: Vec<String> = current_paths
        .iter()
        .filter(|path| !is_owned(path))
        .cloned()
        .collect();
    for stale in current_paths.iter().filter(|path| is_owned(path)) {
        reset_entry(stale)?;
    }

    let mut paths = foreign_paths;
    for (index, shortcut) in shortcuts.iter().enumerate() {
        let path = format!("{KEYBINDING_BASE_PATH}{OWNED_PREFIX}{index}/");
        let command = format!(
            "{} focus {}",
            shell_words::quote(&winhome.to_string_lossy()),
            shell_words::quote(&shortcut.rule)
        );
        set_entry(&path, "name", &format!("winhome: {}", shortcut.rule))?;
        set_entry(&path, "command", &command)?;
        set_entry(&path, "binding", &shortcut.binding)?;
        paths.push(path);
    }
    write_paths(&paths)?;
    Ok(shortcuts)
}

fn is_owned(path: &str) -> bool {
    path.strip_prefix(KEYBINDING_BASE_PATH)
        .is_some_and(|rest| rest.starts_with(OWNED_PREFIX))
}

/// The CLI sits next to the settings app; shortcuts must call the CLI.
fn winhome_executable() -> PathBuf {
    if let Ok(current) = std::env::current_exe() {
        let sibling = current.with_file_name("winhome");
        if sibling.is_file() {
            return sibling;
        }
    }
    PathBuf::from("winhome")
}

fn gsettings(arguments: &[&str]) -> Result<String> {
    let output = Command::new("gsettings")
        .args(arguments)
        .output()
        .context("running gsettings")?;
    if !output.status.success() {
        bail!(
            "gsettings {} failed: {}",
            arguments.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn read_paths() -> Result<Vec<String>> {
    let text = gsettings(&["get", MEDIA_KEYS_SCHEMA, CUSTOM_KEYBINDINGS_KEY])?;
    Ok(parse_string_array(&text))
}

fn write_paths(paths: &[String]) -> Result<()> {
    gsettings(&[
        "set",
        MEDIA_KEYS_SCHEMA,
        CUSTOM_KEYBINDINGS_KEY,
        &format_string_array(paths),
    ])?;
    Ok(())
}

fn set_entry(path: &str, key: &str, value: &str) -> Result<()> {
    let schema = format!("{CUSTOM_KEYBINDING_SCHEMA}:{path}");
    gsettings(&["set", &schema, key, &quote_gvariant(value)])?;
    Ok(())
}

fn reset_entry(path: &str) -> Result<()> {
    let schema = format!("{CUSTOM_KEYBINDING_SCHEMA}:{path}");
    for key in ["name", "command", "binding"] {
        gsettings(&["reset", &schema, key])?;
    }
    Ok(())
}

/// Parse gsettings' printout of an `as`: `@as []` or `['/a/', '/b/']`.
fn parse_string_array(text: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        if character != '\'' {
            continue;
        }
        let mut item = String::new();
        while let Some(inner) = chars.next() {
            match inner {
                '\\' => {
                    if let Some(escaped) = chars.next() {
                        item.push(escaped);
                    }
                }
                '\'' => break,
                other => item.push(other),
            }
        }
        items.push(item);
    }
    items
}

fn quote_gvariant(value: &str) -> String {
    format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn format_string_array(items: &[String]) -> String {
    if items.is_empty() {
        return "@as []".to_string();
    }
    let quoted: Vec<String> = items.iter().map(|item| quote_gvariant(item)).collect();
    format!("[{}]", quoted.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WindowRule;

    #[test]
    fn parses_and_formats_gsettings_arrays() {
        assert!(parse_string_array("@as []").is_empty());
        let paths = parse_string_array("['/a/', '/b\\'c/']");
        assert_eq!(paths, vec!["/a/".to_string(), "/b'c/".to_string()]);
        assert_eq!(format_string_array(&paths), "['/a/', '/b\\'c/']");
    }

    #[test]
    fn owns_only_its_prefix() {
        assert!(is_owned(&format!("{KEYBINDING_BASE_PATH}winhome-0/")));
        assert!(!is_owned(&format!("{KEYBINDING_BASE_PATH}custom0/")));
    }

    #[test]
    fn duplicate_bindings_keep_the_first_rule() {
        let rule = |name: &str, binding: &str| WindowRule {
            window: name.to_string(),
            shortcut: Some(binding.to_string()),
            ..Default::default()
        };
        let config = Config {
            windows: vec![rule("Claude", "<Super>c"), rule("Chrome", "<super>c")],
            ..Default::default()
        };
        let shortcuts = wanted(&config);
        assert_eq!(shortcuts.len(), 1);
        assert_eq!(shortcuts[0].rule, "Claude");
    }
}

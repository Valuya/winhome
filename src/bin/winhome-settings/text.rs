//! Small text helpers shared by the pages: labels for rules and shortcuts.

use winhome::config::WindowRule;

pub const CURRENT_SCREEN_LABEL: &str = "Current screen";
pub const SUMMARY_SEPARATOR: &str = " · ";

/// Error chains from the library are multi-line, indented for a terminal.
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// "Ctrl+Super+C" for "<Ctrl><Super>c"; `None` when GTK cannot parse it.
pub fn shortcut_label(accelerator: &str) -> Option<String> {
    let (key, modifiers) = gtk::accelerator_parse(accelerator)?;
    Some(gtk::accelerator_get_label(key, modifiers).to_string())
}

/// The collapsed row's subtitle: "left · Bottom right · Ctrl+Super+C".
pub fn rule_summary(rule: &WindowRule) -> String {
    let mut parts: Vec<String> = Vec::new();
    if rule.disabled {
        parts.push("Off".to_string());
    }
    parts.push(
        rule.screen
            .clone()
            .unwrap_or_else(|| CURRENT_SCREEN_LABEL.to_string()),
    );
    if let Some(place) = &rule.place {
        parts.push(place.label());
    }
    if let Some(shortcut) = rule
        .shortcut
        .as_deref()
        .map(str::trim)
        .filter(|shortcut| !shortcut.is_empty())
    {
        parts.push(shortcut_label(shortcut).unwrap_or_else(|| shortcut.to_string()));
    }
    parts.join(SUMMARY_SEPARATOR)
}

#[cfg(test)]
mod tests {
    use super::*;
    use winhome::config::{Place, PlacePreset};

    #[test]
    fn summary_lists_screen_place_and_disabled() {
        let rule = WindowRule {
            window: "Calculator".to_string(),
            screen: Some("left".to_string()),
            place: Some(Place::Preset(PlacePreset::BottomRight)),
            disabled: true,
            ..Default::default()
        };
        assert_eq!(rule_summary(&rule), "Off · left · Bottom right");
    }

    #[test]
    fn summary_without_screen_says_current() {
        let rule = WindowRule {
            window: "Characters".to_string(),
            ..Default::default()
        };
        assert_eq!(rule_summary(&rule), CURRENT_SCREEN_LABEL);
    }

    #[test]
    fn one_line_collapses_terminal_indentation() {
        assert_eq!(one_line("a\n       b  c"), "a b c");
    }
}

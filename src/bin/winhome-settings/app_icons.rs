//! Find the installed application behind a rule or a window, for its icon
//! and its proper name.

use gtk::gio;
use gtk::prelude::*;

use winhome::config::{Config, WindowRule};
use winhome::shell::ShellWindow;

pub const FALLBACK_ICON: &str = "application-x-executable";
const DESKTOP_SUFFIX: &str = ".desktop";
const GTK_LAUNCH_PREFIX: &str = "gtk-launch ";

thread_local! {
    static INSTALLED_APPLICATIONS: Vec<gio::AppInfo> = gio::AppInfo::all();
}

fn id_stem(application: &gio::AppInfo) -> Option<String> {
    let id = application.id()?;
    Some(id.strip_suffix(DESKTOP_SUFFIX).unwrap_or(&id).to_string())
}

/// An installed application whose desktop id, last id segment or name is
/// `candidate`, ignoring case: "org.gnome.Calculator", "Calculator".
fn find_application(candidate: &str) -> Option<gio::AppInfo> {
    let candidate = candidate.trim();
    if candidate.is_empty() {
        return None;
    }
    let candidate = candidate.strip_suffix(DESKTOP_SUFFIX).unwrap_or(candidate);
    INSTALLED_APPLICATIONS.with(|applications| {
        let by_id = applications.iter().find(|application| {
            id_stem(application).is_some_and(|stem| {
                stem.eq_ignore_ascii_case(candidate)
                    || stem
                        .rsplit('.')
                        .next()
                        .is_some_and(|last| last.eq_ignore_ascii_case(candidate))
            })
        });
        by_id
            .or_else(|| {
                applications
                    .iter()
                    .find(|application| application.name().eq_ignore_ascii_case(candidate))
            })
            .cloned()
    })
}

pub fn application_for_window(window: &ShellWindow) -> Option<gio::AppInfo> {
    [
        window.app_id_stem(),
        window.wm_class.clone(),
        window.app_name.clone(),
    ]
    .iter()
    .find_map(|candidate| find_application(candidate))
}

/// The installed application started by `program` (a command's first word).
fn application_with_executable(program: &str) -> Option<gio::AppInfo> {
    let wanted = std::path::Path::new(program).file_name()?;
    INSTALLED_APPLICATIONS.with(|applications| {
        applications
            .iter()
            .find(|application| application.executable().as_deref().and_then(std::path::Path::file_name) == Some(wanted))
            .cloned()
    })
}

/// The application a rule is about: from its matcher, from an open window it
/// matches, from its launch command, or from its name.
pub fn application_for_rule(
    config: &Config,
    rule_index: usize,
    windows: &[ShellWindow],
) -> Option<gio::AppInfo> {
    let rule: &WindowRule = config.windows.get(rule_index)?;
    let matcher = rule.matcher.clone().unwrap_or_default();
    let open_window = windows.iter().find(|window| {
        window.is_placeable()
            && config
                .rule_for(window)
                .is_some_and(|(index, _)| index == rule_index)
    });
    let launched_id = rule
        .launch
        .as_deref()
        .and_then(|command| command.trim().strip_prefix(GTK_LAUNCH_PREFIX))
        .map(|id| id.trim().trim_matches('\'').to_string());
    let launched_program = rule
        .launch
        .as_deref()
        .and_then(|command| shell_words::split(command).ok())
        .and_then(|words| words.into_iter().next());

    matcher
        .app_id
        .as_deref()
        .and_then(find_application)
        .or_else(|| open_window.and_then(application_for_window))
        .or_else(|| launched_id.as_deref().and_then(find_application))
        .or_else(|| launched_program.as_deref().and_then(application_with_executable))
        .or_else(|| matcher.class.as_deref().and_then(find_application))
        .or_else(|| find_application(&rule.window))
}

pub fn icon_image(application: Option<&gio::AppInfo>, pixel_size: i32) -> gtk::Image {
    let image = match application.and_then(|application| application.icon()) {
        Some(icon) => gtk::Image::from_gicon(&icon),
        None => gtk::Image::from_icon_name(FALLBACK_ICON),
    };
    image.set_pixel_size(pixel_size);
    image.add_css_class("lowres-icon");
    image
}

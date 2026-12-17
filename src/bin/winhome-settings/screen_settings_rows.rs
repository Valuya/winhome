//! Brightness and contrast a screen name gets when its screen is plugged in,
//! shown inside that name's row on the Screens page. Moving a slider also
//! sets the connected screen right away, so the value can be judged by eye.

use adw::prelude::*;
use gtk::glib;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use winhome::config::ScreenSettings;
use winhome::shell::Screen;

use crate::live;
use crate::runtime;
use crate::store::Store;

const BRIGHTNESS_ICON: &str = "display-brightness-symbolic";
const CONTRAST_ICON: &str = "color-select-symbolic";
const CURRENT_ICON: &str = "document-save-symbolic";
/// Where a slider starts when its switch is turned on with nothing saved.
const DEFAULT_PERCENT: u8 = 70;
/// Wait for the slider to rest before talking to the screen: DDC/CI
/// answers in a few hundred milliseconds at best.
const LIVE_SET_DELAY: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Setting {
    Brightness,
    Contrast,
}

impl Setting {
    fn title(self) -> &'static str {
        match self {
            Setting::Brightness => "Brightness",
            Setting::Contrast => "Contrast",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Setting::Brightness => BRIGHTNESS_ICON,
            Setting::Contrast => CONTRAST_ICON,
        }
    }

    fn get(self, settings: &ScreenSettings) -> Option<u8> {
        match self {
            Setting::Brightness => settings.brightness,
            Setting::Contrast => settings.contrast,
        }
    }

    fn set(self, settings: &mut ScreenSettings, value: Option<u8>) {
        match self {
            Setting::Brightness => settings.brightness = value,
            Setting::Contrast => settings.contrast = value,
        }
    }

    fn only(self, percent: u8) -> ScreenSettings {
        let mut settings = ScreenSettings::default();
        self.set(&mut settings, Some(percent));
        settings
    }
}

/// Add the brightness and contrast rows for `name` to its expander row.
pub fn add_rows(store: &Rc<Store>, row: &adw::ExpanderRow, name: &str, connected: Option<&Screen>) {
    let saved = store
        .config()
        .screen_settings
        .get(name)
        .copied()
        .unwrap_or_default();
    let builtin = connected.is_some_and(|screen| screen.builtin);
    let is_connected = connected.is_some();

    row.add_row(&setting_row(store, name, Setting::Brightness, &saved, is_connected, None));
    let contrast_note = builtin.then_some("A built-in panel has no contrast control");
    row.add_row(&setting_row(store, name, Setting::Contrast, &saved, is_connected, contrast_note));

    if is_connected {
        let current_row = adw::ButtonRow::builder()
            .title("_Keep the Screen’s Current Settings")
            .use_underline(true)
            .start_icon_name(CURRENT_ICON)
            .build();
        let store = Rc::clone(store);
        let name = name.to_string();
        current_row.connect_activated(move |button_row| keep_current(&store, &name, button_row));
        row.add_row(&current_row);
    }
}

fn setting_row(
    store: &Rc<Store>,
    name: &str,
    setting: Setting,
    saved: &ScreenSettings,
    connected: bool,
    unavailable: Option<&str>,
) -> adw::ActionRow {
    let value = setting.get(saved);
    let row = adw::ActionRow::builder().use_markup(false).build();
    row.set_title(&format!("{} on Plug-In", setting.title()));
    row.add_prefix(&gtk::Image::from_icon_name(setting.icon()));

    let switch = gtk::Switch::builder()
        .active(value.is_some())
        .valign(gtk::Align::Center)
        .tooltip_text("Set it whenever this screen is plugged in")
        .build();
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    scale.set_value(f64::from(value.unwrap_or(DEFAULT_PERCENT)));
    scale.set_width_request(180);
    scale.set_draw_value(false);
    scale.set_valign(gtk::Align::Center);
    scale.set_sensitive(value.is_some());

    if let Some(note) = unavailable {
        row.set_subtitle(note);
        row.set_sensitive(false);
        switch.set_active(false);
        row.add_suffix(&switch);
        return row;
    }

    let describe = move |row: &adw::ActionRow, value: Option<u8>| match value {
        Some(percent) => row.set_subtitle(&format!("{percent} %")),
        None => row.set_subtitle("Left as it is"),
    };
    describe(&row, value);

    let pending = Rc::new(RefCell::new(None::<glib::SourceId>));
    let live_set = {
        let store = Rc::clone(store);
        let name = name.to_string();
        let pending = Rc::clone(&pending);
        move |percent: u8| {
            if !connected {
                return;
            }
            if let Some(source) = pending.borrow_mut().take() {
                source.remove();
            }
            let store = Rc::clone(&store);
            let name = name.clone();
            let pending_inner = Rc::clone(&pending);
            let source = glib::timeout_add_local_once(LIVE_SET_DELAY, move || {
                pending_inner.borrow_mut().take();
                let config = store.config().clone();
                let cache_path = store.paths.cache.clone();
                let settings = setting.only(percent);
                glib::spawn_future_local(async move {
                    let result =
                        runtime::run(live::write_screen_settings(config, cache_path, name, settings))
                            .await;
                    if let Err(error) = result {
                        store.toast_error("Could not set the screen", &error);
                    }
                });
            });
            *pending.borrow_mut() = Some(source);
        }
    };
    let live_set = Rc::new(live_set);

    {
        let store = Rc::clone(store);
        let name = name.to_string();
        let row = row.clone();
        let live_set = Rc::clone(&live_set);
        scale.connect_value_changed(move |scale| {
            let percent = scale.value().round() as u8;
            store.edit(|config| {
                let entry = config.screen_settings.entry(name.clone()).or_default();
                setting.set(entry, Some(percent));
            });
            describe(&row, Some(percent));
            live_set(percent);
        });
    }
    {
        let store = Rc::clone(store);
        let name = name.to_string();
        let row = row.clone();
        let scale = scale.clone();
        switch.connect_active_notify(move |switch| {
            let on = switch.is_active();
            scale.set_sensitive(on);
            let value = on.then(|| scale.value().round() as u8);
            store.edit(|config| {
                let entry = config.screen_settings.entry(name.clone()).or_default();
                setting.set(entry, value);
                if entry.is_empty() {
                    config.screen_settings.shift_remove(&name);
                }
            });
            describe(&row, value);
            if let Some(percent) = value {
                live_set(percent);
            }
        });
    }

    row.add_suffix(&scale);
    row.add_suffix(&switch);
    row.set_activatable_widget(Some(&switch));
    row
}

/// Read what the screen is set to now and keep that as its plug-in settings.
fn keep_current(store: &Rc<Store>, name: &str, button_row: &adw::ButtonRow) {
    let config = store.config().clone();
    let cache_path = store.paths.cache.clone();
    let store = Rc::clone(store);
    let name = name.to_string();
    let button_row = button_row.clone();
    button_row.set_sensitive(false);
    glib::spawn_future_local(async move {
        let result =
            runtime::run(live::read_screen_settings(config, cache_path, name.clone())).await;
        button_row.set_sensitive(true);
        match result {
            Ok(current) => {
                let mut settings = current.settings;
                if !current.supports_contrast {
                    settings.contrast = None;
                }
                store.edit_structure(|config| {
                    config.screen_settings.insert(name.clone(), settings);
                });
                store.toast(&format!(
                    "{name}: {}",
                    winhome::screen_control::describe(&settings)
                ));
            }
            Err(error) => store.toast_error("Could not read the screen", &error),
        }
    });
}

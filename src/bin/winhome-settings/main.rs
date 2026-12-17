//! `winhome-settings`: a GTK4 / libadwaita front-end for the winhome config.
//! It edits the same `config.json` the CLI and the daemon read, autosaving
//! every change, and talks to the shell bridge for the live features.

mod add_app_popover;
mod app_icons;
mod apps_page;
mod drawing;
mod live;
mod options_page;
mod placement_picker;
mod rule_row;
mod runtime;
mod scene;
mod screen_layout;
mod screen_settings_rows;
mod screens_page;
mod service;
mod shortcut_dialog;
mod store;
mod text;
mod window;

use adw::prelude::*;

pub const APPLICATION_ID: &str = "be.valuya.WinHome.Settings";

const STYLESHEET: &str = include_str!("style.css");

fn main() -> gtk::glib::ExitCode {
    let application = adw::Application::builder()
        .application_id(APPLICATION_ID)
        .build();
    application.connect_startup(|_| load_stylesheet());
    application.connect_activate(|application| {
        if let Some(existing) = application.active_window() {
            existing.present();
            return;
        }
        window::build(application).present();
    });
    application.run()
}

fn load_stylesheet() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(STYLESHEET);
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

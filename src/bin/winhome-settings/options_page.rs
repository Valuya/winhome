//! The Options page: how the daemon behaves, the background service, and
//! "apply now".

use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::live::{self, BridgeStatus};
use crate::runtime;
use crate::service::{self, ServiceState, INSTALL_COMMAND};
use crate::store::{Change, Store};
use crate::text::one_line;

const LEAVE_ALONE_LABEL: &str = "Leave them alone";
const SETTLE_MINIMUM_MILLISECONDS: f64 = 0.0;
const SETTLE_MAXIMUM_MILLISECONDS: f64 = 10_000.0;
const SETTLE_STEP_MILLISECONDS: f64 = 100.0;
const APPLY_ICON: &str = "view-refresh-symbolic";
const FOLDER_ICON: &str = "folder-open-symbolic";
const COPY_ICON: &str = "edit-copy-symbolic";
const DETAILS_LABEL: &str = "Details";
const APPLY_REPORT_HEADING: &str = "What Apply Did";
const NEEDS_BRIDGE_TOOLTIP: &str = "Needs the window bridge, see the banner at the top";

pub struct OptionsPage {
    root: adw::PreferencesPage,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
    store: Rc<Store>,
    /// The on/off switch, and the install hint shown when there is no unit.
    service_rows: RefCell<Option<(adw::SwitchRow, adw::ActionRow)>>,
    showing_service_state: Cell<bool>,
}

impl OptionsPage {
    pub fn new(store: &Rc<Store>) -> Rc<Self> {
        let page = Rc::new(Self {
            root: adw::PreferencesPage::new(),
            groups: RefCell::new(Vec::new()),
            store: Rc::clone(store),
            service_rows: RefCell::new(None),
            showing_service_state: Cell::new(false),
        });
        let weak_page = Rc::downgrade(&page);
        store.subscribe(move |change| {
            if let Some(page) = weak_page.upgrade() {
                if change == Change::Config || change == Change::Live {
                    page.rebuild();
                }
            }
        });
        page.rebuild();
        page
    }

    pub fn widget(&self) -> &adw::PreferencesPage {
        &self.root
    }

    fn rebuild(self: &Rc<Self>) {
        for group in self.groups.borrow_mut().drain(..) {
            self.root.remove(&group);
        }
        let groups = vec![
            self.behavior_group(),
            self.service_group(),
            self.now_group(),
            self.files_group(),
        ];
        for group in &groups {
            self.root.add(group);
        }
        *self.groups.borrow_mut() = groups;
        self.refresh_service_state();
    }

    fn behavior_group(&self) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title("Behavior")
            .description("What the background service does on its own")
            .build();
        let options = self.store.config().options.clone();

        let autosave = adw::SwitchRow::builder()
            .title("Learn from manual moves")
            .subtitle("Drag a window to another screen and that becomes its home")
            .active(options.autosave)
            .build();
        let store = Rc::clone(&self.store);
        autosave.connect_active_notify(move |row| {
            let active = row.is_active();
            store.edit(|config| config.options.autosave = active);
        });
        group.add(&autosave);

        let place_new = adw::SwitchRow::builder()
            .title("Place new windows")
            .subtitle("Newly opened windows go straight to their home")
            .active(options.place_new_windows)
            .build();
        let store = Rc::clone(&self.store);
        place_new.connect_active_notify(move |row| {
            let active = row.is_active();
            store.edit(|config| config.options.place_new_windows = active);
        });
        group.add(&place_new);

        let mut labels = vec![LEAVE_ALONE_LABEL.to_string()];
        let mut values: Vec<Option<String>> = vec![None];
        for name in self.store.config().screens.keys() {
            labels.push(name.clone());
            values.push(Some(name.clone()));
        }
        if let Some(current) = &options.default_screen {
            if !values.contains(&Some(current.clone())) {
                labels.push(current.clone());
                values.push(Some(current.clone()));
            }
        }
        let selected = values
            .iter()
            .position(|value| value == &options.default_screen)
            .unwrap_or(0);
        let label_references: Vec<&str> = labels.iter().map(String::as_str).collect();
        let default_screen = adw::ComboRow::builder()
            .title("Apps without a rule")
            .subtitle("Which screen they are sent to")
            .model(&gtk::StringList::new(&label_references))
            .selected(selected as u32)
            .build();
        let store = Rc::clone(&self.store);
        default_screen.connect_selected_notify(move |row| {
            if let Some(value) = values.get(row.selected() as usize).cloned() {
                store.edit(|config| config.options.default_screen = value);
            }
        });
        group.add(&default_screen);

        let settle = adw::SpinRow::with_range(
            SETTLE_MINIMUM_MILLISECONDS,
            SETTLE_MAXIMUM_MILLISECONDS,
            SETTLE_STEP_MILLISECONDS,
        );
        settle.set_title("Wait after a screen change");
        settle.set_subtitle("Milliseconds before windows are put back");
        settle.set_value(options.settle_ms as f64);
        let store = Rc::clone(&self.store);
        settle.connect_value_notify(move |row| {
            let milliseconds = row.value().round().max(0.0) as u64;
            store.edit(|config| config.options.settle_ms = milliseconds);
        });
        group.add(&settle);
        group
    }

    fn service_group(self: &Rc<Self>) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title("Background Service")
            .description("Restores windows when screens come and go, and places new ones")
            .build();
        let switch = adw::SwitchRow::builder()
            .use_markup(false)
            .title("Run in the background")
            .subtitle("Checking…")
            .sensitive(false)
            .build();
        switch.connect_active_notify(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |row| {
                if !page.showing_service_state.get() {
                    page.set_service_running(row.is_active());
                }
            }
        ));
        group.add(&switch);

        let install_row = adw::ActionRow::builder()
            .use_markup(false)
            .title("Install it once, from the winhome folder")
            .subtitle_selectable(true)
            .visible(false)
            .build();
        // After construction: as a construct property it would be parsed as markup.
        install_row.set_subtitle(INSTALL_COMMAND);
        install_row.add_css_class("install-command");
        let copy_button = gtk::Button::builder()
            .icon_name(COPY_ICON)
            .tooltip_text("Copy the command")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let store = Rc::clone(&self.store);
        copy_button.connect_clicked(move |button| {
            button.clipboard().set_text(INSTALL_COMMAND);
            store.toast("Copied. Paste it in a terminal, then come back here.");
        });
        install_row.add_suffix(&copy_button);
        group.add(&install_row);

        *self.service_rows.borrow_mut() = Some((switch, install_row));
        group
    }

    fn refresh_service_state(self: &Rc<Self>) {
        let page = Rc::clone(self);
        glib::spawn_future_local(async move {
            let state = runtime::run_blocking(service::state).await;
            page.show_service_state(&state);
        });
    }

    fn show_service_state(&self, state: &ServiceState) {
        let Some((switch, install_row)) = self.service_rows.borrow().clone() else {
            return;
        };
        self.showing_service_state.set(true);
        let (active, sensitive, subtitle) = match state {
            ServiceState::Active => (true, true, "Running".to_string()),
            ServiceState::Stopped(state) => (false, true, format!("Not running ({state})")),
            ServiceState::Missing => (false, false, "Not installed".to_string()),
            ServiceState::Unknown(error) => (false, false, format!("Cannot tell: {error}")),
        };
        switch.set_active(active);
        switch.set_sensitive(sensitive);
        switch.set_subtitle(&subtitle);
        install_row.set_visible(matches!(state, ServiceState::Missing));
        self.showing_service_state.set(false);
    }

    fn set_service_running(self: &Rc<Self>, running: bool) {
        let page = Rc::clone(self);
        glib::spawn_future_local(async move {
            let result = runtime::run_blocking(move || service::set_running(running)).await;
            if let Err(error) = result {
                page.store.toast_error("Could not change the service", &error);
            }
            page.refresh_service_state();
        });
    }

    fn now_group(self: &Rc<Self>) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder().title("Right Now").build();
        let bridge = self.store.live().bridge.clone();
        let bridge_text = match &bridge {
            BridgeStatus::Unknown => "Checking…".to_string(),
            BridgeStatus::Ready { version } => format!("Loaded, version {version}"),
            BridgeStatus::Outdated { loaded_version } => format!(
                "Version {loaded_version} loaded, {} needed: log out and back in",
                winhome::WANTED_BRIDGE_VERSION
            ),
            BridgeStatus::NotLoaded { reason } => format!("Not loaded: {}", one_line(reason)),
        };
        let bridge_row = adw::ActionRow::builder()
            .title("Window bridge")
            .subtitle_lines(2)
            .build();
        // Set after construction: construct-time text is parsed as markup.
        bridge_row.set_subtitle(&bridge_text);
        bridge_row.add_css_class("property");
        group.add(&bridge_row);

        let apply_row = adw::ButtonRow::builder()
            .title("_Apply Now")
            .use_underline(true)
            .start_icon_name(APPLY_ICON)
            .sensitive(bridge.is_ready())
            .build();
        if !bridge.is_ready() {
            apply_row.set_tooltip_text(Some(NEEDS_BRIDGE_TOOLTIP));
        }
        apply_row.connect_activated(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |row| page.apply_now(row)
        ));
        group.add(&apply_row);
        group
    }

    pub fn apply_now(self: &Rc<Self>, row: &adw::ButtonRow) {
        let config = self.store.config().clone();
        let cache_path = self.store.paths.cache.clone();
        let store = Rc::clone(&self.store);
        let row = row.clone();
        row.set_sensitive(false);
        glib::spawn_future_local(async move {
            let result = runtime::run(live::apply_now(config, cache_path)).await;
            row.set_sensitive(true);
            let report = match result {
                Ok(report) => report,
                Err(error) => {
                    store.toast_error("Could not apply", &error);
                    return;
                }
            };
            let title = match report.moved {
                0 if report.lines.is_empty() => "Everything is already where it belongs".to_string(),
                0 => "Nothing moved".to_string(),
                1 => "Moved 1 window".to_string(),
                count => format!("Moved {count} windows"),
            };
            let toast = adw::Toast::builder().title(title).build();
            if !report.lines.is_empty() {
                toast.set_button_label(Some(DETAILS_LABEL));
                let details = report.lines.join("\n");
                let toast_store = Rc::clone(&store);
                toast.connect_button_clicked(move |_| toast_store.show_details(APPLY_REPORT_HEADING, &details));
            }
            store.show_toast(toast);
            store.refresh_live();
        });
    }

    fn files_group(&self) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder().title("Files").build();
        let config_path = self.store.paths.config.clone();
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title("Config file")
            .subtitle_selectable(true)
            .build();
        // Set after construction: construct-time text is parsed as markup.
        row.set_subtitle(&config_path.display().to_string());
        row.add_css_class("property");
        let open_button = gtk::Button::builder()
            .icon_name(FOLDER_ICON)
            .tooltip_text("Show in Files")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        open_button.connect_clicked(move |button| {
            let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(&config_path)));
            let window = button.root().and_downcast::<gtk::Window>();
            launcher.open_containing_folder(window.as_ref(), gio::Cancellable::NONE, |_| {});
        });
        row.add_suffix(&open_button);
        group.add(&row);
        group
    }
}

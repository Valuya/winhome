//! The one place the app keeps its state: the config being edited, the last
//! view of the live session, debounced autosave and reload on outside edits.

use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, Ref, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use winhome::config::{default_cache_path, default_config_path, Config};

use crate::live::{self, LiveSnapshot};
use crate::runtime;
use crate::text::one_line;

/// Overrides for the config and cache paths, like the CLI's `--config`.
pub const CONFIG_PATH_VARIABLE: &str = "WINHOME_CONFIG";
pub const CACHE_PATH_VARIABLE: &str = "WINHOME_CACHE";

/// Quiet time after the last edit before the config is written.
const SAVE_DEBOUNCE: Duration = Duration::from_millis(400);
/// File monitors fire several events per write; wait for them to settle.
const RELOAD_DEBOUNCE: Duration = Duration::from_millis(250);
const TOAST_TIMEOUT_SECONDS: u32 = 4;
const CLOSE_RESPONSE: &str = "close";

#[derive(Debug, Clone)]
pub struct Paths {
    pub config: PathBuf,
    pub cache: PathBuf,
}

impl Paths {
    pub fn from_environment() -> Self {
        let from_variable = |name: &str| {
            std::env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        Self {
            config: from_variable(CONFIG_PATH_VARIABLE).unwrap_or_else(default_config_path),
            cache: from_variable(CACHE_PATH_VARIABLE).unwrap_or_else(default_cache_path),
        }
    }
}

/// What changed, so listeners can decide how much to rebuild.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// Rules or screen names were added, removed or renamed, or the file was
    /// reloaded: anything showing the config should be rebuilt.
    Config,
    /// New view of screens, windows and the bridge.
    Live,
}

type Listener = Rc<dyn Fn(Change)>;

pub struct Store {
    pub paths: Paths,
    config: RefCell<Config>,
    live: RefCell<LiveSnapshot>,
    toast_overlay: adw::ToastOverlay,
    listeners: RefCell<Vec<Listener>>,
    pending_save: RefCell<Option<glib::SourceId>>,
    pending_reload: RefCell<Option<glib::SourceId>>,
    /// What we last wrote or read, so our own writes do not trigger a reload.
    known_file_text: RefCell<Option<String>>,
    /// The file on disk does not parse: never overwrite it with our copy.
    saving_paused: Cell<bool>,
    file_monitor: RefCell<Option<gio::FileMonitor>>,
}

impl Store {
    pub fn new(paths: Paths, toast_overlay: adw::ToastOverlay) -> Rc<Self> {
        let file_text = std::fs::read_to_string(&paths.config).ok();
        let (config, load_error) = match &file_text {
            None => (Config::default(), None),
            Some(text) => match serde_json::from_str::<Config>(text) {
                Ok(config) => (config, None),
                Err(error) => (Config::default(), Some(error.to_string())),
            },
        };
        let store = Rc::new(Self {
            paths,
            config: RefCell::new(config),
            live: RefCell::new(LiveSnapshot::default()),
            toast_overlay,
            listeners: RefCell::new(Vec::new()),
            pending_save: RefCell::new(None),
            pending_reload: RefCell::new(None),
            known_file_text: RefCell::new(file_text),
            saving_paused: Cell::new(load_error.is_some()),
            file_monitor: RefCell::new(None),
        });
        if let Some(error) = load_error {
            store.toast(&format!(
                "{} does not parse ({error}). Fix it; changes here are not saved until then.",
                store.paths.config.display()
            ));
        }
        store.watch_file();
        store
    }

    pub fn config(&self) -> Ref<'_, Config> {
        self.config.borrow()
    }

    pub fn live(&self) -> Ref<'_, LiveSnapshot> {
        self.live.borrow()
    }

    pub fn subscribe(&self, listener: impl Fn(Change) + 'static) {
        self.listeners.borrow_mut().push(Rc::new(listener));
    }

    fn notify(&self, change: Change) {
        let listeners: Vec<Listener> = self.listeners.borrow().clone();
        for listener in listeners {
            listener(change);
        }
    }

    /// A field edit: the widget already shows it, nothing to rebuild.
    pub fn edit<R>(self: &Rc<Self>, change: impl FnOnce(&mut Config) -> R) -> R {
        let result = change(&mut self.config.borrow_mut());
        self.schedule_save();
        result
    }

    /// An edit that changes the shape of the config; every view rebuilds.
    pub fn edit_structure<R>(self: &Rc<Self>, change: impl FnOnce(&mut Config) -> R) -> R {
        let result = self.edit(change);
        self.notify(Change::Config);
        result
    }

    pub fn set_live(&self, snapshot: LiveSnapshot) {
        *self.live.borrow_mut() = snapshot;
        self.notify(Change::Live);
    }

    pub fn refresh_live(self: &Rc<Self>) {
        let store = Rc::clone(self);
        glib::spawn_future_local(async move {
            let snapshot = runtime::run(live::snapshot()).await;
            store.set_live(snapshot);
        });
    }

    // ------------------------------------------------------------- toasts

    pub fn toast(&self, message: &str) {
        let toast = adw::Toast::builder()
            .title(glib::markup_escape_text(&one_line(message)))
            .timeout(TOAST_TIMEOUT_SECONDS)
            .build();
        self.toast_overlay.add_toast(toast);
    }

    pub fn show_toast(&self, toast: adw::Toast) {
        self.toast_overlay.add_toast(toast);
    }

    pub fn toast_error(&self, context: &str, error: &anyhow::Error) {
        self.toast(&format!("{context}: {error}"));
    }

    /// Longer text than a toast holds, e.g. what "apply now" did.
    pub fn show_details(&self, heading: &str, details: &str) {
        let dialog = adw::AlertDialog::builder()
            .heading(heading)
            .body(details)
            .build();
        dialog.add_response(CLOSE_RESPONSE, "_Close");
        dialog.present(Some(&self.toast_overlay));
    }

    // ------------------------------------------------------------- saving

    fn schedule_save(self: &Rc<Self>) {
        if let Some(previous) = self.pending_save.borrow_mut().take() {
            previous.remove();
        }
        let weak_store = Rc::downgrade(self);
        let source = glib::timeout_add_local_once(SAVE_DEBOUNCE, move || {
            if let Some(store) = weak_store.upgrade() {
                store.pending_save.borrow_mut().take();
                store.save_now();
            }
        });
        *self.pending_save.borrow_mut() = Some(source);
    }

    /// Write any edit still waiting for its debounce, e.g. when closing.
    pub fn flush(self: &Rc<Self>) {
        if let Some(pending) = self.pending_save.borrow_mut().take() {
            pending.remove();
            self.write_file();
            let config = self.config.borrow().clone();
            if let Err(error) = winhome::shortcuts::sync(&config) {
                eprintln!("winhome-settings: updating shortcuts: {error:#}");
            }
        }
    }

    fn write_file(&self) -> bool {
        if self.saving_paused.get() {
            return false;
        }
        if let Err(error) = self.config.borrow().save(&self.paths.config) {
            self.toast_error("Could not save", &error);
            return false;
        }
        *self.known_file_text.borrow_mut() = std::fs::read_to_string(&self.paths.config).ok();
        true
    }

    fn save_now(self: &Rc<Self>) {
        if !self.write_file() {
            return;
        }
        let config = self.config.borrow().clone();
        let store = Rc::clone(self);
        glib::spawn_future_local(async move {
            let synced = runtime::run_blocking(move || winhome::shortcuts::sync(&config)).await;
            if let Err(error) = synced {
                store.toast_error("Could not update the keyboard shortcuts", &error);
            }
        });
    }

    // ---------------------------------------------------- outside edits

    fn watch_file(self: &Rc<Self>) {
        let file = gio::File::for_path(&self.paths.config);
        let monitor = match file.monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
            Ok(monitor) => monitor,
            Err(error) => {
                eprintln!("winhome-settings: not watching the config: {error}");
                return;
            }
        };
        let weak_store = Rc::downgrade(self);
        monitor.connect_changed(move |_, _, _, _| {
            if let Some(store) = weak_store.upgrade() {
                store.schedule_reload();
            }
        });
        *self.file_monitor.borrow_mut() = Some(monitor);
    }

    fn schedule_reload(self: &Rc<Self>) {
        if let Some(previous) = self.pending_reload.borrow_mut().take() {
            previous.remove();
        }
        let weak_store = Rc::downgrade(self);
        let source = glib::timeout_add_local_once(RELOAD_DEBOUNCE, move || {
            if let Some(store) = weak_store.upgrade() {
                store.pending_reload.borrow_mut().take();
                store.reload_if_changed();
            }
        });
        *self.pending_reload.borrow_mut() = Some(source);
    }

    fn reload_if_changed(self: &Rc<Self>) {
        let Ok(text) = std::fs::read_to_string(&self.paths.config) else {
            return;
        };
        if self.known_file_text.borrow().as_deref() == Some(text.as_str()) {
            return;
        }
        *self.known_file_text.borrow_mut() = Some(text.clone());
        match serde_json::from_str::<Config>(&text) {
            Ok(config) => {
                if let Some(pending) = self.pending_save.borrow_mut().take() {
                    pending.remove();
                }
                *self.config.borrow_mut() = config;
                self.saving_paused.set(false);
                self.notify(Change::Config);
                self.toast("Reloaded the config, it was changed outside WinHome");
            }
            Err(error) => {
                self.saving_paused.set(true);
                self.toast(&format!(
                    "The config file no longer parses ({error}). Changes here are not saved until it is fixed."
                ));
            }
        }
    }
}

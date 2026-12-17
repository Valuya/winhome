//! "Add app": pick one of the open windows and get a rule prefilled with
//! where it sits right now, or start from a blank rule.

use adw::prelude::*;
use gtk::glib;
use std::cell::RefCell;
use std::rc::Rc;

use winhome::cache::Cache;
use winhome::config::{Config, Place, WindowRule};
use winhome::new_rule_identity;
use winhome::resolve::{current_place, resolve_screens, screen_name_of};
use winhome::shell::ShellWindow;

use crate::app_icons;
use crate::live::LiveSnapshot;
use crate::store::Store;
use crate::APPLICATION_ID;

const ADD_ICON: &str = "list-add-symbolic";
const ALREADY_ADDED_ICON: &str = "object-select-symbolic";
const POPOVER_WIDTH: i32 = 320;
const LIST_MAXIMUM_HEIGHT: i32 = 360;
const ROW_ICON_SIZE: i32 = 32;
const BLANK_RULE_NAME: &str = "New app";
const NO_BRIDGE_TEXT: &str =
    "Open windows show up here once the window bridge is loaded.";
const NO_WINDOWS_TEXT: &str = "No open windows to add.";

pub struct AddAppPopover {
    menu_button: gtk::MenuButton,
    list: gtk::ListBox,
    status: gtk::Label,
    /// The windows behind the list rows, in row order.
    shown_windows: RefCell<Vec<ShellWindow>>,
    store: Rc<Store>,
    on_added: Box<dyn Fn(usize)>,
}

impl AddAppPopover {
    /// `on_added` gets the index of the new rule.
    pub fn new(store: &Rc<Store>, on_added: impl Fn(usize) + 'static) -> Rc<Self> {
        let heading = gtk::Label::builder()
            .label("Add an App From an Open Window")
            .halign(gtk::Align::Start)
            .wrap(true)
            .css_classes(["heading"])
            .margin_start(6)
            .margin_end(6)
            .margin_top(6)
            .build();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["add-app-list"])
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(LIST_MAXIMUM_HEIGHT)
            .child(&list)
            .build();
        let status = gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["dimmed"])
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .visible(false)
            .build();
        let blank_button = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .label("_Blank Rule")
                    .icon_name("document-new-symbolic")
                    .use_underline(true)
                    .build(),
            )
            .css_classes(["flat"])
            .build();

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .width_request(POPOVER_WIDTH)
            .build();
        content.append(&heading);
        content.append(&scrolled);
        content.append(&status);
        content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        content.append(&blank_button);

        let popover = gtk::Popover::builder().child(&content).build();
        let menu_button = gtk::MenuButton::builder()
            .icon_name(ADD_ICON)
            .tooltip_text("Add App (Ctrl+N)")
            .popover(&popover)
            .build();

        let page = Rc::new(Self {
            menu_button,
            list,
            status,
            shown_windows: RefCell::new(Vec::new()),
            store: Rc::clone(store),
            on_added: Box::new(on_added),
        });

        popover.connect_show(glib::clone!(
            #[weak]
            page,
            move |_| page.refresh()
        ));
        blank_button.connect_clicked(glib::clone!(
            #[weak]
            page,
            move |_| {
                page.menu_button.popdown();
                page.add_blank_rule();
            }
        ));
        page.list.connect_row_activated(glib::clone!(
            #[weak]
            page,
            move |_, row| {
                let window = usize::try_from(row.index())
                    .ok()
                    .and_then(|index| page.shown_windows.borrow().get(index).cloned());
                if let Some(window) = window {
                    page.menu_button.popdown();
                    page.add_from_window(&window);
                }
            }
        ));
        page.fill(true);
        page
    }

    pub fn menu_button(&self) -> &gtk::MenuButton {
        &self.menu_button
    }

    pub fn popup(&self) {
        self.menu_button.popup();
    }

    /// Show what we know at once, then again with a fresh window list.
    fn refresh(self: &Rc<Self>) {
        self.fill(true);
        // Keyboard users land on the first window, ready for Enter.
        let list = self.list.clone();
        glib::idle_add_local_once(move || {
            if let Some(first_row) = list.row_at_index(0) {
                first_row.grab_focus();
            }
        });
        let page = Rc::clone(self);
        glib::spawn_future_local(async move {
            let snapshot = crate::runtime::run(crate::live::snapshot()).await;
            page.store.set_live(snapshot);
            page.fill(false);
        });
    }

    fn addable_windows(live: &LiveSnapshot) -> Vec<ShellWindow> {
        let mut windows: Vec<ShellWindow> = live
            .windows
            .iter()
            .filter(|window| window.is_placeable())
            .filter(|window| {
                !window.app_id.starts_with(APPLICATION_ID) && window.wm_class != APPLICATION_ID
            })
            .cloned()
            .collect();
        windows.sort_by_key(|window| std::cmp::Reverse(window.user_time));
        windows
    }

    /// `force`: rebuild even if the same windows are listed (marks may change).
    fn fill(self: &Rc<Self>, force: bool) {
        let (windows, lists_windows) = {
            let live = self.store.live();
            (Self::addable_windows(&live), live.bridge.lists_windows())
        };
        // Refilling an unchanged list would only lose the keyboard focus.
        let window_ids = |windows: &[ShellWindow]| -> Vec<String> {
            windows.iter().map(|window| window.id.clone()).collect()
        };
        let unchanged = !force
            && self.list.first_child().is_some()
            && window_ids(&windows) == window_ids(&self.shown_windows.borrow());
        if unchanged {
            return;
        }
        self.list.remove_all();
        let status_text = if !lists_windows {
            Some(NO_BRIDGE_TEXT)
        } else if windows.is_empty() {
            Some(NO_WINDOWS_TEXT)
        } else {
            None
        };
        self.status.set_visible(status_text.is_some());
        self.status.set_label(status_text.unwrap_or_default());
        self.list.set_visible(status_text.is_none());

        for window in &windows {
            self.list.append(&self.window_row(window));
        }
        *self.shown_windows.borrow_mut() = windows;
    }

    fn window_row(&self, window: &ShellWindow) -> gtk::ListBoxRow {
        let application = app_icons::application_for_window(window);
        let name = application
            .as_ref()
            .map(|application| application.display_name().to_string())
            .unwrap_or_else(|| window.friendly_name());
        let existing_rule = self
            .store
            .config()
            .rule_for(window)
            .map(|(_, rule)| rule.window.clone());

        let name_label = gtk::Label::builder()
            .label(&name)
            .halign(gtk::Align::Start)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["heading"])
            .build();
        let title_label = gtk::Label::builder()
            .label(window.short_title())
            .halign(gtk::Align::Start)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["caption", "dimmed"])
            .build();
        let texts = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .spacing(2)
            .build();
        texts.append(&name_label);
        if !window.title.trim().is_empty() && window.title.trim() != name {
            texts.append(&title_label);
        }

        let content = gtk::Box::builder()
            .spacing(12)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        content.append(&app_icons::icon_image(application.as_ref(), ROW_ICON_SIZE));
        content.append(&texts);
        if let Some(rule_name) = existing_rule {
            let mark = gtk::Image::builder()
                .icon_name(ALREADY_ADDED_ICON)
                .tooltip_text(format!("Already in your apps as “{rule_name}”"))
                .css_classes(["dimmed"])
                .build();
            content.append(&mark);
        }
        gtk::ListBoxRow::builder()
            .activatable(true)
            .child(&content)
            .tooltip_text(window.title.trim())
            .build()
    }

    fn add_rule(&self, rule: WindowRule) {
        let name = rule.window.clone();
        let index = self.store.config().windows.len();
        (self.on_added)(index);
        self.store.edit_structure(|config| config.windows.push(rule));
        self.store.toast(&format!("Added “{name}”"));
    }

    fn add_from_window(&self, window: &ShellWindow) {
        let rule = {
            let config = self.store.config();
            let live = self.store.live();
            let cache = Cache::load_or_default(&self.store.paths.cache);
            rule_from_window(&config, &live, &cache, window)
        };
        self.add_rule(rule);
    }

    fn add_blank_rule(&self) {
        let name = unused_name(&self.store.config(), BLANK_RULE_NAME);
        self.add_rule(WindowRule {
            window: name,
            ..Default::default()
        });
    }
}

/// `base`, or `base 2`, `base 3`… whichever no rule uses yet.
fn unused_name(config: &Config, base: &str) -> String {
    let taken = |candidate: &str| {
        config
            .windows
            .iter()
            .any(|rule| rule.window.eq_ignore_ascii_case(candidate))
    };
    if !taken(base) {
        return base.to_string();
    }
    (2..)
        .map(|number| format!("{base} {number}"))
        .find(|candidate| !taken(candidate))
        .expect("an unused name")
}

/// A rule for `window` with its current screen and spot as home.
fn rule_from_window(
    config: &Config,
    live: &LiveSnapshot,
    cache: &Cache,
    window: &ShellWindow,
) -> WindowRule {
    let (name, matcher) = new_rule_identity(config, window);
    let map = resolve_screens(config, &live.screens, cache);
    let screen = screen_name_of(window.monitor, &live.screens, &map);
    let place = live
        .screens
        .iter()
        .find(|screen| screen.monitor_index == Some(window.monitor))
        .and_then(|screen| screen.work_area)
        .and_then(|work_area| current_place(window, &work_area))
        .map(Place::from_rect);
    let application_id = window.app_id_stem();
    let launch = (!application_id.is_empty())
        .then(|| format!("gtk-launch {}", shell_words::quote(&application_id)));
    WindowRule {
        window: name,
        screen,
        place,
        launch,
        matcher,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unused_name_counts_up() {
        let config = Config {
            windows: vec![
                WindowRule {
                    window: "New app".to_string(),
                    ..Default::default()
                },
                WindowRule {
                    window: "new app 2".to_string(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(unused_name(&config, BLANK_RULE_NAME), "New app 3");
        assert_eq!(unused_name(&Config::default(), BLANK_RULE_NAME), "New app");
    }
}

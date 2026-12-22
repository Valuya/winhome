//! The Screens page: what is connected right now, drawn as GNOME arranges
//! it, and the screen names of the config with the aliases behind them.

use adw::prelude::*;
use gtk::glib;
use std::cell::RefCell;
use std::rc::Rc;

use winhome::cache::Cache;
use winhome::config::{Aliases, Config};
use winhome::resolve::{resolve_screens, ScreenMap};
use winhome::shell::Screen;

use crate::screen_layout::{self, ScreenTile, UNNAMED_LABEL};
use crate::store::Store;

const SCREEN_ICON: &str = "video-display-symbolic";
const MATCHED_ICON: &str = "object-select-symbolic";
const REMOVE_ICON: &str = "edit-delete-symbolic";
const ADD_ICON: &str = "list-add-symbolic";
const PICK_SCREEN_ICON: &str = "find-location-symbolic";
const UNDO_LABEL: &str = "Undo";
const ADD_RESPONSE: &str = "add";
const CANCEL_RESPONSE: &str = "cancel";
/// Used only to ask the resolver which screen one alias picks.
const PROBE_NAME: &str = "probe";

pub struct ScreensPage {
    root: adw::PreferencesPage,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
    /// The screen name whose row is open, kept across rebuilds.
    expanded_name: RefCell<Option<String>>,
    store: Rc<Store>,
}

/// Which connected screen this single alias would pick, if any.
fn alias_target(alias: &str, screens: &[Screen]) -> Option<usize> {
    let mut probe = Config::default();
    probe
        .screens
        .insert(PROBE_NAME.to_string(), Aliases::One(alias.to_string()));
    resolve_screens(&probe, screens, &Cache::default())
        .get(PROBE_NAME)
        .copied()
}

/// What a role alias such as `@builtin` stands for.
fn alias_meaning(alias: &str) -> Option<String> {
    let role = alias.trim().strip_prefix('@')?.to_lowercase();
    let meaning = match role.as_str() {
        "builtin" | "laptop" | "internal" => "The laptop's own panel".to_string(),
        "primary" => "GNOME's primary screen".to_string(),
        "external" => "Any external screen".to_string(),
        "leftmost" | "first" => "The leftmost screen".to_string(),
        "rightmost" | "last" => "The rightmost screen".to_string(),
        "any" => "Any screen not taken yet".to_string(),
        number => match number.parse::<usize>() {
            Ok(position) => format!("Screen {position} from the left"),
            Err(_) => return None,
        },
    };
    Some(meaning)
}

fn screen_description(screen: &Screen) -> String {
    let mut parts = vec![screen.connector.clone()];
    if screen.width > 0 && screen.height > 0 {
        parts.push(format!("{} × {}", screen.width, screen.height));
    }
    if screen.primary {
        parts.push("primary".to_string());
    }
    if screen.builtin {
        parts.push("built-in".to_string());
    }
    parts.retain(|part| !part.is_empty());
    parts.join(" · ")
}

fn name_of_screen(map: &ScreenMap, screen_index: usize) -> Option<String> {
    map.iter()
        .find(|(_, index)| **index == screen_index)
        .map(|(name, _)| name.clone())
}

fn aliases_from(list: Vec<String>) -> Aliases {
    if list.len() == 1 {
        Aliases::One(list.into_iter().next().unwrap_or_default())
    } else {
        Aliases::Many(list)
    }
}

fn alias_list(aliases: &Aliases) -> Vec<String> {
    aliases.as_slice().into_iter().map(str::to_string).collect()
}

/// Rename a screen in place, keeping its position, and follow it in the
/// rules and options that point at it.
pub fn rename_screen(config: &mut Config, old_name: &str, new_name: &str) {
    let screens = std::mem::take(&mut config.screens);
    config.screens = screens
        .into_iter()
        .map(|(name, aliases)| {
            if name == old_name {
                (new_name.to_string(), aliases)
            } else {
                (name, aliases)
            }
        })
        .collect();
    for rule in &mut config.windows {
        if rule.screen.as_deref() == Some(old_name) {
            rule.screen = Some(new_name.to_string());
        }
    }
    if config.options.default_screen.as_deref() == Some(old_name) {
        config.options.default_screen = Some(new_name.to_string());
    }
    if let Some(settings) = config.screen_settings.shift_remove(old_name) {
        config.screen_settings.insert(new_name.to_string(), settings);
    }
}

impl ScreensPage {
    pub fn new(store: &Rc<Store>) -> Rc<Self> {
        let page = Rc::new(Self {
            root: adw::PreferencesPage::new(),
            groups: RefCell::new(Vec::new()),
            expanded_name: RefCell::new(None),
            store: Rc::clone(store),
        });
        let weak_page = Rc::downgrade(&page);
        store.subscribe(move |_| {
            if let Some(page) = weak_page.upgrade() {
                page.rebuild();
            }
        });
        page.rebuild();
        page
    }

    /// Open this screen name's row, now and across rebuilds.
    pub fn expand_name(self: &Rc<Self>, name: &str) {
        *self.expanded_name.borrow_mut() = Some(name.to_string());
        self.rebuild();
    }

    pub fn widget(&self) -> &adw::PreferencesPage {
        &self.root
    }

    fn rebuild(self: &Rc<Self>) {
        for group in self.groups.borrow_mut().drain(..) {
            self.root.remove(&group);
        }
        let screens = self.store.live().screens.clone();
        let map = {
            let config = self.store.config();
            let cache = Cache::load_or_default(&self.store.paths.cache);
            resolve_screens(&config, &screens, &cache)
        };
        let groups = vec![
            self.connected_group(&screens, &map),
            self.names_group(&screens, &map),
        ];
        for group in &groups {
            self.root.add(group);
        }
        *self.groups.borrow_mut() = groups;
    }

    // ---------------------------------------------------- connected screens

    fn connected_group(self: &Rc<Self>, screens: &[Screen], map: &ScreenMap) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title("Connected Screens")
            .description("As GNOME arranges them right now")
            .build();
        if screens.is_empty() {
            let row = adw::ActionRow::builder()
                .title("No screen information")
                .subtitle("WinHome reads screens from GNOME's display settings; they did not answer")
                .build();
            group.add(&row);
            return group;
        }

        let tiles: Vec<ScreenTile> = screens
            .iter()
            .enumerate()
            .map(|(index, screen)| ScreenTile {
                x: screen.x,
                y: screen.y,
                width: screen.width,
                height: screen.height,
                name: name_of_screen(map, index),
                model: screen.label(),
            })
            .collect();
        let layout = screen_layout::layout_view(tiles);
        let frame = gtk::Frame::builder()
            .child(&layout)
            .css_classes(["view", "screen-layout-frame"])
            .margin_bottom(12)
            .build();
        group.add(&frame);

        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        for (index, screen) in screens.iter().enumerate() {
            list.append(&self.connected_row(screen, name_of_screen(map, index)));
        }
        group.add(&list);
        group
    }

    fn connected_row(self: &Rc<Self>, screen: &Screen, name: Option<String>) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .build();
        // Set after construction: construct-time text is parsed as markup.
        row.set_title(&screen.label());
        row.set_subtitle(&screen_description(screen));
        row.add_prefix(&gtk::Image::from_icon_name(SCREEN_ICON));
        match name {
            Some(name) => {
                let tag = gtk::Label::builder()
                    .label(&name)
                    .valign(gtk::Align::Center)
                    .css_classes(["screen-name-tag"])
                    .build();
                row.add_suffix(&tag);
            }
            None => {
                let button = gtk::Button::builder()
                    .label("_Name It…")
                    .use_underline(true)
                    .valign(gtk::Align::Center)
                    .tooltip_text(format!("Give this screen a name ({UNNAMED_LABEL} now)"))
                    .build();
                let screen_id = screen.id.clone();
                button.connect_clicked(glib::clone!(
                    #[weak(rename_to = page)]
                    self,
                    move |button| page.ask_new_name(button, Some(screen_id.clone()))
                ));
                row.add_suffix(&button);
            }
        }
        row
    }

    // -------------------------------------------------------- screen names

    fn names_group(self: &Rc<Self>, screens: &[Screen], map: &ScreenMap) -> adw::PreferencesGroup {
        let add_button = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .label("_Add Name")
                    .icon_name(ADD_ICON)
                    .use_underline(true)
                    .build(),
            )
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        add_button.connect_clicked(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |button| page.ask_new_name(button, None)
        ));
        let group = adw::PreferencesGroup::builder()
            .title("Screen Names")
            .description(
                "A name stands for one or more physical screens: list the home and the office \
                 monitor under the same name. The first alias that matches a connected screen wins.",
            )
            .header_suffix(&add_button)
            .build();

        let names: Vec<(String, Vec<String>)> = self
            .store
            .config()
            .screens
            .iter()
            .map(|(name, aliases)| (name.clone(), alias_list(aliases)))
            .collect();
        if names.is_empty() {
            let row = adw::ActionRow::builder()
                .title("No screen names yet")
                .subtitle("Name a connected screen above, or add a name")
                .build();
            group.add(&row);
        }
        for (name, aliases) in names {
            group.add(&self.name_row(&name, &aliases, screens, map));
        }
        group
    }

    fn name_row(
        self: &Rc<Self>,
        name: &str,
        aliases: &[String],
        screens: &[Screen],
        map: &ScreenMap,
    ) -> adw::ExpanderRow {
        let connected = map.get(name).and_then(|index| screens.get(*index));
        let subtitle = match connected {
            Some(screen) => format!("Connected: {}", screen.label()),
            None => "Not connected".to_string(),
        };
        let row = adw::ExpanderRow::builder()
            .use_markup(false)
            .build();
        // Set after construction: construct-time text is parsed as markup.
        row.set_title(name);
        row.set_subtitle(&subtitle);
        let icon = gtk::Image::from_icon_name(SCREEN_ICON);
        icon.add_css_class(if connected.is_some() { "accent" } else { "dimmed" });
        row.add_prefix(&icon);
        row.set_expanded(self.expanded_name.borrow().as_deref() == Some(name));
        let own_name = name.to_string();
        row.connect_expanded_notify(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |row| {
                let mut expanded_name = page.expanded_name.borrow_mut();
                if row.is_expanded() {
                    *expanded_name = Some(own_name.clone());
                } else if expanded_name.as_deref() == Some(own_name.as_str()) {
                    *expanded_name = None;
                }
            }
        ));

        let rename_entry = adw::EntryRow::builder()
            .use_markup(false)
            .title("Name")
            .text(name)
            .show_apply_button(true)
            .build();
        let old_name = name.to_string();
        rename_entry.connect_apply(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |entry| page.rename(&old_name, entry)
        ));
        row.add_row(&rename_entry);

        for (position, alias) in aliases.iter().enumerate() {
            row.add_row(&self.alias_row(name, position, alias, screens));
        }
        row.add_row(&self.add_alias_row(name, screens));
        crate::screen_settings_rows::add_rows(&self.store, &row, name, connected);

        let delete_row = adw::ButtonRow::builder()
            .title("_Delete Name")
            .use_underline(true)
            .start_icon_name(REMOVE_ICON)
            .build();
        delete_row.add_css_class("destructive-action");
        let deleted_name = name.to_string();
        delete_row.connect_activated(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_| page.delete_name(&deleted_name)
        ));
        row.add_row(&delete_row);
        row
    }

    fn alias_row(
        self: &Rc<Self>,
        name: &str,
        position: usize,
        alias: &str,
        screens: &[Screen],
    ) -> adw::ActionRow {
        let target = alias_target(alias, screens).and_then(|index| screens.get(index));
        let meaning = alias_meaning(alias);
        let subtitle = match (target, meaning) {
            (Some(screen), Some(meaning)) => format!("{meaning} · now {}", screen.label()),
            (Some(screen), None) => format!("Matches {} ({})", screen.label(), screen.connector),
            (None, Some(meaning)) => format!("{meaning} · nothing connected matches"),
            (None, None) => "Nothing connected matches".to_string(),
        };
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title_selectable(true)
            .build();
        // Set after construction: construct-time text is parsed as markup.
        row.set_title(alias);
        row.set_subtitle(&subtitle);
        let mark = gtk::Image::builder()
            .icon_name(MATCHED_ICON)
            .tooltip_text("Matches a connected screen")
            .css_classes(["success"])
            .opacity(if target.is_some() { 1.0 } else { 0.0 })
            .build();
        row.add_prefix(&mark);
        let remove_button = gtk::Button::builder()
            .icon_name(REMOVE_ICON)
            .tooltip_text("Remove alias")
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        let name = name.to_string();
        remove_button.connect_clicked(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_| page.edit_aliases(&name, move |aliases| {
                if position < aliases.len() {
                    aliases.remove(position);
                }
            })
        ));
        row.add_suffix(&remove_button);
        row
    }

    fn add_alias_row(self: &Rc<Self>, name: &str, screens: &[Screen]) -> adw::EntryRow {
        let entry = adw::EntryRow::builder()
            .use_markup(false)
            .title("Add alias: id, model, connector or @builtin")
            .show_apply_button(true)
            .build();
        let target_name = name.to_string();
        entry.connect_apply(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |entry| {
                let alias = entry.text().trim().to_string();
                if !alias.is_empty() {
                    page.add_alias(&target_name, alias);
                }
            }
        ));

        if !screens.is_empty() {
            let choices = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(2)
                .build();
            let heading = gtk::Label::builder()
                .label("Add a Connected Screen")
                .halign(gtk::Align::Start)
                .margin_start(6)
                .margin_bottom(4)
                .css_classes(["heading"])
                .build();
            choices.append(&heading);
            let popover = gtk::Popover::builder().child(&choices).build();
            for screen in screens {
                let label = format!("{} · {}", screen.label(), screen.connector);
                let button = gtk::Button::builder()
                    .label(&label)
                    .css_classes(["flat"])
                    .build();
                if let Some(child) = button.child() {
                    child.set_halign(gtk::Align::Start);
                }
                let screen_id = screen.id.clone();
                let target_name = name.to_string();
                button.connect_clicked(glib::clone!(
                    #[weak(rename_to = page)]
                    self,
                    #[weak]
                    popover,
                    move |_| {
                        popover.popdown();
                        page.add_alias(&target_name, screen_id.clone());
                    }
                ));
                choices.append(&button);
            }
            let pick_button = gtk::MenuButton::builder()
                .icon_name(PICK_SCREEN_ICON)
                .tooltip_text("Pick a connected screen")
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .popover(&popover)
                .build();
            entry.add_suffix(&pick_button);
        }
        entry
    }

    // ------------------------------------------------------------ editing

    fn edit_aliases(&self, name: &str, change: impl FnOnce(&mut Vec<String>) + 'static) {
        let store = Rc::clone(&self.store);
        let name = name.to_string();
        // Deferred: the rebuild destroys the widget that asked for it.
        glib::idle_add_local_once(move || {
            store.edit_structure(|config| {
                if let Some(aliases) = config.screens.get_mut(&name) {
                    let mut list = alias_list(aliases);
                    change(&mut list);
                    *aliases = aliases_from(list);
                }
            });
        });
    }

    fn add_alias(&self, name: &str, alias: String) {
        let already_there = self
            .store
            .config()
            .screens
            .get(name)
            .is_some_and(|aliases| aliases.as_slice().contains(&alias.as_str()));
        if already_there {
            self.store.toast(&format!("“{name}” already has that alias"));
            return;
        }
        self.edit_aliases(name, move |aliases| aliases.push(alias));
    }

    fn rename(&self, old_name: &str, entry: &adw::EntryRow) {
        let new_name = entry.text().trim().to_string();
        if new_name == old_name {
            return;
        }
        if new_name.is_empty() {
            self.store.toast("A screen needs a name");
            entry.set_text(old_name);
            return;
        }
        if self.store.config().screens.contains_key(&new_name) {
            self.store.toast(&format!("There is already a screen called “{new_name}”"));
            entry.set_text(old_name);
            return;
        }
        let store = Rc::clone(&self.store);
        *self.expanded_name.borrow_mut() = Some(new_name.clone());
        let old_name = old_name.to_string();
        glib::idle_add_local_once(move || {
            store.edit_structure(|config| rename_screen(config, &old_name, &new_name));
        });
    }

    fn delete_name(&self, name: &str) {
        let store = Rc::clone(&self.store);
        let name = name.to_string();
        glib::idle_add_local_once(move || {
            let removed = store.edit_structure(|config| {
                let settings = config.screen_settings.shift_remove(&name);
                config.screens.shift_remove_full(&name).map(|found| (found, settings))
            });
            let Some(((position, removed_name, aliases), settings)) = removed else {
                return;
            };
            let toast = adw::Toast::builder()
                .title(glib::markup_escape_text(&format!("Deleted “{removed_name}”")))
                .button_label(UNDO_LABEL)
                .build();
            let undo_store = Rc::clone(&store);
            toast.connect_button_clicked(move |_| {
                let (name, aliases) = (removed_name.clone(), aliases.clone());
                undo_store.edit_structure(|config| {
                    let position = position.min(config.screens.len());
                    config.screens.shift_insert(position, name, aliases);
                    if let Some(settings) = settings {
                        config.screen_settings.insert(removed_name.clone(), settings);
                    }
                });
            });
            store.show_toast(toast);
        });
    }

    /// Ask for a new screen name; with `screen_id`, it starts out as that
    /// connected screen.
    fn ask_new_name(self: &Rc<Self>, parent: &impl IsA<gtk::Widget>, screen_id: Option<String>) {
        let entry = gtk::Entry::builder()
            .placeholder_text("left, laptop, office…")
            .activates_default(true)
            .build();
        let dialog = adw::AlertDialog::builder()
            .heading(if screen_id.is_some() {
                "Name This Screen"
            } else {
                "Add a Screen Name"
            })
            .body("Rules use this name to say where an app lives.")
            .extra_child(&entry)
            .default_response(ADD_RESPONSE)
            .close_response(CANCEL_RESPONSE)
            .build();
        dialog.add_responses(&[(CANCEL_RESPONSE, "_Cancel"), (ADD_RESPONSE, "_Add")]);
        dialog.set_response_appearance(ADD_RESPONSE, adw::ResponseAppearance::Suggested);
        dialog.set_response_enabled(ADD_RESPONSE, false);
        let store = Rc::clone(&self.store);
        entry.connect_changed(glib::clone!(
            #[weak]
            dialog,
            #[strong]
            store,
            move |entry| {
                let name = entry.text().trim().to_string();
                let usable = !name.is_empty() && !store.config().screens.contains_key(&name);
                dialog.set_response_enabled(ADD_RESPONSE, usable);
            }
        ));
        dialog.connect_response(Some(ADD_RESPONSE), move |_, _| {
            let name = entry.text().trim().to_string();
            let aliases: Vec<String> = screen_id.iter().cloned().collect();
            store.edit_structure(|config| {
                config.screens.insert(name, aliases_from(aliases));
            });
        });
        dialog.present(Some(parent));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winhome::config::WindowRule;

    #[test]
    fn rename_keeps_order_and_follows_references() {
        let mut config = Config::default();
        config
            .screens
            .insert("left".to_string(), Aliases::One("@1".to_string()));
        config
            .screens
            .insert("right".to_string(), Aliases::One("@2".to_string()));
        config.windows.push(WindowRule {
            window: "Slack".to_string(),
            screen: Some("left".to_string()),
            ..Default::default()
        });
        config.options.default_screen = Some("left".to_string());

        rename_screen(&mut config, "left", "office");

        let names: Vec<&String> = config.screens.keys().collect();
        assert_eq!(names, ["office", "right"]);
        assert_eq!(config.windows[0].screen.as_deref(), Some("office"));
        assert_eq!(config.options.default_screen.as_deref(), Some("office"));
    }

    #[test]
    fn role_aliases_are_explained() {
        assert_eq!(alias_meaning("@builtin").as_deref(), Some("The laptop's own panel"));
        assert_eq!(alias_meaning("@2").as_deref(), Some("Screen 2 from the left"));
        assert_eq!(alias_meaning("DEL:U2720Q:123"), None);
    }

    #[test]
    fn single_alias_stays_a_string() {
        assert!(matches!(aliases_from(vec!["@1".to_string()]), Aliases::One(_)));
        assert!(matches!(aliases_from(Vec::new()), Aliases::Many(_)));
    }
}

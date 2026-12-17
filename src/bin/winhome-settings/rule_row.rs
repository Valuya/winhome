//! One app rule as an expander row: collapsed it says where the app lives,
//! expanded it edits everything about it.

use adw::prelude::*;
use gtk::glib;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use winhome::config::{Match, Place, WindowRule};
use winhome::focus::FocusOutcome;

use crate::app_icons;
use crate::drawing;
use crate::live;
use crate::placement_picker::PlacementPicker;
use crate::runtime;
use crate::shortcut_dialog::{self, ShortcutChoice};
use crate::store::Store;
use crate::text::{one_line, rule_summary, shortcut_label};

const ICON_SIZE: i32 = 32;
const THUMBNAIL_WIDTH: i32 = 42;
const THUMBNAIL_HEIGHT: i32 = 27;
const STAY_ON_CURRENT_SCREEN: &str = "Stay on current screen";
const UNDEFINED_SCREEN_SUFFIX: &str = " (not defined)";
const NO_SHORTCUT_TEXT: &str = "None";
const NEEDS_BRIDGE_TOOLTIP: &str = "Needs the window bridge, see the banner at the top";
const CAPTURE_ICON: &str = "view-pin-symbolic";
const FOCUS_ICON: &str = "go-jump-symbolic";
const DELETE_ICON: &str = "user-trash-symbolic";
const CLEAR_ICON: &str = "edit-clear-symbolic";
const UNDO_LABEL: &str = "Undo";

/// What every rule row needs from the page around it.
pub struct RuleRowContext {
    pub store: Rc<Store>,
    /// The rule whose row is open, kept across rebuilds.
    pub expanded_rule: Rc<Cell<Option<usize>>>,
    /// Width / height of each named screen that is connected right now.
    pub screen_aspect_ratios: HashMap<String, f64>,
}

fn edit_rule(store: &Rc<Store>, rule_index: usize, change: impl FnOnce(&mut WindowRule)) {
    store.edit(|config| {
        if let Some(rule) = config.windows.get_mut(rule_index) {
            change(rule);
        }
    });
}

fn current_rule(store: &Store, rule_index: usize) -> Option<WindowRule> {
    store.config().windows.get(rule_index).cloned()
}

fn non_empty(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub fn build(context: &Rc<RuleRowContext>, rule_index: usize) -> adw::ExpanderRow {
    let store = &context.store;
    let rule = current_rule(store, rule_index).unwrap_or_default();
    let application = {
        let config = store.config();
        let live = store.live();
        app_icons::application_for_rule(&config, rule_index, &live.windows)
    };

    let row = adw::ExpanderRow::builder()
        .use_markup(false)
        .expanded(context.expanded_rule.get() == Some(rule_index))
        .build();
    // Set after construction: construct-time text is parsed as markup.
    row.set_title(&rule.window);
    row.set_subtitle(&rule_summary(&rule));
    row.add_prefix(&app_icons::icon_image(application.as_ref(), ICON_SIZE));
    let thumbnail = drawing::spot_thumbnail(
        THUMBNAIL_WIDTH,
        THUMBNAIL_HEIGHT,
        rule.place.as_ref().map(Place::rect),
    );
    row.add_suffix(&thumbnail);
    if rule.disabled {
        row.add_css_class("rule-disabled");
    }

    let expanded_rule = Rc::clone(&context.expanded_rule);
    row.connect_expanded_notify(move |row| {
        if row.is_expanded() {
            expanded_rule.set(Some(rule_index));
        } else if expanded_rule.get() == Some(rule_index) {
            expanded_rule.set(None);
        }
    });

    let refresh_summary: Rc<dyn Fn()> = Rc::new(glib::clone!(
        #[weak]
        row,
        #[weak]
        thumbnail,
        #[strong]
        store,
        move || {
            if let Some(rule) = current_rule(&store, rule_index) {
                row.set_subtitle(&rule_summary(&rule));
                drawing::set_thumbnail_spot(&thumbnail, rule.place.as_ref().map(Place::rect));
                if rule.disabled {
                    row.add_css_class("rule-disabled");
                } else {
                    row.remove_css_class("rule-disabled");
                }
            }
        }
    ));

    row.add_row(&name_row(store, rule_index, &rule, &row, &refresh_summary));
    row.add_row(&enabled_row(store, rule_index, &rule, &refresh_summary));
    let picker = placement_picker(context, rule_index, &rule, &refresh_summary);
    row.add_row(&screen_row(context, rule_index, &rule, &picker, &refresh_summary));
    row.add_row(&placement_row(&picker));
    row.add_row(&shortcut_row(store, rule_index, &rule, &refresh_summary));
    row.add_row(&launch_row(store, rule_index, &rule));
    row.add_row(&matching_row(store, rule_index, &rule));
    row.add_row(&actions_row(context, rule_index));
    row
}

fn name_row(
    store: &Rc<Store>,
    rule_index: usize,
    rule: &WindowRule,
    rule_row: &adw::ExpanderRow,
    refresh_summary: &Rc<dyn Fn()>,
) -> adw::EntryRow {
    let entry = adw::EntryRow::builder()
        .use_markup(false)
        .title("Name")
        .text(&rule.window)
        .show_apply_button(true)
        .build();
    entry.connect_apply(glib::clone!(
        #[strong]
        store,
        #[weak]
        rule_row,
        #[strong]
        refresh_summary,
        move |entry| {
            let Some(current) = current_rule(&store, rule_index) else {
                return;
            };
            let Some(new_name) = non_empty(&entry.text()) else {
                store.toast("A rule needs a name");
                entry.set_text(&current.window);
                return;
            };
            let taken = store
                .config()
                .windows
                .iter()
                .enumerate()
                .any(|(index, other)| index != rule_index && other.window.eq_ignore_ascii_case(&new_name));
            if taken {
                store.toast(&format!("Another app is already called “{new_name}”"));
                entry.set_text(&current.window);
                return;
            }
            edit_rule(&store, rule_index, |rule| rule.window = new_name.clone());
            rule_row.set_title(&new_name);
            refresh_summary();
        }
    ));
    entry
}

fn enabled_row(
    store: &Rc<Store>,
    rule_index: usize,
    rule: &WindowRule,
    refresh_summary: &Rc<dyn Fn()>,
) -> adw::SwitchRow {
    let switch = adw::SwitchRow::builder()
        .title("Enabled")
        .subtitle("When off, WinHome leaves this app alone")
        .active(!rule.disabled)
        .build();
    switch.connect_active_notify(glib::clone!(
        #[strong]
        store,
        #[strong]
        refresh_summary,
        move |switch| {
            let disabled = !switch.is_active();
            edit_rule(&store, rule_index, |rule| rule.disabled = disabled);
            refresh_summary();
        }
    ));
    switch
}

fn placement_picker(
    context: &Rc<RuleRowContext>,
    rule_index: usize,
    rule: &WindowRule,
    refresh_summary: &Rc<dyn Fn()>,
) -> Rc<PlacementPicker> {
    let aspect_ratio = rule
        .screen
        .as_ref()
        .and_then(|screen| context.screen_aspect_ratios.get(screen).copied());
    let store = Rc::clone(&context.store);
    let refresh_summary = Rc::clone(refresh_summary);
    PlacementPicker::new(rule.place.clone(), aspect_ratio, move |place| {
        edit_rule(&store, rule_index, |rule| rule.place = place);
        refresh_summary();
    })
}

fn placement_row(picker: &Rc<PlacementPicker>) -> gtk::ListBoxRow {
    let title = gtk::Label::builder()
        .label("Position on screen")
        .halign(gtk::Align::Start)
        .build();
    let explanation = gtk::Label::builder()
        .label("Pick a layout, or drag on the screen to draw one")
        .halign(gtk::Align::Start)
        .wrap(true)
        .css_classes(["caption", "dimmed"])
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .margin_top(12)
        .margin_bottom(14)
        .margin_start(12)
        .margin_end(12)
        .build();
    content.append(&title);
    content.append(&explanation);
    picker.widget().set_margin_top(10);
    content.append(picker.widget());
    gtk::ListBoxRow::builder()
        .activatable(false)
        .selectable(false)
        .child(&content)
        .build()
}

fn screen_row(
    context: &Rc<RuleRowContext>,
    rule_index: usize,
    rule: &WindowRule,
    picker: &Rc<PlacementPicker>,
    refresh_summary: &Rc<dyn Fn()>,
) -> adw::ComboRow {
    // Parallel lists: what the user sees, and what goes into the config.
    let mut labels = vec![STAY_ON_CURRENT_SCREEN.to_string()];
    let mut values: Vec<Option<String>> = vec![None];
    for name in context.store.config().screens.keys() {
        labels.push(name.clone());
        values.push(Some(name.clone()));
    }
    if let Some(screen) = &rule.screen {
        if !values.contains(&Some(screen.clone())) {
            labels.push(format!("{screen}{UNDEFINED_SCREEN_SUFFIX}"));
            values.push(Some(screen.clone()));
        }
    }
    let selected = values
        .iter()
        .position(|value| value == &rule.screen)
        .unwrap_or(0);
    let label_references: Vec<&str> = labels.iter().map(String::as_str).collect();
    let combo = adw::ComboRow::builder()
        .title("Home screen")
        .model(&gtk::StringList::new(&label_references))
        .selected(selected as u32)
        .build();

    let store = Rc::clone(&context.store);
    let aspect_ratios = context.screen_aspect_ratios.clone();
    let picker = Rc::clone(picker);
    let refresh_summary = Rc::clone(refresh_summary);
    combo.connect_selected_notify(move |combo| {
        let Some(screen) = values.get(combo.selected() as usize).cloned() else {
            return;
        };
        picker.set_screen_aspect_ratio(
            screen
                .as_ref()
                .and_then(|screen| aspect_ratios.get(screen).copied()),
        );
        edit_rule(&store, rule_index, |rule| rule.screen = screen);
        refresh_summary();
    });
    combo
}

fn shortcut_row(
    store: &Rc<Store>,
    rule_index: usize,
    rule: &WindowRule,
    refresh_summary: &Rc<dyn Fn()>,
) -> adw::ActionRow {
    let current = rule.shortcut.clone().unwrap_or_default();
    let label = adw::ShortcutLabel::new(&current);
    label.set_disabled_text(NO_SHORTCUT_TEXT);
    label.set_valign(gtk::Align::Center);
    let clear_button = gtk::Button::builder()
        .icon_name(CLEAR_ICON)
        .tooltip_text("Remove shortcut")
        .valign(gtk::Align::Center)
        .css_classes(["flat", "circular"])
        .visible(!current.is_empty())
        .build();
    let row = adw::ActionRow::builder()
        .title("Keyboard shortcut")
        .subtitle("Brings the app to the front, or starts it")
        .activatable(true)
        .build();
    row.add_suffix(&label);
    row.add_suffix(&clear_button);
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));

    let apply: Rc<dyn Fn(Option<String>)> = Rc::new(glib::clone!(
        #[strong]
        store,
        #[weak]
        label,
        #[weak]
        clear_button,
        #[strong]
        refresh_summary,
        move |shortcut: Option<String>| {
            if let Some(binding) = &shortcut {
                let used_by = store
                    .config()
                    .windows
                    .iter()
                    .enumerate()
                    .find(|(index, other)| {
                        *index != rule_index
                            && other
                                .shortcut
                                .as_deref()
                                .is_some_and(|other| other.eq_ignore_ascii_case(binding))
                    })
                    .map(|(_, other)| other.window.clone());
                if let Some(other) = used_by {
                    let readable = shortcut_label(binding).unwrap_or_else(|| binding.clone());
                    store.toast(&format!("{readable} is already used by “{other}”"));
                    return;
                }
            }
            label.set_accelerator(shortcut.as_deref().unwrap_or_default());
            clear_button.set_visible(shortcut.is_some());
            edit_rule(&store, rule_index, |rule| rule.shortcut = shortcut);
            refresh_summary();
        }
    ));

    clear_button.connect_clicked(glib::clone!(
        #[strong]
        apply,
        move |_| apply(None)
    ));
    row.connect_activated(glib::clone!(
        #[strong]
        store,
        #[strong]
        apply,
        move |row| {
            let Some(rule) = current_rule(&store, rule_index) else {
                return;
            };
            let apply = Rc::clone(&apply);
            shortcut_dialog::present(row, &rule.window, rule.shortcut.as_deref(), move |choice| {
                match choice {
                    ShortcutChoice::Set(accelerator) => apply(Some(accelerator)),
                    ShortcutChoice::Clear => apply(None),
                }
            });
        }
    ));
    row
}

fn launch_row(store: &Rc<Store>, rule_index: usize, rule: &WindowRule) -> adw::EntryRow {
    let entry = adw::EntryRow::builder()
        .use_markup(false)
        .title("Launch command, when no window is open")
        .text(rule.launch.as_deref().unwrap_or_default())
        .build();
    entry.connect_changed(glib::clone!(
        #[strong]
        store,
        move |entry| {
            let launch = non_empty(&entry.text());
            edit_rule(&store, rule_index, |rule| rule.launch = launch);
        }
    ));
    entry
}

/// Which `Match` field an entry edits.
#[derive(Clone, Copy)]
enum MatchField {
    Class,
    Title,
    ApplicationId,
}

impl MatchField {
    const ALL: [MatchField; 3] = [MatchField::Class, MatchField::Title, MatchField::ApplicationId];

    fn title(self) -> &'static str {
        match self {
            MatchField::Class => "Window class",
            MatchField::Title => "Title contains",
            MatchField::ApplicationId => "App ID (desktop file)",
        }
    }

    fn slot(self, matcher: &mut Match) -> &mut Option<String> {
        match self {
            MatchField::Class => &mut matcher.class,
            MatchField::Title => &mut matcher.title,
            MatchField::ApplicationId => &mut matcher.app_id,
        }
    }
}

fn matcher_is_empty(matcher: &Match) -> bool {
    matcher.class.is_none()
        && matcher.instance.is_none()
        && matcher.title.is_none()
        && matcher.app_id.is_none()
        && matcher.app_name.is_none()
}

fn matching_row(store: &Rc<Store>, rule_index: usize, rule: &WindowRule) -> adw::ExpanderRow {
    let mut matcher = rule.matcher.clone().unwrap_or_default();
    let expander = adw::ExpanderRow::builder()
        .title("Matching")
        .subtitle("Which windows are this app. Empty: by its name")
        .build();
    expander.add_css_class("matching-expander");
    for field in MatchField::ALL {
        let entry = adw::EntryRow::builder()
            .use_markup(false)
            .title(field.title())
            .text(field.slot(&mut matcher).as_deref().unwrap_or_default())
            .build();
        entry.connect_changed(glib::clone!(
            #[strong]
            store,
            move |entry| {
                let value = non_empty(&entry.text());
                edit_rule(&store, rule_index, |rule| {
                    let mut matcher = rule.matcher.take().unwrap_or_default();
                    *field.slot(&mut matcher) = value;
                    rule.matcher = (!matcher_is_empty(&matcher)).then_some(matcher);
                });
            }
        ));
        expander.add_row(&entry);
    }
    expander
}

fn action_button(label: &str, icon_name: &str) -> gtk::Button {
    gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .label(label)
                .icon_name(icon_name)
                .use_underline(true)
                .build(),
        )
        .build()
}

fn actions_row(context: &Rc<RuleRowContext>, rule_index: usize) -> gtk::ListBoxRow {
    let store = &context.store;
    let live_ready = store.live().bridge.is_ready();

    let capture_button = action_button("_Capture Position", CAPTURE_ICON);
    let focus_button = action_button("_Focus Now", FOCUS_ICON);
    let delete_button = action_button("_Delete", DELETE_ICON);
    delete_button.add_css_class("destructive-action");
    for live_button in [&capture_button, &focus_button] {
        live_button.set_sensitive(live_ready);
    }
    capture_button.set_tooltip_text(Some(if live_ready {
        "Use where the app's window is right now as its home"
    } else {
        NEEDS_BRIDGE_TOOLTIP
    }));
    focus_button.set_tooltip_text(Some(if live_ready {
        "Bring the app to the front, or start it"
    } else {
        NEEDS_BRIDGE_TOOLTIP
    }));

    capture_button.connect_clicked(glib::clone!(
        #[strong]
        store,
        move |button| capture(&store, rule_index, button)
    ));
    focus_button.connect_clicked(glib::clone!(
        #[strong]
        store,
        move |button| focus(&store, rule_index, button)
    ));
    let expanded_rule = Rc::clone(&context.expanded_rule);
    delete_button.connect_clicked(glib::clone!(
        #[strong]
        store,
        move |_| delete(&store, &expanded_rule, rule_index)
    ));

    let buttons = adw::WrapBox::builder()
        .child_spacing(6)
        .line_spacing(6)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    buttons.append(&capture_button);
    buttons.append(&focus_button);
    let spacer = gtk::Box::builder().hexpand(true).build();
    buttons.append(&spacer);
    buttons.append(&delete_button);
    gtk::ListBoxRow::builder()
        .activatable(false)
        .selectable(false)
        .child(&buttons)
        .build()
}

pub fn capture(store: &Rc<Store>, rule_index: usize, button: &gtk::Button) {
    let Some(rule) = current_rule(store, rule_index) else {
        return;
    };
    let config = store.config().clone();
    let cache_path = store.paths.cache.clone();
    let store = Rc::clone(store);
    let button = button.clone();
    button.set_sensitive(false);
    glib::spawn_future_local(async move {
        let result = runtime::run(live::capture_rule(config, cache_path, rule.window.clone())).await;
        button.set_sensitive(true);
        match result {
            Ok(captured) => {
                let still_same_rule = current_rule(&store, rule_index)
                    .is_some_and(|current| current.window == rule.window);
                if !still_same_rule {
                    return;
                }
                let summary = [
                    captured.screen.clone(),
                    captured.place.as_ref().map(Place::label),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
                store.edit_structure(|config| {
                    if let Some(rule) = config.windows.get_mut(rule_index) {
                        if captured.screen.is_some() {
                            rule.screen = captured.screen;
                        }
                        if captured.place.is_some() {
                            rule.place = captured.place;
                        }
                    }
                });
                store.toast(&format!("{}: {summary}", rule.window));
            }
            Err(error) => store.toast_error(&format!("Could not capture “{}”", rule.window), &error),
        }
    });
}

pub fn focus(store: &Rc<Store>, rule_index: usize, button: &gtk::Button) {
    let Some(rule) = current_rule(store, rule_index) else {
        return;
    };
    let config = store.config().clone();
    let cache_path = store.paths.cache.clone();
    let store = Rc::clone(store);
    let button = button.clone();
    button.set_sensitive(false);
    glib::spawn_future_local(async move {
        let result = runtime::run(live::focus_rule(config, cache_path, rule.window.clone())).await;
        button.set_sensitive(true);
        match result {
            Ok(FocusOutcome::Focused { .. }) => store.toast(&format!("Brought “{}” to the front", rule.window)),
            Ok(FocusOutcome::Launched { command, .. }) => {
                store.toast(&format!("Started {}", one_line(&command)))
            }
            Err(error) => store.toast_error(&format!("Could not focus “{}”", rule.window), &error),
        }
    });
}

fn delete(store: &Rc<Store>, expanded_rule: &Rc<Cell<Option<usize>>>, rule_index: usize) {
    let store = Rc::clone(store);
    let expanded_rule = Rc::clone(expanded_rule);
    // Deferred: the rebuild destroys the button that is being clicked.
    glib::idle_add_local_once(move || {
        expanded_rule.set(None);
        let removed = store.edit_structure(|config| {
            (rule_index < config.windows.len()).then(|| config.windows.remove(rule_index))
        });
        let Some(removed) = removed else {
            return;
        };
        let toast = adw::Toast::builder()
            .title(glib::markup_escape_text(&format!("Removed “{}”", removed.window)))
            .button_label(UNDO_LABEL)
            .build();
        let undo_store = Rc::clone(&store);
        toast.connect_button_clicked(move |_| {
            let removed = removed.clone();
            let index = rule_index.min(undo_store.config().windows.len());
            expanded_rule.set(Some(index));
            undo_store.edit_structure(|config| config.windows.insert(index, removed));
        });
        store.show_toast(toast);
    });
}

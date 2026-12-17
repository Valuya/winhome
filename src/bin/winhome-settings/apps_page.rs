//! The Apps page: one expandable card per rule, or an empty state.

use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use winhome::cache::Cache;
use winhome::resolve::resolve_screens;

use crate::rule_row::{self, RuleRowContext};
use crate::store::{Change, Store};

const EMPTY_PAGE_NAME: &str = "empty";
const RULES_PAGE_NAME: &str = "rules";
const EMPTY_ICON: &str = "view-grid-symbolic";
const GROUP_DESCRIPTION: &str =
    "Each app goes back to its home screen, at its spot, whenever screens change.";

pub struct AppsPage {
    root: gtk::Stack,
    preferences_page: adw::PreferencesPage,
    group: RefCell<Option<adw::PreferencesGroup>>,
    store: Rc<Store>,
    expanded_rule: Rc<Cell<Option<usize>>>,
    /// Rebuild on a live refresh only when this changes: rows would lose
    /// what is being typed in them otherwise.
    shown_bridge_ready: Cell<Option<bool>>,
}

impl AppsPage {
    pub fn new(store: &Rc<Store>, on_add_requested: impl Fn() + 'static) -> Rc<Self> {
        let add_button = gtk::Button::builder()
            .label("_Add App")
            .use_underline(true)
            .halign(gtk::Align::Center)
            .css_classes(["pill", "suggested-action"])
            .build();
        add_button.connect_clicked(move |_| on_add_requested());
        let empty_page = adw::StatusPage::builder()
            .icon_name(EMPTY_ICON)
            .title("No Apps Yet")
            .description("Add one from an open window, then choose where it lives")
            .child(&add_button)
            .build();

        let preferences_page = adw::PreferencesPage::new();
        let root = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .build();
        root.add_named(&empty_page, Some(EMPTY_PAGE_NAME));
        root.add_named(&preferences_page, Some(RULES_PAGE_NAME));

        let page = Rc::new(Self {
            root,
            preferences_page,
            group: RefCell::new(None),
            store: Rc::clone(store),
            expanded_rule: Rc::new(Cell::new(None)),
            shown_bridge_ready: Cell::new(None),
        });
        let weak_page = Rc::downgrade(&page);
        store.subscribe(move |change| {
            let Some(page) = weak_page.upgrade() else {
                return;
            };
            let bridge_ready = page.store.live().bridge.is_ready();
            let readiness_changed = page.shown_bridge_ready.get() != Some(bridge_ready);
            if change == Change::Config || readiness_changed {
                page.rebuild();
            }
        });
        page.rebuild();
        page
    }

    pub fn widget(&self) -> &gtk::Stack {
        &self.root
    }

    /// Open this rule's row at the next rebuild.
    pub fn expand_rule(&self, rule_index: usize) {
        self.expanded_rule.set(Some(rule_index));
    }

    fn screen_aspect_ratios(&self) -> HashMap<String, f64> {
        let config = self.store.config();
        let live = self.store.live();
        let cache = Cache::load_or_default(&self.store.paths.cache);
        let map = resolve_screens(&config, &live.screens, &cache);
        map.iter()
            .filter_map(|(name, screen_index)| {
                let screen = live.screens.get(*screen_index)?;
                let (width, height) = match screen.work_area {
                    Some(area) => (area.width, area.height),
                    None => (screen.width, screen.height),
                };
                (width > 0 && height > 0)
                    .then(|| (name.clone(), f64::from(width) / f64::from(height)))
            })
            .collect()
    }

    pub fn rebuild(&self) {
        self.shown_bridge_ready
            .set(Some(self.store.live().bridge.is_ready()));
        if let Some(old_group) = self.group.borrow_mut().take() {
            self.preferences_page.remove(&old_group);
        }
        let rule_count = self.store.config().windows.len();
        if rule_count == 0 {
            self.root.set_visible_child_name(EMPTY_PAGE_NAME);
            return;
        }
        let context = Rc::new(RuleRowContext {
            store: Rc::clone(&self.store),
            expanded_rule: Rc::clone(&self.expanded_rule),
            screen_aspect_ratios: self.screen_aspect_ratios(),
        });
        let group = adw::PreferencesGroup::builder()
            .title("Apps")
            .description(GROUP_DESCRIPTION)
            .build();
        let mut expanded_row = None;
        for rule_index in 0..rule_count {
            let row = rule_row::build(&context, rule_index);
            if row.is_expanded() {
                expanded_row = Some(row.clone());
            }
            group.add(&row);
        }
        self.preferences_page.add(&group);
        *self.group.borrow_mut() = Some(group);
        self.root.set_visible_child_name(RULES_PAGE_NAME);
        if let Some(row) = expanded_row {
            // Once laid out, bring the open row into view.
            gtk::glib::idle_add_local_once(move || {
                row.grab_focus();
            });
        }
    }
}

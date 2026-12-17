//! Staging for screenshots and visual checks: `WINHOME_SETTINGS_SCENE` lists
//! steps to run once the window is up, e.g.
//! `page:apps,expand:0,shortcut:0`, `screen:left` or `add`. Unset, nothing
//! happens.

use gtk::glib;
use std::rc::Rc;
use std::time::Duration;

use crate::rule_row;
use crate::shortcut_dialog::{self, ShortcutChoice};
use crate::window::{WindowParts, SCREENS_PAGE};

pub const SCENE_VARIABLE: &str = "WINHOME_SETTINGS_SCENE";
/// Time for the first live snapshot to arrive before staging.
const SETTLE_DELAY: Duration = Duration::from_millis(1500);
const STEP_SEPARATOR: char = ',';
const ARGUMENT_SEPARATOR: char = ':';
const DELAY_STEP: &str = "delay:";

pub fn stage(parts: &Rc<WindowParts>) {
    let Ok(scene) = std::env::var(SCENE_VARIABLE) else {
        return;
    };
    let steps: Vec<String> = scene
        .split(STEP_SEPARATOR)
        .map(|step| step.trim().to_string())
        .collect();
    run_steps_after(Rc::clone(parts), steps, SETTLE_DELAY);
}

/// `delay:<milliseconds>` pauses before the steps after it.
fn run_steps_after(parts: Rc<WindowParts>, steps: Vec<String>, delay: Duration) {
    glib::timeout_add_local_once(delay, move || {
        for (position, step) in steps.iter().enumerate() {
            if let Some(milliseconds) = step.strip_prefix(DELAY_STEP) {
                let pause = Duration::from_millis(milliseconds.parse().unwrap_or_default());
                run_steps_after(parts, steps[position + 1..].to_vec(), pause);
                return;
            }
            run_step(&parts, step);
        }
    });
}

fn rule_index(argument: &str) -> Option<usize> {
    argument.parse().ok()
}

fn run_step(parts: &Rc<WindowParts>, step: &str) {
    let (action, argument) = step.split_once(ARGUMENT_SEPARATOR).unwrap_or((step, ""));
    match action {
        "page" => parts.view_stack.set_visible_child_name(argument),
        "expand" => {
            if let Some(index) = rule_index(argument) {
                parts.apps_page.expand_rule(index);
                parts.apps_page.rebuild();
            }
        }
        "shortcut" => {
            let Some(index) = rule_index(argument) else {
                return;
            };
            let Some(rule) = parts.store.config().windows.get(index).cloned() else {
                return;
            };
            let store = Rc::clone(&parts.store);
            shortcut_dialog::present(
                &parts.window,
                &rule.window,
                rule.shortcut.as_deref(),
                move |choice| {
                    let shortcut = match choice {
                        ShortcutChoice::Set(accelerator) => Some(accelerator),
                        ShortcutChoice::Clear => None,
                    };
                    store.edit_structure(|config| {
                        if let Some(rule) = config.windows.get_mut(index) {
                            rule.shortcut = shortcut;
                        }
                    });
                },
            );
        }
        "screen" => {
            parts.view_stack.set_visible_child_name(SCREENS_PAGE);
            parts.screens_page.expand_name(argument);
        }
        "focus" | "capture" => {
            let Some(index) = rule_index(argument) else {
                return;
            };
            let button = gtk::Button::new();
            if action == "focus" {
                rule_row::focus(&parts.store, index, &button);
            } else {
                rule_row::capture(&parts.store, index, &button);
            }
        }
        "apply" => parts.options_page.apply_now(&adw::ButtonRow::new()),
        "add" => parts.add_popover.popup(),
        "dark" => adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark),
        "toast" => parts.store.toast(argument),
        "" => {}
        unknown => eprintln!("winhome-settings: unknown scene step “{unknown}”"),
    }
}

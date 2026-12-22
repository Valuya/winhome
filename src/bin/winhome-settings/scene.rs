//! Staging for screenshots and visual checks: `WINHOME_SETTINGS_SCENE` lists
//! steps to run once the window is up, e.g.
//! `page:apps,expand:0,shortcut:0`, `screen:left`, `add`, `png:/tmp/shot.png` or `quit`. Unset, nothing
//! happens.

use gtk::glib;
use gtk::prelude::*;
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

/// Render the window as it is now into a PNG file.
fn save_png(window: &impl IsA<gtk::Widget>, path: &str) {
    let window = window.upcast_ref::<gtk::Widget>();
    // A window cannot paint itself into a paintable; its content can.
    let Some(widget) = window.first_child() else {
        return;
    };
    let widget = &widget;
    let (width, height) = (widget.width(), widget.height());
    let paintable = gtk::WidgetPaintable::new(Some(widget));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(width), f64::from(height));
    let Some(node) = snapshot.to_node() else {
        eprintln!("winhome-settings: nothing to render");
        return;
    };
    let Some(native) = widget.native() else {
        return;
    };
    let texture = native.renderer().expect("a realized window has a renderer").render_texture(node, None);
    if let Err(error) = texture.save_to_png(path) {
        eprintln!("winhome-settings: saving {path}: {error}");
    }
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
        "png" => save_png(&parts.window, argument),
        "quit" => parts.window.close(),
        "size" => {
            if let Some((width, height)) = argument.split_once('x') {
                parts.window.set_default_size(width.parse().unwrap_or(-1), height.parse().unwrap_or(-1));
            }
        }
        "" => {}
        unknown => eprintln!("winhome-settings: unknown scene step “{unknown}”"),
    }
}

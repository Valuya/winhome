//! "Press the new shortcut": captures a key combination and hands it back in
//! GNOME's accelerator syntax (`<Control><Super>c`).

use adw::prelude::*;
use gtk::gdk;
use gtk::glib;
use gtk::glib::translate::IntoGlib;
use std::cell::RefCell;
use std::rc::Rc;

const DIALOG_TITLE: &str = "Set Shortcut";
const DIALOG_WIDTH: i32 = 420;
const SET_LABEL: &str = "Set";
const WAITING_TEXT: &str = "Waiting for keys…";
const HINT_TEXT: &str = "Esc cancels · Backspace removes the shortcut";
const NEEDS_MODIFIER_TEXT: &str = "Add Ctrl, Alt or Super to that key";
const KEYBOARD_ICON: &str = "preferences-desktop-keyboard-shortcuts-symbolic";

pub enum ShortcutChoice {
    Set(String),
    Clear,
}

/// Keys that only modify others; pressing one alone sets nothing.
fn is_modifier_key(key: gdk::Key) -> bool {
    matches!(
        key,
        gdk::Key::Shift_L
            | gdk::Key::Shift_R
            | gdk::Key::Control_L
            | gdk::Key::Control_R
            | gdk::Key::Alt_L
            | gdk::Key::Alt_R
            | gdk::Key::Meta_L
            | gdk::Key::Meta_R
            | gdk::Key::Super_L
            | gdk::Key::Super_R
            | gdk::Key::Hyper_L
            | gdk::Key::Hyper_R
            | gdk::Key::ISO_Level3_Shift
            | gdk::Key::Caps_Lock
            | gdk::Key::Num_Lock
    )
}

/// Function keys are fine as shortcuts on their own.
fn is_function_key(key: gdk::Key) -> bool {
    (gdk::Key::F1.into_glib()..=gdk::Key::F35.into_glib()).contains(&key.into_glib())
}

pub fn present(
    parent: &impl IsA<gtk::Widget>,
    rule_name: &str,
    current: Option<&str>,
    on_done: impl Fn(ShortcutChoice) + 'static,
) {
    let set_button = gtk::Button::builder()
        .label(SET_LABEL)
        .css_classes(["suggested-action"])
        .sensitive(false)
        .build();
    let header = adw::HeaderBar::new();
    header.pack_end(&set_button);

    let icon = gtk::Image::builder()
        .icon_name(KEYBOARD_ICON)
        .pixel_size(64)
        .css_classes(["dimmed"])
        .build();
    let heading = gtk::Label::builder()
        .label(format!("Press the keys for “{rule_name}”"))
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes(["title-3"])
        .build();
    let shortcut_label = adw::ShortcutLabel::new(current.unwrap_or_default());
    shortcut_label.set_halign(gtk::Align::Center);
    shortcut_label.set_disabled_text(WAITING_TEXT);
    shortcut_label.add_css_class("shortcut-capture");
    let hint = gtk::Label::builder()
        .label(HINT_TEXT)
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes(["caption", "dimmed"])
        .build();

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(12)
        .margin_bottom(30)
        .margin_start(30)
        .margin_end(30)
        .build();
    content.append(&icon);
    content.append(&heading);
    content.append(&shortcut_label);
    content.append(&hint);

    let toolbar_view = adw::ToolbarView::new();
    toolbar_view.add_top_bar(&header);
    toolbar_view.set_content(Some(&content));

    let dialog = adw::Dialog::builder()
        .title(DIALOG_TITLE)
        .content_width(DIALOG_WIDTH)
        .child(&toolbar_view)
        .build();

    let pending: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let on_done: Rc<dyn Fn(ShortcutChoice)> = Rc::new(on_done);

    let confirm = Rc::new(glib::clone!(
        #[weak]
        dialog,
        #[strong]
        pending,
        #[strong]
        on_done,
        move || {
            if let Some(accelerator) = pending.borrow_mut().take() {
                on_done(ShortcutChoice::Set(accelerator));
                dialog.close();
            }
        }
    ));
    set_button.connect_clicked(glib::clone!(
        #[strong]
        confirm,
        move |_| confirm()
    ));

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        dialog,
        #[weak]
        set_button,
        #[weak]
        shortcut_label,
        #[weak]
        hint,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, state| {
            let modifiers = state & gtk::accelerator_get_default_mod_mask();
            if is_modifier_key(key) {
                return glib::Propagation::Stop;
            }
            if modifiers.is_empty() {
                match key {
                    gdk::Key::Escape => {
                        dialog.close();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::BackSpace => {
                        on_done(ShortcutChoice::Clear);
                        dialog.close();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::Return | gdk::Key::KP_Enter if pending.borrow().is_some() => {
                        confirm();
                        return glib::Propagation::Stop;
                    }
                    _ if !is_function_key(key) => {
                        hint.set_label(NEEDS_MODIFIER_TEXT);
                        hint.add_css_class("error");
                        return glib::Propagation::Stop;
                    }
                    _ => {}
                }
            }
            let key = key.to_lower();
            if !gtk::accelerator_valid(key, modifiers) {
                return glib::Propagation::Stop;
            }
            let accelerator = gtk::accelerator_name(key, modifiers).to_string();
            shortcut_label.set_accelerator(&accelerator);
            hint.set_label(HINT_TEXT);
            hint.remove_css_class("error");
            *pending.borrow_mut() = Some(accelerator);
            set_button.set_sensitive(true);
            glib::Propagation::Stop
        }
    ));
    dialog.add_controller(keys);
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn function_keys_need_no_modifier() {
        assert!(is_function_key(gdk::Key::F5));
        assert!(!is_function_key(gdk::Key::c));
    }

    #[test]
    fn modifier_keys_alone_are_not_shortcuts() {
        assert!(is_modifier_key(gdk::Key::Super_L));
        assert!(!is_modifier_key(gdk::Key::a));
    }
}

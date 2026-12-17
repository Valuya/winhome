//! The main window: header with the page switcher, the bridge banner, and
//! the three pages.

use adw::prelude::*;
use gtk::glib;
use std::cell::OnceCell;
use std::rc::Rc;

use winhome::ExtensionOnDisk;

use crate::add_app_popover::AddAppPopover;
use crate::apps_page::AppsPage;
use crate::live::{self, BridgeStatus};
use crate::options_page::OptionsPage;
use crate::runtime;
use crate::scene;
use crate::screens_page::ScreensPage;
use crate::store::{Change, Paths, Store};

const WINDOW_TITLE: &str = "WinHome";
const DEFAULT_WIDTH: i32 = 720;
const DEFAULT_HEIGHT: i32 = 820;
const MINIMUM_WIDTH: i32 = 360;
const MINIMUM_HEIGHT: i32 = 294;
const NARROW_CONDITION: &str = "max-width: 550sp";
const ADD_APP_ACCELERATOR: &str = "<Control>n";
const CLOSE_ACCELERATOR: &str = "<Control>w";

pub const APPS_PAGE: &str = "apps";
pub const SCREENS_PAGE: &str = "screens";
pub const OPTIONS_PAGE: &str = "options";

const NOT_LOADED_TEXT: &str =
    "The window bridge is installed but not loaded yet. Log out and back in to finish.";
const NOT_INSTALLED_TEXT: &str =
    "The window bridge is not installed. WinHome needs it to see and move windows.";
const OUT_OF_DATE_TEXT: &str =
    "The installed window bridge is from another version of WinHome. Update it, then log out and back in.";
const INSTALL_LABEL: &str = "_Install";
const UPDATE_LABEL: &str = "_Update";
const INSTALLED_TOAST: &str = "Window bridge installed. Log out and back in to finish.";

/// What the window hands to `scene` so it can stage screenshots.
pub struct WindowParts {
    pub window: adw::ApplicationWindow,
    pub view_stack: adw::ViewStack,
    pub apps_page: Rc<AppsPage>,
    pub screens_page: Rc<ScreensPage>,
    pub options_page: Rc<OptionsPage>,
    pub add_popover: Rc<AddAppPopover>,
    pub store: Rc<Store>,
}

pub fn build(application: &adw::Application) -> adw::ApplicationWindow {
    let toast_overlay = adw::ToastOverlay::new();
    let store = Store::new(Paths::from_environment(), toast_overlay.clone());

    // The apps page and the add popover point at each other.
    let add_popover_cell: Rc<OnceCell<Rc<AddAppPopover>>> = Rc::new(OnceCell::new());
    let apps_page = AppsPage::new(
        &store,
        glib::clone!(
            #[strong]
            add_popover_cell,
            move || {
                if let Some(popover) = add_popover_cell.get() {
                    popover.popup();
                }
            }
        ),
    );
    let add_popover = AddAppPopover::new(
        &store,
        glib::clone!(
            #[weak]
            apps_page,
            move |rule_index| apps_page.expand_rule(rule_index)
        ),
    );
    let _ = add_popover_cell.set(Rc::clone(&add_popover));
    let screens_page = ScreensPage::new(&store);
    let options_page = OptionsPage::new(&store);

    let view_stack = adw::ViewStack::new();
    view_stack.add_titled_with_icon(
        apps_page.widget(),
        Some(APPS_PAGE),
        "Apps",
        "view-grid-symbolic",
    );
    view_stack.add_titled_with_icon(
        screens_page.widget(),
        Some(SCREENS_PAGE),
        "Screens",
        "video-display-symbolic",
    );
    view_stack.add_titled_with_icon(
        options_page.widget(),
        Some(OPTIONS_PAGE),
        "Options",
        "preferences-system-symbolic",
    );
    let add_button = add_popover.menu_button().clone();
    view_stack.connect_visible_child_name_notify(glib::clone!(
        #[weak]
        add_button,
        move |stack| {
            add_button.set_visible(stack.visible_child_name().as_deref() == Some(APPS_PAGE));
        }
    ));

    let switcher = adw::ViewSwitcher::builder()
        .stack(&view_stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();
    let header = adw::HeaderBar::builder().title_widget(&switcher).build();
    header.pack_start(&add_button);
    let switcher_bar = adw::ViewSwitcherBar::builder().stack(&view_stack).build();

    let banner = adw::Banner::new("");
    banner.connect_button_clicked(glib::clone!(
        #[strong]
        store,
        move |banner| install_bridge(&store, banner)
    ));

    toast_overlay.set_child(Some(&view_stack));
    let toolbar_view = adw::ToolbarView::new();
    toolbar_view.add_top_bar(&header);
    toolbar_view.add_top_bar(&banner);
    toolbar_view.add_bottom_bar(&switcher_bar);
    toolbar_view.set_content(Some(&toast_overlay));

    let window = adw::ApplicationWindow::builder()
        .application(application)
        .title(WINDOW_TITLE)
        .default_width(DEFAULT_WIDTH)
        .default_height(DEFAULT_HEIGHT)
        .width_request(MINIMUM_WIDTH)
        .height_request(MINIMUM_HEIGHT)
        .content(&toolbar_view)
        .build();

    let narrow = adw::Breakpoint::new(
        adw::BreakpointCondition::parse(NARROW_CONDITION).expect("a valid breakpoint condition"),
    );
    narrow.add_setter(&switcher_bar, "reveal", Some(&true.to_value()));
    let narrow_title = adw::WindowTitle::new(WINDOW_TITLE, "");
    narrow.add_setter(&header, "title-widget", Some(&narrow_title.to_value()));
    window.add_breakpoint(narrow);

    add_keyboard_shortcuts(&window, &view_stack, &add_popover);
    window.connect_close_request(glib::clone!(
        #[strong]
        store,
        move |_| {
            store.flush();
            glib::Propagation::Proceed
        }
    ));

    store.subscribe(glib::clone!(
        #[weak]
        banner,
        #[strong]
        store,
        move |change| {
            if change == Change::Live {
                update_banner(&banner, &store.live().bridge);
            }
        }
    ));
    watch_monitors(&store);
    flush_on_termination(&store, application);
    store.refresh_live();

    let parts = Rc::new(WindowParts {
        window: window.clone(),
        view_stack,
        apps_page,
        screens_page,
        options_page,
        add_popover,
        store,
    });
    scene::stage(&parts);
    // The store's listeners hold the pages weakly; the window keeps them.
    window.connect_destroy(move |_| {
        let _ = &parts;
    });
    window
}

/// A session logout or `kill` ends the app without a close request: write
/// pending edits first.
fn flush_on_termination(store: &Rc<Store>, application: &adw::Application) {
    let (sender, receiver) = async_channel::bounded::<()>(1);
    runtime::spawn(async move {
        use tokio::signal::unix::{signal, SignalKind};
        let (Ok(mut terminate), Ok(mut interrupt)) =
            (signal(SignalKind::terminate()), signal(SignalKind::interrupt()))
        else {
            return;
        };
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
        let _ = sender.send(()).await;
    });
    let store = Rc::clone(store);
    let application = application.clone();
    glib::spawn_future_local(async move {
        if receiver.recv().await.is_ok() {
            store.flush();
            application.quit();
        }
    });
}

/// Ctrl+N adds an app, Ctrl+W closes the window.
fn add_keyboard_shortcuts(
    window: &adw::ApplicationWindow,
    view_stack: &adw::ViewStack,
    add_popover: &Rc<AddAppPopover>,
) {
    let controller = gtk::ShortcutController::new();
    controller.set_scope(gtk::ShortcutScope::Global);
    let add_action = gtk::CallbackAction::new(glib::clone!(
        #[weak]
        view_stack,
        #[weak]
        add_popover,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, _| {
            view_stack.set_visible_child_name(APPS_PAGE);
            add_popover.popup();
            glib::Propagation::Stop
        }
    ));
    controller.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string(ADD_APP_ACCELERATOR),
        Some(add_action),
    ));
    controller.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string(CLOSE_ACCELERATOR),
        Some(gtk::NamedAction::new("window.close")),
    ));
    window.add_controller(controller);
}

fn watch_monitors(store: &Rc<Store>) {
    let (sender, receiver) = async_channel::unbounded();
    live::watch_monitors(sender);
    let store = Rc::clone(store);
    glib::spawn_future_local(async move {
        while receiver.recv().await.is_ok() {
            store.refresh_live();
        }
    });
}

fn update_banner(banner: &adw::Banner, bridge: &BridgeStatus) {
    let (title, button) = match bridge {
        BridgeStatus::Unknown | BridgeStatus::Ready { .. } => {
            banner.set_revealed(false);
            return;
        }
        BridgeStatus::Outdated { .. } | BridgeStatus::NotLoaded { .. } => {
            match winhome::extension_on_disk() {
                ExtensionOnDisk::Current => (NOT_LOADED_TEXT, None),
                ExtensionOnDisk::Missing => (NOT_INSTALLED_TEXT, Some(INSTALL_LABEL)),
                ExtensionOnDisk::Different => (OUT_OF_DATE_TEXT, Some(UPDATE_LABEL)),
            }
        }
    };
    banner.set_use_markup(false);
    banner.set_title(title);
    banner.set_button_label(button);
    banner.set_revealed(true);
}

fn install_bridge(store: &Rc<Store>, banner: &adw::Banner) {
    let store = Rc::clone(store);
    let banner = banner.clone();
    banner.set_sensitive(false);
    glib::spawn_future_local(async move {
        let result = runtime::run_blocking(|| winhome::install_extension(true)).await;
        banner.set_sensitive(true);
        match result {
            Ok(_) => {
                store.toast(INSTALLED_TOAST);
                update_banner(&banner, &store.live().bridge);
            }
            Err(error) => store.toast_error("Could not install the window bridge", &error),
        }
    });
}

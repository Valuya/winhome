//! Where on its screen a window goes: a drawn screen showing the chosen spot
//! (drag on it to draw a custom one) and a row of preset buttons, each
//! picturing its own spot.

use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use winhome::config::{FractionRect, Place, PlacePreset};

use crate::drawing::{self, Palette};

const PREVIEW_WIDTH: i32 = 240;
const PRESET_THUMBNAIL_WIDTH: i32 = 36;
const PRESET_THUMBNAIL_HEIGHT: i32 = 24;
const PRESETS_PER_ROW_WIDE: u32 = 8;
const PRESETS_PER_ROW_NARROW: u32 = 4;
/// Custom areas drawn by dragging snap to this many steps per side.
const DRAG_GRID_STEPS: f64 = 12.0;
/// A drag smaller than this (as a fraction) is a click, not a new area.
const DRAG_MINIMUM_FRACTION: f64 = 0.08;
const DEFAULT_ASPECT_RATIO: f64 = 16.0 / 10.0;
const NONE_TOOLTIP: &str = "Not moved within the screen";
const NONE_CAPTION: &str = "Not moved within its screen";
const CUSTOM_CAPTION_PREFIX: &str = "Custom: ";
const DRAG_TOOLTIP: &str = "Drag on the screen to draw a custom area";

type ChangeHandler = Box<dyn Fn(Option<Place>)>;

pub struct PlacementPicker {
    root: gtk::Box,
    preview: gtk::DrawingArea,
    caption: gtk::Label,
    /// `None` is the "not moved" button.
    preset_buttons: Vec<(Option<PlacePreset>, gtk::ToggleButton)>,
    place: RefCell<Option<Place>>,
    /// The area being drawn while a drag is in progress.
    dragged_rect: Cell<Option<FractionRect>>,
    updating_buttons: Cell<bool>,
    on_changed: ChangeHandler,
}

impl PlacementPicker {
    pub fn new(
        initial: Option<Place>,
        screen_aspect_ratio: Option<f64>,
        on_changed: impl Fn(Option<Place>) + 'static,
    ) -> Rc<Self> {
        let preview = gtk::DrawingArea::builder()
            .content_width(PREVIEW_WIDTH)
            .halign(gtk::Align::Center)
            .tooltip_text(DRAG_TOOLTIP)
            .cursor(&gtk::gdk::Cursor::from_name("crosshair", None).expect("crosshair cursor"))
            .build();
        preview.add_css_class("placement-preview");
        let caption = gtk::Label::builder()
            .halign(gtk::Align::Center)
            .css_classes(["caption-heading", "dimmed"])
            .build();

        let presets_grid = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(PRESETS_PER_ROW_NARROW)
            .max_children_per_line(PRESETS_PER_ROW_WIDE)
            .column_spacing(6)
            .row_spacing(6)
            .halign(gtk::Align::Center)
            .build();
        let mut preset_buttons = Vec::new();
        let choices = std::iter::once(None).chain(PlacePreset::ALL.into_iter().map(Some));
        for choice in choices {
            let spot = choice.map(PlacePreset::rect);
            let thumbnail =
                drawing::spot_thumbnail(PRESET_THUMBNAIL_WIDTH, PRESET_THUMBNAIL_HEIGHT, spot);
            let tooltip = choice.map(PlacePreset::label).unwrap_or(NONE_TOOLTIP);
            let button = gtk::ToggleButton::builder()
                .child(&thumbnail)
                .tooltip_text(tooltip)
                .css_classes(["flat", "preset-button"])
                .build();
            button.update_property(&[gtk::accessible::Property::Label(tooltip)]);
            presets_grid.append(&button);
            if let Some(flow_child) = button.parent() {
                // The button takes the focus, not the cell around it.
                flow_child.set_focusable(false);
            }
            preset_buttons.push((choice, button));
        }
        follow_window_width(&presets_grid);

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .build();
        root.append(&preview);
        root.append(&caption);
        root.append(&presets_grid);

        let picker = Rc::new(Self {
            root,
            preview,
            caption,
            preset_buttons,
            place: RefCell::new(initial),
            dragged_rect: Cell::new(None),
            updating_buttons: Cell::new(false),
            on_changed: Box::new(on_changed),
        });
        picker.set_screen_aspect_ratio(screen_aspect_ratio);
        picker.connect_buttons();
        picker.connect_preview();
        picker.show_place();
        picker
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    /// Match the drawn screen to the shape of the rule's home screen.
    pub fn set_screen_aspect_ratio(&self, aspect_ratio: Option<f64>) {
        let aspect_ratio = aspect_ratio
            .filter(|ratio| ratio.is_finite() && *ratio > 0.2)
            .unwrap_or(DEFAULT_ASPECT_RATIO);
        let height = (f64::from(PREVIEW_WIDTH) / aspect_ratio).round() as i32;
        self.preview.set_content_height(height);
    }

    fn connect_buttons(self: &Rc<Self>) {
        for (choice, button) in &self.preset_buttons {
            let choice = *choice;
            let weak_picker = Rc::downgrade(self);
            button.connect_toggled(move |button| {
                let Some(picker) = weak_picker.upgrade() else {
                    return;
                };
                if picker.updating_buttons.get() {
                    return;
                }
                if !button.is_active() {
                    // Clicking the selected preset keeps it selected.
                    picker.show_place();
                    return;
                }
                picker.choose(choice.map(Place::Preset));
            });
        }
    }

    fn connect_preview(self: &Rc<Self>) {
        let weak_picker = Rc::downgrade(self);
        self.preview.set_draw_func(move |area, context, width, height| {
            let Some(picker) = weak_picker.upgrade() else {
                return;
            };
            let spot = picker
                .dragged_rect
                .get()
                .or_else(|| picker.place.borrow().as_ref().map(Place::rect));
            drawing::draw_screen_with_spot(
                context,
                f64::from(width),
                f64::from(height),
                spot.as_ref(),
                &Palette::for_widget(area),
            );
        });

        let drag = gtk::GestureDrag::new();
        drag.connect_drag_update(glib::clone!(
            #[weak(rename_to = picker)]
            self,
            move |gesture, offset_x, offset_y| {
                if let Some((start_x, start_y)) = gesture.start_point() {
                    picker.dragged_rect.set(picker.rect_between(
                        (start_x, start_y),
                        (start_x + offset_x, start_y + offset_y),
                    ));
                    picker.preview.queue_draw();
                }
            }
        ));
        drag.connect_drag_end(glib::clone!(
            #[weak(rename_to = picker)]
            self,
            move |_, _, _| {
                if let Some(rect) = picker.dragged_rect.take() {
                    picker.choose(Some(Place::from_rect(rect)));
                }
                picker.preview.queue_draw();
            }
        ));
        self.preview.add_controller(drag);
    }

    /// The snapped area between two points in preview pixels, if big enough.
    fn rect_between(&self, start: (f64, f64), end: (f64, f64)) -> Option<FractionRect> {
        let width = f64::from(self.preview.width());
        let height = f64::from(self.preview.height());
        let snap = |value: f64| (value * DRAG_GRID_STEPS).round() / DRAG_GRID_STEPS;
        let (start_x, start_y) = drawing::point_to_fraction(width, height, start.0, start.1);
        let (end_x, end_y) = drawing::point_to_fraction(width, height, end.0, end.1);
        let left = snap(start_x.min(end_x));
        let right = snap(start_x.max(end_x));
        let top = snap(start_y.min(end_y));
        let bottom = snap(start_y.max(end_y));
        let rect = FractionRect {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        };
        (rect.width >= DRAG_MINIMUM_FRACTION && rect.height >= DRAG_MINIMUM_FRACTION)
            .then_some(rect)
    }

    fn choose(&self, place: Option<Place>) {
        *self.place.borrow_mut() = place.clone();
        self.show_place();
        (self.on_changed)(place);
    }

    fn show_place(&self) {
        let place = self.place.borrow().clone();
        self.updating_buttons.set(true);
        for (choice, button) in &self.preset_buttons {
            let selected = match (&place, choice) {
                (None, None) => true,
                (Some(Place::Preset(current)), Some(preset)) => current == preset,
                _ => false,
            };
            button.set_active(selected);
        }
        self.updating_buttons.set(false);
        let caption = match &place {
            None => NONE_CAPTION.to_string(),
            Some(Place::Preset(preset)) => preset.label().to_string(),
            Some(area @ Place::Area(_)) => format!("{CUSTOM_CAPTION_PREFIX}{}", area.label()),
        };
        self.caption.set_label(&caption);
        self.preview.queue_draw();
    }
}

/// Sixteen choices: two rows of eight, or four rows of four in a narrow
/// window, never a lone button on a last row. Follows the window's own
/// breakpoint while the grid is on screen.
fn follow_window_width(presets_grid: &gtk::FlowBox) {
    let handler: Rc<RefCell<Option<(adw::ApplicationWindow, glib::SignalHandlerId)>>> =
        Rc::new(RefCell::new(None));
    let set_columns = |grid: &gtk::FlowBox, window: &adw::ApplicationWindow| {
        let columns = if window.current_breakpoint().is_some() {
            PRESETS_PER_ROW_NARROW
        } else {
            PRESETS_PER_ROW_WIDE
        };
        grid.set_max_children_per_line(columns);
    };
    presets_grid.connect_realize(glib::clone!(
        #[strong]
        handler,
        move |grid| {
            let Some(window) = grid.root().and_downcast::<adw::ApplicationWindow>() else {
                return;
            };
            set_columns(grid, &window);
            let id = window.connect_current_breakpoint_notify(glib::clone!(
                #[weak]
                grid,
                move |window| set_columns(&grid, window)
            ));
            *handler.borrow_mut() = Some((window, id));
        }
    ));
    presets_grid.connect_unrealize(move |_| {
        if let Some((window, id)) = handler.borrow_mut().take() {
            window.disconnect(id);
        }
    });
}

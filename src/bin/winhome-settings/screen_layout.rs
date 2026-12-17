//! A drawing of the connected screens as GNOME arranges them, each labeled
//! with the name the config gives it.

use gtk::glib;
use gtk::pango;
use gtk::prelude::*;

use crate::drawing::{self, Palette, Rectangle};

const VIEW_HEIGHT: i32 = 190;
const VIEW_PADDING: f64 = 18.0;
const SCREEN_GAP: f64 = 3.0;
const CORNER_RADIUS: f64 = 8.0;
const TEXT_PADDING: f64 = 8.0;
const NAMED_FILL_ALPHA: f64 = 0.22;
const UNNAMED_FILL_ALPHA: f64 = 0.06;
const UNNAMED_BORDER_ALPHA: f64 = 0.35;
const SECONDARY_TEXT_ALPHA: f64 = 0.7;
/// Used when the shell did not report a size (no bridge loaded).
const FALLBACK_WIDTH: i32 = 1920;
const FALLBACK_HEIGHT: i32 = 1080;
pub const UNNAMED_LABEL: &str = "Unnamed";

#[derive(Debug, Clone)]
pub struct ScreenTile {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub name: Option<String>,
    pub model: String,
}

impl ScreenTile {
    fn size(&self) -> (f64, f64) {
        if self.width > 0 && self.height > 0 {
            (f64::from(self.width), f64::from(self.height))
        } else {
            (f64::from(FALLBACK_WIDTH), f64::from(FALLBACK_HEIGHT))
        }
    }
}

pub fn layout_view(tiles: Vec<ScreenTile>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_height(VIEW_HEIGHT)
        .hexpand(true)
        .build();
    area.add_css_class("screen-layout");
    let description = tiles
        .iter()
        .map(|tile| {
            format!(
                "{} ({})",
                tile.name.as_deref().unwrap_or(UNNAMED_LABEL),
                tile.model
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    area.update_property(&[gtk::accessible::Property::Label(&format!(
        "Connected screens: {description}"
    ))]);
    area.set_draw_func(move |area, context, width, height| {
        draw(area, context, f64::from(width), f64::from(height), &tiles);
    });
    area
}

fn draw(
    area: &gtk::DrawingArea,
    context: &gtk::cairo::Context,
    width: f64,
    height: f64,
    tiles: &[ScreenTile],
) {
    if tiles.is_empty() {
        return;
    }
    let palette = Palette::for_widget(area);
    let left = tiles.iter().map(|tile| f64::from(tile.x)).fold(f64::MAX, f64::min);
    let top = tiles.iter().map(|tile| f64::from(tile.y)).fold(f64::MAX, f64::min);
    let right = tiles
        .iter()
        .map(|tile| f64::from(tile.x) + tile.size().0)
        .fold(f64::MIN, f64::max);
    let bottom = tiles
        .iter()
        .map(|tile| f64::from(tile.y) + tile.size().1)
        .fold(f64::MIN, f64::max);
    let scale = ((width - 2.0 * VIEW_PADDING) / (right - left))
        .min((height - 2.0 * VIEW_PADDING) / (bottom - top));
    if !scale.is_finite() || scale <= 0.0 {
        return;
    }
    let offset_x = (width - (right - left) * scale) / 2.0;
    let offset_y = (height - (bottom - top) * scale) / 2.0;

    for tile in tiles {
        let (tile_width, tile_height) = tile.size();
        let rectangle = Rectangle {
            x: offset_x + (f64::from(tile.x) - left) * scale + SCREEN_GAP,
            y: offset_y + (f64::from(tile.y) - top) * scale + SCREEN_GAP,
            width: tile_width * scale - 2.0 * SCREEN_GAP,
            height: tile_height * scale - 2.0 * SCREEN_GAP,
        };
        drawing::rounded_rectangle(context, &rectangle, CORNER_RADIUS);
        if tile.name.is_some() {
            drawing::set_color(context, &palette.accent, NAMED_FILL_ALPHA);
            let _ = context.fill_preserve();
            drawing::set_color(context, &palette.accent, 1.0);
            context.set_line_width(2.0);
        } else {
            drawing::set_color(context, &palette.foreground, UNNAMED_FILL_ALPHA);
            let _ = context.fill_preserve();
            drawing::set_color(context, &palette.foreground, UNNAMED_BORDER_ALPHA);
            context.set_line_width(1.5);
            context.set_dash(&[5.0, 4.0], 0.0);
        }
        let _ = context.stroke();
        context.set_dash(&[], 0.0);
        draw_labels(area, context, &rectangle, tile, &palette);
    }
}

fn draw_labels(
    area: &gtk::DrawingArea,
    context: &gtk::cairo::Context,
    rectangle: &Rectangle,
    tile: &ScreenTile,
    palette: &Palette,
) {
    let text_width = (rectangle.width - 2.0 * TEXT_PADDING).max(1.0);
    let make_layout = |markup: &str| {
        let layout = area.create_pango_layout(None);
        layout.set_markup(markup);
        layout.set_width((text_width * f64::from(pango::SCALE)) as i32);
        layout.set_alignment(pango::Alignment::Center);
        layout.set_ellipsize(pango::EllipsizeMode::End);
        layout
    };
    let name_markup = match &tile.name {
        Some(name) => format!(
            "<span size='large' weight='bold'>{}</span>",
            glib::markup_escape_text(name)
        ),
        None => format!("<span style='italic'>{UNNAMED_LABEL}</span>"),
    };
    let model_markup = format!(
        "<span size='small'>{}</span>",
        glib::markup_escape_text(&tile.model)
    );
    let name_layout = make_layout(&name_markup);
    let model_layout = make_layout(&model_markup);
    let (_, name_height) = name_layout.pixel_size();
    let (_, model_height) = model_layout.pixel_size();
    let show_model = f64::from(name_height + model_height) + 4.0 < rectangle.height;
    let total_height = if show_model {
        f64::from(name_height + model_height) + 2.0
    } else {
        f64::from(name_height)
    };
    let mut text_y = rectangle.y + (rectangle.height - total_height) / 2.0;

    drawing::set_color(context, &palette.foreground, 1.0);
    context.move_to(rectangle.x + TEXT_PADDING, text_y);
    pangocairo::functions::show_layout(context, &name_layout);
    if show_model {
        text_y += f64::from(name_height) + 2.0;
        drawing::set_color(context, &palette.foreground, SECONDARY_TEXT_ALPHA);
        context.move_to(rectangle.x + TEXT_PADDING, text_y);
        pangocairo::functions::show_layout(context, &model_layout);
    }
}

//! Cairo helpers for the little screen pictures: a screen outline with the
//! window's spot highlighted in the accent color.

use gtk::cairo;
use gtk::gdk::RGBA;
use gtk::prelude::*;

use winhome::config::FractionRect;

/// Opacities used against the foreground color, so both light and dark
/// styles get the same contrast.
const SCREEN_FILL_ALPHA: f64 = 0.06;
const SCREEN_BORDER_ALPHA: f64 = 0.35;
const TOP_BAR_ALPHA: f64 = 0.18;
const SPOT_FILL_ALPHA: f64 = 0.45;
/// Thumbnails narrower than this skip the top bar, it would be a smudge.
const TOP_BAR_MINIMUM_WIDTH: f64 = 80.0;

pub struct Palette {
    pub foreground: RGBA,
    pub accent: RGBA,
}

impl Palette {
    pub fn for_widget(widget: &impl IsA<gtk::Widget>) -> Self {
        Self {
            foreground: widget.as_ref().color(),
            accent: adw::StyleManager::default().accent_color_rgba(),
        }
    }
}

pub fn set_color(context: &cairo::Context, color: &RGBA, alpha: f64) {
    context.set_source_rgba(
        f64::from(color.red()),
        f64::from(color.green()),
        f64::from(color.blue()),
        f64::from(color.alpha()) * alpha,
    );
}

pub struct Rectangle {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

pub fn rounded_rectangle(context: &cairo::Context, rectangle: &Rectangle, radius: f64) {
    let Rectangle {
        x,
        y,
        width,
        height,
    } = *rectangle;
    let radius = radius.min(width / 2.0).min(height / 2.0).max(0.0);
    let quarter = std::f64::consts::FRAC_PI_2;
    context.new_sub_path();
    context.arc(x + width - radius, y + radius, radius, -quarter, 0.0);
    context.arc(x + width - radius, y + height - radius, radius, 0.0, quarter);
    context.arc(x + radius, y + height - radius, radius, quarter, 2.0 * quarter);
    context.arc(x + radius, y + radius, radius, 2.0 * quarter, 3.0 * quarter);
    context.close_path();
}

/// Sizes that scale with the drawing, so a 32 px thumbnail and a 260 px
/// preview look like the same object.
struct ScreenStyle {
    corner_radius: f64,
    border_width: f64,
    inset: f64,
    top_bar_height: Option<f64>,
}

impl ScreenStyle {
    fn for_size(width: f64, height: f64) -> Self {
        Self {
            corner_radius: (width * 0.04).clamp(2.0, 10.0),
            border_width: if width > TOP_BAR_MINIMUM_WIDTH { 1.5 } else { 1.0 },
            inset: (width * 0.025).clamp(1.5, 6.0),
            top_bar_height: (width > TOP_BAR_MINIMUM_WIDTH)
                .then(|| (height * 0.045).clamp(4.0, 9.0)),
        }
    }

    fn outline(&self, width: f64, height: f64) -> Rectangle {
        let half_border = self.border_width / 2.0;
        Rectangle {
            x: half_border,
            y: half_border,
            width: width - self.border_width,
            height: height - self.border_width,
        }
    }

    /// The usable part of the drawn screen, below its top bar.
    fn work_area(&self, width: f64, height: f64) -> Rectangle {
        let top = self.top_bar_height.unwrap_or(0.0) + self.inset;
        Rectangle {
            x: self.inset,
            y: top,
            width: (width - 2.0 * self.inset).max(1.0),
            height: (height - top - self.inset).max(1.0),
        }
    }
}

/// A screen of `width` x `height` at the origin, with `spot` filled in.
pub fn draw_screen_with_spot(
    context: &cairo::Context,
    width: f64,
    height: f64,
    spot: Option<&FractionRect>,
    palette: &Palette,
) {
    let style = ScreenStyle::for_size(width, height);
    let outline = style.outline(width, height);
    rounded_rectangle(context, &outline, style.corner_radius);
    set_color(context, &palette.foreground, SCREEN_FILL_ALPHA);
    let _ = context.fill_preserve();
    set_color(context, &palette.foreground, SCREEN_BORDER_ALPHA);
    context.set_line_width(style.border_width);
    let _ = context.stroke();

    if let Some(bar_height) = style.top_bar_height {
        let _ = context.save();
        rounded_rectangle(context, &outline, style.corner_radius);
        context.clip();
        context.rectangle(0.0, 0.0, width, bar_height + outline.y);
        set_color(context, &palette.foreground, TOP_BAR_ALPHA);
        let _ = context.fill();
        let _ = context.restore();
    }

    let Some(spot) = spot else {
        return;
    };
    let area = style.work_area(width, height);
    let gap = (width * 0.008).clamp(0.5, 2.0);
    let spot_rectangle = Rectangle {
        x: area.x + spot.x * area.width + gap,
        y: area.y + spot.y * area.height + gap,
        width: (spot.width * area.width - 2.0 * gap).max(1.0),
        height: (spot.height * area.height - 2.0 * gap).max(1.0),
    };
    rounded_rectangle(context, &spot_rectangle, style.corner_radius * 0.6);
    set_color(context, &palette.accent, SPOT_FILL_ALPHA);
    let _ = context.fill_preserve();
    set_color(context, &palette.accent, 1.0);
    context.set_line_width(style.border_width);
    let _ = context.stroke();
}

/// Inverse of the drawing above: a point in widget pixels to a fraction of
/// the work area, clamped to it.
pub fn point_to_fraction(width: f64, height: f64, point_x: f64, point_y: f64) -> (f64, f64) {
    let area = ScreenStyle::for_size(width, height).work_area(width, height);
    (
        ((point_x - area.x) / area.width).clamp(0.0, 1.0),
        ((point_y - area.y) / area.height).clamp(0.0, 1.0),
    )
}

/// A thumbnail widget of a screen with a spot, for buttons and row suffixes.
pub fn spot_thumbnail(width: i32, height: i32, spot: Option<FractionRect>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(width)
        .content_height(height)
        .valign(gtk::Align::Center)
        .halign(gtk::Align::Center)
        .build();
    set_thumbnail_spot(&area, spot);
    area
}

pub fn set_thumbnail_spot(area: &gtk::DrawingArea, spot: Option<FractionRect>) {
    area.set_draw_func(move |area, context, width, height| {
        let palette = Palette::for_widget(area);
        draw_screen_with_spot(
            context,
            f64::from(width),
            f64::from(height),
            spot.as_ref(),
            &palette,
        );
    });
    area.queue_draw();
}

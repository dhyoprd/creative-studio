//! Cropping a reference by hand: on its picture with the pointer, or in four
//! boxes.

use egui::{
    Color32, CornerRadius, Key, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, TextureId, Ui, Vec2,
};
use egui::{Role, WidgetInfo, pos2, vec2};
use studio_core::Crop;

use crate::drafts::{Drafts, Entry};

/// How high a picture is drawn at most.
const HEIGHT: f32 = 180.0;
/// A drag shorter than this, either way, is a click that slipped.
const SLIP: f32 = 4.0;

/// The part of the picture being drawn, from where the pointer was pressed.
#[derive(Debug, Default)]
pub(super) struct Drawing {
    from: Option<Pos2>,
}

/// An image, as wide and high as it says, and the part of it that counts.
#[derive(Debug, Clone, Copy)]
pub(super) struct Cropped {
    pub(super) size: (u32, u32),
    pub(super) crop: Option<Crop>,
    /// Another crop, to be shown beside it.
    pub(super) suggested: Option<Crop>,
}

impl Cropped {
    fn part(&self) -> Crop {
        let (width, height) = self.size;
        self.crop.unwrap_or(Crop {
            x: 0,
            y: 0,
            width,
            height,
        })
    }

    /// `part` as a crop of the image: none if it is all of it.
    fn as_crop(&self, part: Crop) -> Option<Crop> {
        let all = Cropped {
            crop: None,
            ..*self
        }
        .part();
        (part != all).then_some(part)
    }

    /// What lies between the two corners `a` and `b`, which are shares of the
    /// image's width and height. It has at least one pixel.
    fn between(&self, a: Vec2, b: Vec2) -> Crop {
        let side = |a: f32, b: f32, all: u32| {
            let pixel = |share: f32| (share.clamp(0.0, 1.0) * all as f32).round() as u32;
            let from = pixel(a.min(b)).min(all.saturating_sub(1));
            (from, pixel(a.max(b)).max(from + 1) - from)
        };
        let (x, width) = side(a.x, b.x, self.size.0);
        let (y, height) = side(a.y, b.y, self.size.1);
        Crop {
            x,
            y,
            width,
            height,
        }
    }
}

/// One of the four numbers of a crop.
struct Field {
    name: &'static str,
    get: fn(Crop) -> u32,
    /// The least and the most it may be in an image of this size.
    range: fn(Crop, (u32, u32)) -> (u32, u32),
    set: fn(Crop, u32, (u32, u32)) -> Crop,
}

/// Moving an edge past the other side takes that with it, so that any left and
/// top in the image can be typed first.
const FIELDS: [Field; 4] = [
    Field {
        name: "Left",
        get: |crop| crop.x,
        range: |_, (width, _)| (0, width - 1),
        set: |crop, x, (width, _)| Crop {
            x,
            width: crop.width.min(width - x),
            ..crop
        },
    },
    Field {
        name: "Top",
        get: |crop| crop.y,
        range: |_, (_, height)| (0, height - 1),
        set: |crop, y, (_, height)| Crop {
            y,
            height: crop.height.min(height - y),
            ..crop
        },
    },
    Field {
        name: "Width",
        get: |crop| crop.width,
        range: |crop, (width, _)| (1, width - crop.x),
        set: |crop, width, _| Crop { width, ..crop },
    },
    Field {
        name: "Height",
        get: |crop| crop.height,
        range: |crop, (_, height)| (1, height - crop.y),
        set: |crop, height, _| Crop { height, ..crop },
    },
];

/// The four boxes, in the image's own pixels. Returns the crop that one of
/// them makes, or why it can't be.
pub(super) fn boxes(
    ui: &mut Ui,
    drafts: &mut Drafts,
    image: Cropped,
) -> Option<Result<Option<Crop>, String>> {
    let part = image.part();
    let mut out = None;
    ui.columns(FIELDS.len(), |columns| {
        for (ui, field) in columns.iter_mut().zip(&FIELDS) {
            ui.label(field.name);
            let id = ui.make_persistent_id(("crop", field.name));
            let label = format!("Crop {}", field.name.to_lowercase());
            let shown = (field.get)(part).to_string();
            if let Some(typed) = drafts.text_box(ui, id, &label, &shown, Entry::Value) {
                out = Some(put(field, part, image, &typed));
            }
        }
    });
    out
}

fn put(field: &Field, part: Crop, image: Cropped, typed: &str) -> Result<Option<Crop>, String> {
    let (least, most) = (field.range)(part, image.size);
    let to = typed.trim().parse().ok();
    let to = to.filter(|to| (least..=most).contains(to)).ok_or_else(|| {
        let name = field.name;
        format!("{name}: “{typed}” is not a whole number of pixels from {least} to {most}.")
    })?;
    Ok(image.as_crop((field.set)(part, to, image.size)))
}

/// Draws `frame`, on which the image is fitted whole and centred, with what is
/// cropped away in shade. Returns the crop that the user draws on it.
pub(super) fn picture(
    ui: &mut Ui,
    drawing: &mut Drawing,
    frame: Option<(TextureId, Vec2)>,
    image: Cropped,
) -> Option<Option<Crop>> {
    let size = vec2(image.size.0 as f32, image.size.1 as f32);
    let room = vec2(ui.available_width(), HEIGHT);
    let shown = size * (room / size).min_elem();
    let (area, response) = ui.allocate_exact_size(shown, Sense::drag());
    response.widget_info(|| WidgetInfo::labeled(Role::Image, true, "Picture to crop"));
    let Some((texture, canvas)) = frame else {
        ui.painter().rect_filled(area, 0.0, Color32::BLACK);
        return None;
    };
    // Where on the Frame the image is, as shares of it.
    let fitted = size * (canvas / size).min_elem() / canvas;
    let uv = Rect::from_center_size(pos2(0.5, 0.5), fitted);
    let painter = ui.painter_at(area.expand(1.0));
    painter.image(texture, area, uv, Color32::WHITE);

    let response = response.on_hover_cursor(egui::CursorIcon::Crosshair);
    if response.drag_started() {
        drawing.from = ui.input(|input| input.pointer.press_origin());
    }
    if ui.input(|input| input.key_pressed(Key::Escape)) {
        drawing.from = None;
    }
    let share = |at: Pos2| (at - area.min) / area.size();
    let drawn = drawing.from.zip(response.interact_pointer_pos());
    let drawn = drawn.filter(|(from, to)| (*to - *from).abs().min_elem() >= SLIP);
    let drawn = drawn.map(|(from, to)| image.between(share(from), share(to)));

    let part = drawn.unwrap_or(image.part());
    let on = |x: u32, y: u32| area.min + vec2(x as f32, y as f32) / size * area.size();
    let around = |part: Crop| {
        Rect::from_min_max(
            on(part.x, part.y),
            on(part.x + part.width, part.y + part.height),
        )
    };
    let kept = around(part);
    if image.as_crop(part).is_some() {
        let shade = Color32::from_black_alpha(160);
        for away in [
            Rect::from_min_max(area.min, pos2(area.right(), kept.top())),
            Rect::from_min_max(pos2(area.left(), kept.bottom()), area.max),
            Rect::from_min_max(pos2(area.left(), kept.top()), kept.left_bottom()),
            Rect::from_min_max(kept.right_top(), pos2(area.right(), kept.bottom())),
        ] {
            painter.rect_filled(away, 0.0, shade);
        }
        let line = Stroke::new(1.5, ui.visuals().selection.stroke.color);
        painter.rect_stroke(kept, CornerRadius::ZERO, line, StrokeKind::Middle);
    }
    if let Some(suggested) = image.suggested.map(around) {
        let corners = [
            suggested.left_top(),
            suggested.right_top(),
            suggested.right_bottom(),
            suggested.left_bottom(),
            suggested.left_top(),
        ];
        // Dark under light, to be seen on any picture.
        for (color, from) in [(Color32::BLACK, 0.0), (Color32::WHITE, 5.0)] {
            let line = Stroke::new(1.5, color);
            painter.extend(Shape::dashed_line_with_offset(
                &corners,
                line,
                &[5.0],
                &[5.0],
                from,
            ));
        }
    }
    if !response.drag_stopped() {
        return None;
    }
    drawing.from = None;
    drawn.map(|part| image.as_crop(part))
}

#[cfg(test)]
mod tests {
    use super::*;

    const IMAGE: Cropped = Cropped {
        size: (100, 50),
        crop: None,
        suggested: None,
    };

    fn crop(x: u32, y: u32, width: u32, height: u32) -> Crop {
        Crop {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn a_drag_either_way_makes_the_same_crop_inside_the_image() {
        let (a, b) = (vec2(0.1, 0.2), vec2(0.5, 0.8));
        assert_eq!(IMAGE.between(a, b), crop(10, 10, 40, 30));
        assert_eq!(IMAGE.between(b, a), crop(10, 10, 40, 30));
        let past = IMAGE.between(vec2(0.9, 0.9), vec2(1.4, 3.0));
        assert_eq!(past, crop(90, 45, 10, 5));
        let outside = IMAGE.between(vec2(1.2, 1.2), vec2(1.4, 3.0));
        assert_eq!(outside, crop(99, 49, 1, 1));
        let all = IMAGE.between(Vec2::ZERO, Vec2::splat(1.0));
        assert_eq!(IMAGE.as_crop(all), None);
    }

    #[test]
    fn a_number_typed_keeps_the_crop_inside_the_image() {
        let [left, _, width, _] = &FIELDS;
        let all = IMAGE.part();
        let moved = put(left, all, IMAGE, "30").unwrap();
        assert_eq!(moved, Some(crop(30, 0, 70, 50)));
        assert_eq!(put(width, all, IMAGE, " 20 "), Ok(Some(crop(0, 0, 20, 50))));
        assert_eq!(put(width, all, IMAGE, "100"), Ok(None));
        for typed in ["0", "101", "-1", "wide", ""] {
            assert!(put(width, all, IMAGE, typed).is_err(), "{typed}");
        }
    }
}

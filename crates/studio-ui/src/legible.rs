//! Colours that text can be read in, on a dark window and on a light one.
//! egui's own weak text can be read on neither, so [`install`] gives it
//! others: hardly weaker on a dark window, whose plain text is grey already.

use egui::{Color32, Response, RichText, Theme, Ui, Visuals};

/// Weak text, such as a hint, on a dark window and on a light one.
const WEAK: [(Theme, Color32); 2] = [
    (Theme::Dark, Color32::from_gray(138)),
    (Theme::Light, Color32::from_gray(105)),
];

/// The colour of what is wrong, on a dark window.
const ERROR: Color32 = Color32::from_rgb(0xE5, 0x6B, 0x6B);

/// Makes weak text one that can be read, in both themes.
pub(crate) fn install(ctx: &egui::Context) {
    for (theme, colour) in WEAK {
        ctx.style_mut_of(theme, |style| {
            style.visuals.weak_text_color = Some(colour);
        });
    }
}

/// Makes every text of `ui` one that can be read on the selection's colour.
pub(crate) fn on_selection(ui: &mut Ui) -> Color32 {
    let visuals = ui.visuals_mut();
    let colour = visuals.selection.stroke.color;
    visuals.override_text_color = Some(colour);
    visuals.weak_text_color = Some(colour);
    colour
}

/// The colour of what is wrong.
pub(crate) fn error(visuals: &Visuals) -> Color32 {
    legible(ERROR, visuals)
}

/// The colour of what the user should look at.
pub(crate) fn warning(visuals: &Visuals) -> Color32 {
    legible(visuals.warn_fg_color, visuals)
}

/// `colour`, which is made for text on a dark window, dark enough for text on
/// a light one.
pub(crate) fn legible(colour: Color32, visuals: &Visuals) -> Color32 {
    if visuals.dark_mode {
        colour
    } else {
        colour.lerp_to_gamma(Color32::BLACK, 0.45)
    }
}

/// Text that explains or adds to what is above it.
pub(crate) fn aside(ui: &mut Ui, text: impl Into<String>) -> Response {
    ui.label(RichText::new(text).small())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use egui::epaint::ClippedShape;
    use egui::{Rect, Shape, Theme, vec2};

    /// How much lighter one colour is than the other, as WCAG 2 has it.
    fn contrast(one: Color32, other: Color32) -> f32 {
        let light = |colour| {
            let colour = egui::Rgba::from(colour);
            0.2126 * colour.r() + 0.7152 * colour.g() + 0.0722 * colour.b() + 0.05
        };
        let (one, other) = (light(one), light(other));
        one.max(other) / one.min(other)
    }

    /// Each text of `shapes`, with its colour and that of what is behind it,
    /// which is `window` where nothing else is.
    fn colours(shapes: Vec<ClippedShape>, window: Color32) -> Vec<(String, Color32, Color32)> {
        fn each(
            shape: Shape,
            behind: &mut Vec<(Rect, Color32)>,
            out: &mut Vec<(String, Color32, Color32)>,
        ) {
            let under = |behind: &[(Rect, Color32)], at| {
                let over = behind.iter().rev().find(|(area, _)| area.contains(at));
                over.expect("the window is behind it all").1
            };
            match shape {
                Shape::Vec(shapes) => {
                    for shape in shapes {
                        each(shape, behind, out);
                    }
                }
                Shape::Rect(rect) if rect.fill != Color32::TRANSPARENT => {
                    let fill = under(behind, rect.rect.center()).blend(rect.fill);
                    behind.push((rect.rect, fill));
                }
                Shape::Text(text) => {
                    let behind = under(behind, text.pos + text.galley.size() / 2.0);
                    for section in &text.galley.job.sections {
                        let colour =
                            text.override_text_color
                                .unwrap_or(match section.format.color {
                                    Color32::PLACEHOLDER => text.fallback_color,
                                    colour => colour,
                                });
                        out.push((text.galley.text().to_owned(), colour, behind));
                    }
                }
                _ => {}
            }
        }
        let mut behind = vec![(Rect::EVERYTHING, window)];
        let mut out = Vec::new();
        for clipped in shapes {
            each(clipped.shape, &mut behind, &mut out);
        }
        out
    }

    /// Asserts that every text of `shapes` can be read, drawn by `ctx`.
    pub(crate) fn assert_legible(ctx: &egui::Context, shapes: Vec<ClippedShape>, when: &str) {
        let texts = colours(shapes, ctx.global_style().visuals.panel_fill);
        assert!(!texts.is_empty(), "nothing was drawn, {when}");
        for (text, colour, behind) in texts {
            let contrast = contrast(colour, behind);
            assert!(
                contrast >= 4.5,
                "{contrast:.1} for “{text}”, {colour:?} on {behind:?}, {when}"
            );
        }
    }

    /// Asserts that every text `add` draws can be read, in either theme and
    /// wherever the pointer is.
    pub(crate) fn assert_legible_everywhere(mut add: impl FnMut(&mut Ui)) {
        const SIZE: egui::Vec2 = vec2(360.0, 1600.0);
        for theme in [Theme::Dark, Theme::Light] {
            let ctx = egui::Context::default();
            crate::fonts::install(&ctx);
            install(&ctx);
            ctx.set_theme(theme);
            let mut frame = |events| {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, SIZE)),
                    events,
                    ..Default::default()
                };
                let mut drawn = ctx.run_ui(input, &mut add);
                // No screen, so no textures to keep.
                drawn.textures_delta.clear();
                (drawn.shapes, ctx.global_style().visuals.clone())
            };
            // egui measures its fonts before all is in place.
            for _ in 0..3 {
                frame(Vec::new());
            }
            for y in (0..SIZE.y as u16).step_by(9) {
                let over = egui::pos2(40.0, f32::from(y));
                frame(vec![egui::Event::PointerMoved(over)]);
                let (shapes, visuals) = frame(Vec::new());
                assert_eq!(visuals.dark_mode, theme == Theme::Dark);
                assert_legible(&ctx, shapes, &format!("{theme:?}, pointer at {over}"));
            }
        }
    }
}

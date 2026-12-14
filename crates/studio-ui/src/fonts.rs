//! The one place fonts and text styles are set. Manrope is egui's
//! proportional family and Conda the display family; panels pick a text
//! style, never a font file. Timecodes and other changing numbers take
//! [`egui::TextStyle::Monospace`], since egui can't ask Manrope for tabular
//! figures.

use std::sync::Arc;

use egui::{FontData, FontDefinitions, FontFamily, FontId, FontTweak, TextStyle};

/// The name of the display family, for panel headers, empty-state headings
/// and the app title only.
pub const DISPLAY: &str = "Conda";
/// Manrope's other static weights; its Regular is the proportional family.
pub const MEDIUM: &str = "Manrope Medium";
pub const SEMIBOLD: &str = "Manrope SemiBold";
pub const BOLD: &str = "Manrope Bold";
/// The text style of the app title; headers and headings take
/// [`TextStyle::Heading`].
pub const TITLE: &str = "Title";

/// Conda draws its capitals above the line box its metrics declare, so they
/// are clipped unless shifted down by this fraction of the size.
const CONDA_DROP: f32 = 0.2;

/// The display family.
pub fn display() -> FontFamily {
    FontFamily::Name(DISPLAY.into())
}

/// The title's text style.
pub fn title() -> TextStyle {
    TextStyle::Name(TITLE.into())
}

macro_rules! font {
    ($file:literal) => {
        (
            $file,
            include_bytes!(concat!("../assets/fonts/", $file)).as_slice(),
        )
    };
}

/// Installs the faces and text styles. They apply from the next frame.
pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(definitions());
    ctx.all_styles_mut(|style| {
        let proportional = |size| FontId::new(size, FontFamily::Proportional);
        style.text_styles = [
            (title(), FontId::new(22.0, display())),
            (TextStyle::Heading, FontId::new(16.0, display())),
            (TextStyle::Body, proportional(14.0)),
            (
                TextStyle::Button,
                FontId::new(14.0, FontFamily::Name(MEDIUM.into())),
            ),
            (TextStyle::Small, proportional(11.0)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
    });
}

/// egui's defaults, with our faces in front: whatever they don't cover still
/// renders.
fn definitions() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let fallbacks = fonts.families[&FontFamily::Proportional].clone();
    let faces = [
        (FontFamily::Proportional, font!("Manrope-Regular.ttf")),
        (FontFamily::Name(MEDIUM.into()), font!("Manrope-Medium.ttf")),
        (
            FontFamily::Name(SEMIBOLD.into()),
            font!("Manrope-SemiBold.ttf"),
        ),
        (FontFamily::Name(BOLD.into()), font!("Manrope-Bold.ttf")),
        (display(), font!("Conda-Regular.otf")),
    ];
    for (family, (file, bytes)) in faces {
        let name = file.split('.').next().unwrap_or(file).to_owned();
        let mut data = FontData::from_static(bytes);
        if family == display() {
            data = data.tweak(FontTweak {
                y_offset_factor: CONDA_DROP,
                ..FontTweak::default()
            });
        }
        fonts.font_data.insert(name.clone(), Arc::new(data));
        let mut list = vec![name];
        // Conda covers less than Manrope, so it falls back to it first.
        if family == display() {
            list.push("Manrope-Regular".to_owned());
        }
        list.extend(fallbacks.iter().cloned());
        fonts.families.insert(family, list);
    }
    fonts
}

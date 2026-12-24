//! What the user is told of a Model's weights, in the same words wherever they
//! decide about them: on the Models page and before a Run (ADR-0023).

use egui::{CollapsingHeader, Ui};
use studio_core::{Licence, OutputRights, WeightManifest, size_in_words as size};

/// What the licence of a Model says of what it makes.
pub(crate) fn allowed(rights: OutputRights) -> &'static str {
    match rights {
        OutputRights::Commercial => "What it makes may be used for anything, paid work included.",
        OutputRights::NonCommercial => {
            "What it makes may not be used for anything that earns money."
        }
    }
}

/// The licences of the files, one a line, with what each allows.
pub(crate) fn terms(ui: &mut Ui, manifest: &WeightManifest) {
    for (licence, rights) in licences(manifest) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Licence:");
            ui.hyperlink_to(&licence.name, &licence.url);
            ui.label(allowed(rights));
        });
    }
}

/// The licences of the files, with what each allows, each once.
pub(crate) fn licences(manifest: &WeightManifest) -> Vec<(&Licence, OutputRights)> {
    let mut all = Vec::new();
    for file in &manifest.files {
        let licence = (&file.licence, file.output_rights);
        if !all.contains(&licence) {
            all.push(licence);
        }
    }
    all
}

/// The hosts the files come from, each once.
pub(crate) fn hosts(manifest: &WeightManifest) -> String {
    let mut all: Vec<&str> = Vec::new();
    for file in &manifest.files {
        let rest = file.source.split_once("://").map_or("", |(_, rest)| rest);
        let host = rest.split('/').next().unwrap_or_default();
        if !all.contains(&host) {
            all.push(host);
        }
    }
    all.join(" and ")
}

/// Every file, for whoever wants to know.
pub(crate) fn files(ui: &mut Ui, manifest: &WeightManifest) {
    let shown = CollapsingHeader::new("Files").show(ui, |ui| {
        for file in &manifest.files {
            ui.label(format!(
                "{}, {}, {}",
                file.name,
                size(file.size),
                file.format
            ));
            ui.weak(format!("From {}", file.source));
            ui.weak(format!("SHA-256 {}", file.sha256));
            if let Some(from) = &file.converted_from {
                ui.weak(format!(
                    "Converted by us from {}, SHA-256 {}",
                    from.source, from.sha256
                ));
            }
        }
    });
    let name = format!("Files of {}", manifest.endpoint);
    shown.header_response.accessible_name(name);
}

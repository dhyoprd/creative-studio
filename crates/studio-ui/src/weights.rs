//! What the user is told of a Model's weights, in the same words wherever they
//! decide about them: on the Models page and before a Run (ADR-0023).

use std::collections::BTreeMap;

use egui::{CollapsingHeader, RichText, Ui};
use studio_core::{
    Error, Licence, OutputRights, RunNeed, WeightFile, WeightManifest, size_in_words as size,
};

use crate::legible::{aside, legible};

/// What the licence of a Model says of what it makes.
pub(crate) fn allowed(rights: OutputRights) -> &'static str {
    match rights {
        OutputRights::Commercial => "What it makes may be used for anything, paid work included.",
        OutputRights::NonCommercial => {
            "What it makes may not be used for anything that earns money."
        }
    }
}

/// The weights to download first, if that is why the engine refused.
pub(crate) fn missing_for(error: &Error) -> Option<Vec<WeightManifest>> {
    let Error::AcceptanceRequired { needs, .. } = error else {
        return None;
    };
    let manifests = needs.iter().filter_map(|need| match need {
        RunNeed::Download { manifest, .. } => Some(manifest.clone()),
        _ => None,
    });
    Some(manifests.collect()).filter(|missing: &Vec<_>| !missing.is_empty())
}

/// How much there is to download of `manifests`, in words. A file that two
/// Models share is downloaded once.
pub(crate) fn download_size(manifests: &[WeightManifest]) -> String {
    let files = manifests.iter().flat_map(|manifest| &manifest.files);
    let sizes: BTreeMap<_, _> = files.map(|file| (file.sha256, file.size)).collect();
    size(sizes.values().sum())
}

/// The licences of the files, one a line, with what each allows, and then what
/// else is to be known of the build.
pub(crate) fn terms(ui: &mut Ui, manifest: &WeightManifest) {
    for (licence, rights) in licences(manifest) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Licence:");
            link(ui, &licence.name, &licence.url);
            ui.label(allowed(rights));
        });
    }
    if let Some(note) = &manifest.note {
        ui.label(note);
    }
}

/// A link that can be read on a light window too, which egui's own can't.
pub(crate) fn link(ui: &mut Ui, text: &str, url: &str) {
    let colour = legible(ui.visuals().hyperlink_color, ui.visuals());
    ui.hyperlink_to(RichText::new(text).color(colour), url);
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
            what(ui, file);
        }
    });
    let name = format!("Files of {}", manifest.endpoint);
    shown.header_response.accessible_name(name);
}

/// What `file` is, and where it comes from.
fn what(ui: &mut Ui, file: &WeightFile) {
    ui.label(format!(
        "{}, {}, {}",
        file.name,
        size(file.size),
        file.format
    ));
    aside(ui, format!("From {}", file.source));
    aside(ui, format!("SHA-256 {}", file.sha256));
    if let Some(from) = &file.converted_from {
        aside(ui, format!("Converted by {} from", from.by));
        for file in &from.files {
            aside(ui, format!("{}, SHA-256 {}", file.source, file.sha256));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use studio_core::{ConvertedFrom, EndpointId, ModelId, OriginalFile, WeightFormat, WeightHash};

    use super::*;
    use crate::legible::tests::assert_legible_everywhere;

    /// A file of `size` bytes, which is another file for each `hash`.
    pub(crate) fn file(hash: u8, size: u64) -> WeightFile {
        WeightFile {
            name: format!("{hash}.gguf"),
            source: format!("https://weights.example/{hash}.gguf"),
            size,
            sha256: WeightHash::new([hash; 32]),
            format: WeightFormat::Gguf,
            licence: Licence {
                id: "test".to_owned(),
                name: "Test Licence".to_owned(),
                url: "https://weights.example/licence".to_owned(),
                permissive: false,
            },
            output_rights: OutputRights::Commercial,
            converted_from: None,
        }
    }

    #[test]
    fn every_text_is_legible() {
        let mut file = file(1, 100);
        file.converted_from = Some(ConvertedFrom {
            by: "somebody".to_owned(),
            files: vec![OriginalFile {
                source: "https://weights.example/1.safetensors".to_owned(),
                sha256: WeightHash::new([2; 32]),
            }],
        });
        let manifest = WeightManifest {
            endpoint: EndpointId("local/a".to_owned()),
            model: ModelId("a-model".to_owned()),
            files: vec![file.clone()],
            note: Some("It marks nothing it makes.".to_owned()),
        };
        assert_legible_everywhere(|ui| {
            terms(ui, &manifest);
            files(ui, &manifest);
            what(ui, &file);
        });
    }
}

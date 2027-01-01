//! What may be done with the output of an Endpoint, by its Model's licence and
//! by its Provider's terms: before a Run, and for a Take, as it was when the
//! Take was kept. What limits it says so in its first words, not only by its
//! colour.

use egui::{RichText, Ui};
use studio_core::{EndpointDescriptor, EndpointId, OutputRights, Take, TakeEndpoint, UsageTerms};

use crate::legible::{self, aside};
use crate::outside::{BRIEF, FULL, excerpt};
use crate::words::{ended, sentence};

/// One thing that somebody who uses the output should know.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Term {
    /// It limits what the output may be used for: in two or three words, and
    /// in full.
    Limit { brief: &'static str, full: String },
    /// Nobody has checked this.
    Unchecked(&'static str),
}

const NO_COMMERCIAL_USE: &str = "No commercial use";
const ALLOWED: &str = "Usage terms: commercial use is allowed.";

/// What `rights` and `terms` say, the limits first. Nothing, if commercial use
/// is allowed without exceptions.
fn said(rights: Option<OutputRights>, terms: Option<&UsageTerms>) -> Vec<Term> {
    let barred = |by: &str| Term::Limit {
        brief: NO_COMMERCIAL_USE,
        full: by.to_owned(),
    };
    let by_provider = match terms {
        Some(UsageTerms::Commercial) => None,
        Some(UsageTerms::Restricted { note }) => Some(Term::Limit {
            brief: "Restricted use",
            full: excerpt(note, FULL),
        }),
        Some(UsageTerms::NonCommercial) => Some(barred("its Provider's terms allow none")),
        None => Some(Term::Unchecked("its Provider's terms allow")),
    };
    let by_licence = match rights {
        Some(OutputRights::Commercial) => None,
        Some(OutputRights::NonCommercial) => Some(barred("its Model's licence allows none")),
        None => Some(Term::Unchecked("its Model's licence allows")),
    };
    let (mut limits, unchecked): (Vec<_>, Vec<_>) = [by_provider, by_licence]
        .into_iter()
        .flatten()
        .partition(|term| matches!(term, Term::Limit { .. }));
    limits.extend(unchecked);
    limits
}

/// What may be done with what `endpoint` makes.
pub(super) fn of_endpoint(ui: &mut Ui, endpoint: &EndpointDescriptor) {
    let said = said(endpoint.output_rights, endpoint.usage_terms.as_ref());
    if said.is_empty() {
        ui.label(ALLOWED);
    }
    for term in said {
        match term {
            Term::Limit { brief, full } => {
                let text = format!("{brief}: {}", ended(&full));
                ui.colored_label(legible::warning(ui.visuals()), text)
            }
            Term::Unchecked(what) => {
                ui.label(format!("Usage terms: nobody has checked what {what}."))
            }
        };
    }
}

/// What may be done with `take`, by everything it was made with. The limits
/// name their Endpoints, and are told in full once they are opened.
pub(super) fn of_take(ui: &mut Ui, take: &Take) {
    if take.endpoints.is_empty() {
        return;
    }
    let groups = by_term(&take.endpoints);
    if groups.is_empty() {
        aside(ui, ALLOWED);
    }
    for (index, (term, endpoints)) in groups.into_iter().enumerate() {
        let names: Vec<&str> = endpoints.iter().map(|id| &*id.0).collect();
        let names = excerpt(&names.join(", "), BRIEF);
        match term {
            Term::Limit { brief, full } => {
                let heading = RichText::new(format!("{brief}: {names}"));
                let heading = heading.color(legible::warning(ui.visuals())).small();
                egui::CollapsingHeader::new(heading)
                    .id_salt(("terms", take.id, index))
                    .show(ui, |ui| aside(ui, sentence(&full)));
            }
            Term::Unchecked(what) => {
                let text = format!("Usage terms: nobody has checked what {what}: {names}");
                aside(ui, text);
            }
        }
    }
}

/// Each thing there is to know of `endpoints` once, the limits first, with
/// those it is true of.
fn by_term(endpoints: &[TakeEndpoint]) -> Vec<(Term, Vec<&EndpointId>)> {
    let mut groups: Vec<(Term, Vec<&EndpointId>)> = Vec::new();
    for made_with in endpoints {
        let id = &made_with.endpoint;
        for term in said(made_with.output_rights, made_with.usage_terms.as_ref()) {
            match groups.iter_mut().find(|(known, _)| *known == term) {
                Some((_, of)) if of.contains(&id) => {}
                Some((_, of)) => of.push(id),
                None => groups.push((term, vec![id])),
            }
        }
    }
    groups.sort_by_key(|(term, _)| matches!(term, Term::Unchecked(_)));
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_core::NodeId;

    fn restricted(note: &str) -> Option<UsageTerms> {
        let note = note.to_owned();
        Some(UsageTerms::Restricted { note })
    }

    #[test]
    fn a_note_is_plain_text_of_a_bounded_length() {
        let note = format!("Not for\nfilm \u{202E}<b>at all</b> {}", "x".repeat(5_000));
        let terms = restricted(&note);

        let said = said(Some(OutputRights::Commercial), terms.as_ref());

        let [Term::Limit { brief, full }] = &said[..] else {
            panic!("expected one limit, got {said:?}");
        };
        assert_eq!(*brief, "Restricted use");
        assert!(full.starts_with("Not for film <b>at all</b> xxx"), "{full}");
        assert_eq!(full.chars().count(), FULL + 1, "and an ellipsis");
    }

    #[test]
    fn only_what_both_the_licence_and_the_terms_allow_is_said_to_be_allowed() {
        let (yes, no) = (OutputRights::Commercial, OutputRights::NonCommercial);
        let (allow, bar) = (UsageTerms::Commercial, UsageTerms::NonCommercial);

        assert_eq!(said(Some(yes), Some(&allow)), []);
        for (rights, terms, limits, unchecked) in [
            (Some(no), Some(&allow), 1, 0),
            (Some(yes), Some(&bar), 1, 0),
            (Some(no), Some(&bar), 2, 0),
            (Some(no), None, 1, 1),
            (None, Some(&allow), 0, 1),
            (None, None, 0, 2),
        ] {
            let said = said(rights, terms);
            let is_limit = |term: &Term| matches!(term, Term::Limit { .. });
            assert!(said[..limits].iter().all(is_limit), "{said:?}");
            assert_eq!(said.len(), limits + unchecked, "{said:?}");
        }
    }

    #[test]
    fn the_same_terms_are_told_once_for_all_that_have_them() {
        let made_with = |node, endpoint: &str, terms| TakeEndpoint {
            node: NodeId(node),
            endpoint: EndpointId(endpoint.to_owned()),
            output_rights: Some(OutputRights::Commercial),
            usage_terms: terms,
        };
        let endpoints = [
            made_with(1, "fal/unknown", None),
            made_with(2, "elevenlabs/speech", restricted("Paid plans")),
            made_with(3, "elevenlabs/speech", restricted("Paid plans")),
            made_with(4, "elevenlabs/sound", restricted("Paid plans")),
            made_with(5, "fal/lip-sync", Some(UsageTerms::Commercial)),
        ];

        let groups = by_term(&endpoints);

        let ids: Vec<Vec<&str>> = groups
            .iter()
            .map(|(_, of)| of.iter().map(|id| &*id.0).collect())
            .collect();
        assert_eq!(
            ids,
            [
                vec!["elevenlabs/speech", "elevenlabs/sound"],
                vec!["fal/unknown"]
            ]
        );
    }
}

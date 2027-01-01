//! What may be done with what an Endpoint makes, by its Model's licence and by
//! its Provider's terms: before a Run as they are now, and for a Take as they
//! were when it was made. What limits it says so in its first words, not only
//! by its colour.

use egui::{AsIdSalt, CollapsingHeader, RichText, TextWrapMode, Ui};
use studio_core::{
    EndpointDescriptor, EndpointId, MadeWith, OutputRights, Project, Take, UsageTerms,
};

use crate::legible::{self, aside};
use crate::outside::{BRIEF, excerpt};
use crate::words::sentence;

/// How much of a Provider's note is shown, in characters. It is more than any
/// Endpoint of ours has.
const NOTE: usize = 600;

const ALLOWED: &str = "Usage terms: commercial use is allowed.";

/// One thing that somebody who uses the output should know.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Term {
    /// It limits what the output may be used for: in two or three words, and
    /// in full.
    Limit { brief: &'static str, full: String },
    /// Nobody has checked what this allows.
    Unchecked(&'static str),
    /// It was made before this was kept.
    Unrecorded,
}

impl Term {
    fn is_limit(&self) -> bool {
        matches!(self, Term::Limit { .. })
    }

    /// All of it in a sentence, after what it is about.
    fn text(&self) -> String {
        match self {
            Term::Limit { brief, full } => format!("{brief}: {}", sentence(full)),
            Term::Unchecked(whose) => {
                format!("Usage terms: nobody has checked what {whose} allow.")
            }
            Term::Unrecorded => {
                "Usage terms: not recorded, as it was made before they were kept.".to_owned()
            }
        }
    }
}

/// What `rights` and `terms` come to, the limits first. Nothing, if commercial
/// use is allowed without exceptions.
fn terms_of(rights: Option<OutputRights>, terms: Option<&UsageTerms>) -> Vec<Term> {
    let bars = |by: &str| Term::Limit {
        brief: "No commercial use",
        full: format!("{by} allow none"),
    };
    let (provider, licence) = ("its Provider's terms", "its Model's licence terms");
    let by_provider = match terms {
        Some(UsageTerms::Commercial) => None,
        Some(UsageTerms::Restricted { note }) => Some(Term::Limit {
            brief: "Restricted use",
            full: match excerpt(note, NOTE) {
                silent if silent.is_empty() => format!("{provider} say how"),
                note => note,
            },
        }),
        Some(UsageTerms::NonCommercial) => Some(bars(provider)),
        None => Some(Term::Unchecked(provider)),
    };
    let by_licence = match rights {
        Some(OutputRights::Commercial) => None,
        Some(OutputRights::NonCommercial) => Some(bars(licence)),
        None => Some(Term::Unchecked(licence)),
    };
    let both = [by_provider, by_licence].into_iter().flatten();
    let (mut limits, others): (Vec<_>, Vec<_>) = both.partition(Term::is_limit);
    limits.extend(others);
    limits
}

/// What may be done with what `endpoint` makes.
pub(crate) fn of_endpoint(ui: &mut Ui, endpoint: &EndpointDescriptor) {
    let terms = terms_of(endpoint.output_rights, endpoint.usage_terms.as_ref());
    if terms.is_empty() {
        ui.label(ALLOWED);
    }
    for term in terms {
        match term.is_limit() {
            true => ui.colored_label(legible::warning(ui.visuals()), term.text()),
            false => ui.label(term.text()),
        };
    }
}

/// What may be done with `take`, by everything it was made with.
pub(crate) fn of_take(ui: &mut Ui, project: &Project, take: &Take) {
    let assets = (take.outputs.iter()).filter_map(|output| project.asset(output.asset).ok());
    let made_with: Vec<&MadeWith> = assets.flat_map(|asset| &asset.made_with).collect();
    if !made_with.is_empty() {
        briefly(ui, take.id, &made_with);
    }
}

/// What may be done with what comes of `all` together. The limits name their
/// Endpoints, and are told in full once they are opened.
pub(crate) fn briefly(ui: &mut Ui, salt: impl AsIdSalt + Copy, all: &[&MadeWith]) {
    let groups = by_term(all);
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
                CollapsingHeader::new(heading)
                    .id_salt(("terms", salt, index))
                    .wrap_mode(TextWrapMode::Wrap)
                    .show(ui, |ui| aside(ui, sentence(&full)));
            }
            Term::Unchecked(_) => {
                aside(ui, format!("{} It is about {names}.", term.text()));
            }
            Term::Unrecorded => {
                aside(ui, term.text());
            }
        }
    }
}

/// Each thing there is to know of `all` once, the limits first, with the
/// Endpoints it is true of.
fn by_term<'a>(all: &[&'a MadeWith]) -> Vec<(Term, Vec<&'a EndpointId>)> {
    let mut groups: Vec<(Term, Vec<&EndpointId>)> = Vec::new();
    for made_with in all {
        let (terms, endpoint) = match made_with {
            MadeWith::Endpoint {
                endpoint,
                output_rights,
                usage_terms,
            } => (
                terms_of(*output_rights, usage_terms.as_ref()),
                Some(endpoint),
            ),
            MadeWith::Unrecorded => (vec![Term::Unrecorded], None),
        };
        for term in terms {
            let of = match groups.iter().position(|(known, _)| *known == term) {
                Some(at) => &mut groups[at].1,
                None => &mut groups.push_mut((term, Vec::new())).1,
            };
            of.extend(endpoint.filter(|id| !of.contains(id)));
        }
    }
    groups.sort_by_key(|(term, _)| !term.is_limit());
    groups
}

#[cfg(test)]
mod tests {
    use studio_core::{
        Asset, AssetId, AudioSpec, BlobHash, CacheKey, MediaSpec, NodeId, Rational, Revision,
        TakeId, TakeOutput,
    };

    use super::*;
    use crate::jobs::tests::project;
    use crate::legible::tests::assert_legible_everywhere;

    fn restricted(note: &str) -> Option<UsageTerms> {
        let note = note.to_owned();
        Some(UsageTerms::Restricted { note })
    }

    #[test]
    fn every_text_is_legible() {
        let mut project = project();
        let asset = AssetId(1);
        project.assets = vec![Asset {
            correction: Default::default(),
            id: asset,
            name: "Take 1".to_owned(),
            blob: BlobHash::of(b"a sound"),
            spec: MediaSpec::Audio(AudioSpec {
                duration: Rational::whole(1),
                sample_rate: 48_000,
                channels: 2,
                codec: "flac".to_owned(),
            }),
            user_media: false,
            made_with: Vec::new(),
        }];
        let take = Take {
            id: TakeId(1),
            compiled_at: Revision(1),
            outputs: vec![TakeOutput {
                node: NodeId(1),
                key: CacheKey(BlobHash::of(b"a Node")),
                asset,
                words: None,
            }],
            fallbacks: Vec::new(),
            characters: Vec::new(),
        };
        let (allowed, limited) = (Some(UsageTerms::Commercial), restricted("Paid plans"));
        for terms in [None, allowed, limited] {
            let endpoint = EndpointDescriptor {
                output_rights: Some(OutputRights::Commercial),
                usage_terms: terms.clone(),
                ..EndpointDescriptor::new("fal/speech", "fal", "speech", "1", &[])
            };
            let made = made_with("fal/speech", terms);
            for made_with in [made, MadeWith::Unrecorded] {
                project.assets[0].made_with = vec![made_with];
                assert_legible_everywhere(|ui| {
                    of_endpoint(ui, &endpoint);
                    of_take(ui, &project, &take);
                });
            }
        }
    }

    #[test]
    fn a_note_is_plain_text_of_a_bounded_length() {
        let note = format!("Not for\nfilm \u{202E}<b>at all</b> {}", "x".repeat(5_000));
        let yes = Some(OutputRights::Commercial);

        let terms = terms_of(yes, restricted(&note).as_ref());

        let [Term::Limit { brief, full }] = &terms[..] else {
            panic!("expected one limit, got {terms:?}");
        };
        assert_eq!(*brief, "Restricted use");
        assert!(full.starts_with("Not for film <b>at all</b> xxx"), "{full}");
        assert_eq!(full.chars().count(), NOTE + 1, "and an ellipsis");
        assert!(terms[0].text().ends_with("x…"), "{}", terms[0].text());
        let [silent] = &terms_of(yes, restricted(" ").as_ref())[..] else {
            panic!("expected one limit");
        };
        assert_eq!(
            silent.text(),
            "Restricted use: Its Provider's terms say how."
        );
    }

    #[test]
    fn only_what_both_the_licence_and_the_terms_allow_has_nothing_to_tell() {
        let (yes, no) = (OutputRights::Commercial, OutputRights::NonCommercial);
        let (allow, bar) = (UsageTerms::Commercial, UsageTerms::NonCommercial);

        assert_eq!(terms_of(Some(yes), Some(&allow)), []);
        for (rights, terms, limits, unchecked) in [
            (Some(no), Some(&allow), 1, 0),
            (Some(yes), Some(&bar), 1, 0),
            (Some(no), Some(&bar), 2, 0),
            (Some(no), None, 1, 1),
            (None, Some(&allow), 0, 1),
            (None, None, 0, 2),
        ] {
            let terms = terms_of(rights, terms);
            assert!(terms[..limits].iter().all(Term::is_limit), "{terms:?}");
            assert_eq!(terms.len(), limits + unchecked, "{terms:?}");
        }
    }

    fn made_with(endpoint: &str, usage_terms: Option<UsageTerms>) -> MadeWith {
        MadeWith::Endpoint {
            endpoint: EndpointId(endpoint.to_owned()),
            output_rights: Some(OutputRights::Commercial),
            usage_terms,
        }
    }

    #[test]
    fn the_same_terms_are_told_once_for_all_that_have_them() {
        let all = [
            MadeWith::Unrecorded,
            made_with("fal/unknown", None),
            made_with("elevenlabs/speech", restricted("Paid plans")),
            made_with("elevenlabs/speech", restricted("Paid plans")),
            made_with("elevenlabs/sound", restricted("Paid plans")),
            made_with("fal/lip-sync", Some(UsageTerms::Commercial)),
        ];

        let groups = by_term(&all.iter().collect::<Vec<_>>());

        let ids: Vec<Vec<&str>> = groups
            .iter()
            .map(|(_, of)| of.iter().map(|id| &*id.0).collect())
            .collect();
        let limited = vec!["elevenlabs/speech", "elevenlabs/sound"];
        assert_eq!(ids, [limited, vec![], vec!["fal/unknown"]]);
    }
}

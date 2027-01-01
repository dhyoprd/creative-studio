//! Ticket #166: what a Take was made with, and what that allowed then, stays
//! with its media: over other terms since, out of the cache, and into whatever
//! is made from it.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use common::TestRoot;
use common::edited::edited;
use common::shot::{outcomes, until_finished};
use studio_core::api::{Event, NodeOutcome};
use studio_core::{
    Asset, EndpointId, MadeWith, NodeId, OutputRights, ParamValue, ProjectId, ProviderRegistry,
    Services, ShotId, UsageTerms,
};
use studio_ml::test_provider::{ENDPOINT, IMAGE_TO_VIDEO_ENDPOINT, TEXT_TO_IMAGE_ENDPOINT};

/// Has the test Provider allow of each of its Endpoints what `terms` say, and
/// commercial use of the others.
fn allowing(terms: &[(&str, UsageTerms)], services: &mut Services) {
    let terms: BTreeMap<String, UsageTerms> = terms
        .iter()
        .map(|(endpoint, terms)| ((*endpoint).to_owned(), terms.clone()))
        .collect();
    let provider = services.providers.providers()[0].clone();
    let provider = edited(provider, move |endpoints| {
        for endpoint in endpoints {
            if let Some(terms) = terms.get(&endpoint.id.0) {
                endpoint.usage_terms = Some(terms.clone());
            }
        }
    });
    services.providers = Arc::new(ProviderRegistry::new(vec![provider]));
}

fn not_for_film() -> UsageTerms {
    UsageTerms::Restricted {
        note: "Not for film".to_owned(),
    }
}

fn made_with(endpoint: &str, usage_terms: UsageTerms) -> MadeWith {
    MadeWith::Endpoint {
        endpoint: EndpointId(endpoint.to_owned()),
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(usage_terms),
    }
}

/// A new Shot that puts out what a Node of `node_type` makes of a prompt, and
/// that Node.
fn shot(root: &TestRoot, project: ProjectId, name: &str, node_type: &str) -> (ShotId, NodeId) {
    let shot = root.create_shot(project, None, name).unwrap();
    let made = puts_out(root, project, shot, node_type, "A lighthouse");
    (shot, made)
}

/// Has `shot` put out what a Node of `node_type` makes of `prompt`
/// too.
fn puts_out(
    root: &TestRoot,
    project: ProjectId,
    shot: ShotId,
    node_type: &str,
    prompt: &str,
) -> NodeId {
    let text = ParamValue::Text(prompt.to_owned());
    let prompt = root.add_node(project, shot, "prompt", [("text", text)]);
    let made = root.add_node(project, shot, node_type, []);
    root.connect(project, shot, (prompt, "text"), (made, "prompt"));
    root.set_output(project, shot, made);
    made
}

/// Runs `shot`, and returns how it went with the newest Asset there is then.
fn run(root: &TestRoot, project: ProjectId, shot: ShotId) -> (Vec<Event>, Asset) {
    let events = root.engine.subscribe();
    let run = root.run(project, shot, None).unwrap();
    let events = until_finished(&events, run);
    let made = root.snapshot(project).project.assets.pop().unwrap();
    (events, made)
}

#[test]
fn a_cached_result_keeps_the_terms_it_was_made_under() {
    let restricted = [(ENDPOINT, not_for_film())];
    let root = TestRoot::with_services(|services| allowing(&restricted, services));
    let (project, bundle, _) = root.create("Pilot", "");
    let (shot, video) = shot(&root, project, "Lighthouse", "text_to_video");
    let (_, before) = run(&root, project, shot);
    let limited = [made_with(ENDPOINT, not_for_film())];
    assert_eq!(before.made_with, limited);

    // The next release knows of other terms.
    let dirs = root.stop();
    let root = TestRoot::with_services_in(dirs, |_| {}, |services| allowing(&[], services));
    let (project, _) = root.open(&bundle).unwrap();
    let other = puts_out(&root, project, shot, "text_to_video", "A harbour");
    let (events, _) = run(&root, project, shot);

    let how = outcomes(&events);
    assert_eq!(
        (&how[&video], &how[&other]),
        (&NodeOutcome::DiskHit, &NodeOutcome::Executed)
    );
    let kept = root.snapshot(project).project;
    let take = &kept.storyboard.unplaced[0].takes[1];
    let of = |node| {
        let output = take.outputs.iter().find(|output| output.node == node);
        kept.asset(output.unwrap().asset).unwrap().made_with.clone()
    };
    assert_eq!(of(video), limited, "nothing was made anew");
    assert_eq!(of(other), [made_with(ENDPOINT, UsageTerms::Commercial)]);
}

#[test]
fn what_is_made_from_a_take_is_under_the_terms_of_both() {
    let restricted = [(TEXT_TO_IMAGE_ENDPOINT, not_for_film())];
    let root = TestRoot::with_services(|services| allowing(&restricted, services));
    let (project, _, _) = root.create("Pilot", "");
    let (still, _) = shot(&root, project, "Still", "text_to_image");
    let (_, picture) = run(&root, project, still);
    assert_eq!(
        picture.made_with,
        [made_with(TEXT_TO_IMAGE_ENDPOINT, not_for_film())]
    );

    let (moving, video) = shot(&root, project, "Moving", "image_to_video");
    let asset = [("asset", ParamValue::Asset(picture.id))];
    let source = root.add_node(project, moving, "asset_source", asset);
    root.connect(project, moving, (source, "media"), (video, "first_image"));
    let (_, film) = run(&root, project, moving);
    let both = [
        made_with(IMAGE_TO_VIDEO_ENDPOINT, UsageTerms::Commercial),
        made_with(TEXT_TO_IMAGE_ENDPOINT, not_for_film()),
    ];
    for expected in &both {
        assert!(film.made_with.contains(expected), "{film:?}");
    }
    assert_eq!(film.made_with.len(), 2, "{film:?}");

    // No Job has a part in this one.
    let cut = root.create_shot(project, None, "As it is").unwrap();
    let asset = [("asset", ParamValue::Asset(film.id))];
    let source = root.add_node(project, cut, "asset_source", asset);
    root.set_output(project, cut, source);
    let (_, as_it_is) = run(&root, project, cut);
    assert_ne!(as_it_is.id, film.id);
    assert_eq!(as_it_is.made_with, film.made_with);
}

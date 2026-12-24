//! Ticket #76, API side: the Endpoint query, as one walk written against a
//! [`Studio`] and run in process and over JSON-RPC against the real
//! `studio-app --headless`.

mod common;

use common::TestRoot;
use common::headless::Headless;
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Reply, Request};
use studio_core::{Capability, Revision};
use studio_ml::test_provider::PROVIDER;

fn walk(studio: &mut dyn Studio) {
    for (capability, id) in [
        (Capability::TextToVideo, "test/text-to-video"),
        (Capability::TextToImage, "test/text-to-image"),
        (Capability::ImageToVideo, "test/image-to-video"),
    ] {
        let reply = studio
            .request(Request::new(Command::ListEndpoints {
                capability,
                project: None,
            }))
            .unwrap_or_else(|error| panic!("refused: {error}"));
        let Reply::Endpoints {
            endpoints,
            rejected: None,
            weights,
        } = reply
        else {
            panic!("expected Endpoints, got {reply:?}");
        };

        let served: Vec<_> = endpoints
            .iter()
            .filter(|endpoint| endpoint.provider.0 == PROVIDER)
            .collect();
        let [endpoint] = served.as_slice() else {
            panic!("the test Provider serves {capability} once: {served:?}");
        };
        let mut weights = weights.iter().map(|weights| &weights.endpoint);
        let ours = weights.find(|id| **id == endpoint.id);
        assert_eq!(ours, None, "the test Provider needs none");
        assert_eq!(endpoint.id.0, id);
        assert!(endpoint.offers(capability));
        assert!(endpoint.local);
        assert!(endpoint.est_cost_usd > 0.0);
    }

    let stills = studio.request(Request::new(Command::ListEndpoints {
        capability: Capability::TextToImage,
        project: None,
    }));
    let Ok(Reply::Endpoints { endpoints, .. }) = stills else {
        panic!("expected Endpoints, got {stills:?}");
    };
    let mut cloud = endpoints.iter().filter(|e| e.provider.0 == studio_ml::FAL);
    let fal = cloud.next().expect("a text-to-image Endpoint on fal");
    assert!(!fal.local && fal.price.is_some(), "{fal:?}");

    let refused = studio.request(
        Request::new(Command::ListEndpoints {
            capability: Capability::TextToVideo,
            project: None,
        })
        .expecting(Revision(1)),
    );
    assert!(refused.is_err(), "it is about no project, so no revision");
}

#[test]
fn endpoints_are_listed_in_process() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);

    walk(&mut studio);
}

#[test]
fn endpoints_are_listed_over_json_rpc() {
    let engine = Headless::start();
    let mut client = engine.client();

    walk(&mut client);
}

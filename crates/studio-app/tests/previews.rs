//! Ticket #79: a Run previews the first Frame of each per-frame Node
//! (ADR-0018), through the in-process Command/Event API of the test
//! composition root. The event carries a frame-stream handle, never pixels.

mod common;

use common::TestRoot;
use common::shot::{Shot, outcomes};
use studio_core::Rational;
use studio_core::api::Event;

#[test]
fn a_run_previews_the_first_frame_of_a_per_frame_node_before_it_finishes() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let tint = root.add_node(shot.project, shot.shot, "test_tint", []);
    root.connect(
        shot.project,
        shot.shot,
        (shot.video, "video"),
        (tint, "frames"),
    );

    let (run, events) = shot.run_to_end();

    let previews: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(at, event)| match event {
            Event::Preview {
                project,
                run: r,
                node,
                pts,
                ..
            } => Some((at, *project, *r, *node, *pts)),
            _ => None,
        })
        .collect();
    assert_eq!(previews.len(), 1, "one Preview, of the first Frame only");
    let (at, project, previewed_run, node, pts) = previews[0];
    assert_eq!((project, previewed_run, node), (shot.project, run, tint));
    assert_eq!(pts, Rational::ZERO);
    let finished = events
        .iter()
        .position(|event| matches!(event, Event::NodeFinished { node, .. } if *node == tint))
        .expect("the tint finished");
    assert!(at < finished, "the Preview comes while the Node runs");
    assert!(outcomes(&events).contains_key(&tint));
}

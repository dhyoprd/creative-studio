//! Ticket #49: the content-addressed cache (ADR-0006) through the in-process
//! Command/Event API of the test composition root: a Run reuses what was
//! already made, so the same inputs are never paid for twice.

mod common;

use std::collections::BTreeMap;
use std::path::Path;

use common::shot::{Shot, yielded};
use common::{TestRoot, blob, files_under};
use studio_core::api::{Command, Event, Mutation, NodeOutcome};
use studio_core::{Error, NodeId, ProjectId, ShotId, TakeId};

const EXECUTED: NodeOutcome = NodeOutcome::Executed;
const MEMORY_HIT: NodeOutcome = NodeOutcome::MemoryHit;
const DISK_HIT: NodeOutcome = NodeOutcome::DiskHit;

/// How each Node of a Run finished.
fn outcomes(events: &[Event]) -> BTreeMap<NodeId, NodeOutcome> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::NodeFinished { node, outcome, .. } => Some((*node, outcome.clone())),
            _ => None,
        })
        .collect()
}

/// The Nodes a Run submitted a Job for.
fn submitted(events: &[Event]) -> Vec<NodeId> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::JobSubmitted { node, .. } => Some(*node),
            _ => None,
        })
        .collect()
}

/// Each Take's id, oldest first, and the selected one.
fn take_ids(shot: &Shot<'_>) -> (Vec<TakeId>, Option<TakeId>) {
    let (takes, selected) = shot.takes();
    (takes.iter().map(|t| t.id).collect(), selected)
}

/// The bytes of each Asset of `take`, read from the bundle at `bundle`.
fn take_bytes(root: &TestRoot, project: ProjectId, bundle: &Path, shot: &Shot<'_>) -> Vec<Vec<u8>> {
    let (takes, selected) = shot.takes();
    let take = takes.iter().find(|t| Some(t.id) == selected).unwrap();
    let assets = root.snapshot(project).project.assets;
    take.outputs
        .iter()
        .map(|output| {
            let asset = assets.iter().find(|a| a.id == output.asset).unwrap();
            std::fs::read(blob(bundle, &asset.blob.to_hex())).unwrap()
        })
        .collect()
}

#[test]
fn re_running_an_unchanged_graph_hits_the_cache_on_every_node_and_keeps_the_take() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let (_, first) = shot.run_to_end();
    assert_eq!(
        outcomes(&first),
        BTreeMap::from([(shot.prompt, EXECUTED), (shot.video, EXECUTED)])
    );
    let take = yielded(&first);
    let before = root.snapshot(shot.project).revision;

    let (_, again) = shot.run_to_end();

    assert_eq!(
        outcomes(&again),
        BTreeMap::from([(shot.prompt, MEMORY_HIT), (shot.video, DISK_HIT)])
    );
    assert_eq!(submitted(&again), []);
    assert_eq!(yielded(&again), take);
    assert_eq!(take_ids(&shot), (vec![take], Some(take)));
    assert_eq!(root.snapshot(shot.project).revision, before);
}

#[test]
fn undoing_a_param_change_hits_the_cache_again_and_reselects_its_take() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let first = yielded(&shot.run_to_end().1);
    shot.set_text(shot.prompt, "A lighthouse at dawn");
    let second = yielded(&shot.run_to_end().1);
    root.undo(shot.project).unwrap();

    let (_, events) = shot.run_to_end();

    assert_eq!(
        outcomes(&events),
        BTreeMap::from([(shot.prompt, MEMORY_HIT), (shot.video, DISK_HIT)])
    );
    assert_eq!(submitted(&events), []);
    assert_eq!(yielded(&events), first);
    assert_eq!(take_ids(&shot), (vec![first, second], Some(first)));
    let reselected: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Changed { what, .. } => Some(Ok(*what)),
            Event::TakeSelected { take, .. } => Some(Err(*take)),
            _ => None,
        })
        .collect();
    assert_eq!(reselected, [Ok(Mutation::SelectTake), Err(Some(first))]);
}

#[test]
fn changing_a_param_invalidates_exactly_that_node_and_its_descendants() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let (other_prompt, other_video) = shot.add_branch("A harbour at night");
    shot.run_to_end();
    shot.set_text(shot.prompt, "A lighthouse at dawn");

    let (_, events) = shot.run_to_end();

    assert_eq!(
        outcomes(&events),
        BTreeMap::from([
            (shot.prompt, EXECUTED),
            (shot.video, EXECUTED),
            (other_prompt, MEMORY_HIT),
            (other_video, DISK_HIT),
        ])
    );
    assert_eq!(submitted(&events), [shot.video]);
}

/// The seed of Node `node` of the Shot's graph.
fn seed(shot: &Shot<'_>, node: NodeId) -> u64 {
    let storyboard = shot.root.storyboard(shot.project);
    let graph = &storyboard
        .unplaced
        .iter()
        .find(|s| s.id == shot.shot)
        .unwrap()
        .graph;
    graph.node(node).unwrap().seed
}

fn reroll(shot: &Shot<'_>, node: NodeId) -> Result<(), Error> {
    shot.root
        .apply(Command::Reroll {
            project: shot.project,
            shot: shot.shot,
            node,
        })
        .map(|_| ())
}

#[test]
fn re_rolling_gets_a_new_job_and_take_and_is_undoable() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let first = yielded(&shot.run_to_end().1);
    let original = seed(&shot, shot.video);

    reroll(&shot, shot.video).unwrap();
    let rolled = seed(&shot, shot.video);
    assert_ne!(rolled, original);

    let (_, events) = shot.run_to_end();
    assert_eq!(submitted(&events), [shot.video]);
    let second = yielded(&events);
    assert_ne!(second, first);
    assert_eq!(take_ids(&shot), (vec![first, second], Some(second)));

    root.undo(shot.project).unwrap();
    assert_eq!(seed(&shot, shot.video), original);
    let (_, events) = shot.run_to_end();
    assert_eq!(submitted(&events), []);
    assert_eq!(yielded(&events), first);

    root.redo(shot.project).unwrap();
    assert_eq!(seed(&shot, shot.video), rolled);
    let (_, events) = shot.run_to_end();
    assert_eq!(submitted(&events), []);
    assert_eq!(yielded(&events), second);
}

#[test]
fn re_rolling_again_after_an_undo_still_gets_a_new_result() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    shot.run_to_end();
    reroll(&shot, shot.video).unwrap();
    let rolled = seed(&shot, shot.video);
    shot.run_to_end();
    root.undo(shot.project).unwrap();

    reroll(&shot, shot.video).unwrap();

    assert_ne!(seed(&shot, shot.video), rolled);
    assert_eq!(submitted(&shot.run_to_end().1), [shot.video]);
}

#[test]
fn re_rolling_a_node_that_does_not_exist_is_refused() {
    let root = TestRoot::new();
    let shot = Shot::new(&root);
    let missing = NodeId(99);
    let before = root.snapshot(shot.project).revision;

    let refused = reroll(&shot, missing);

    assert_eq!(refused, Err(Error::NodeNotFound { node: missing }));
    assert_eq!(root.snapshot(shot.project).revision, before);
}

#[test]
fn after_closing_and_reopening_the_bundle_expensive_nodes_hit_the_disk_cache() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "");
    let (nodes, take) = {
        let shot = Shot::in_project(&root, project);
        let take = yielded(&shot.run_to_end().1);
        ((shot.shot, shot.prompt, shot.video), take)
    };
    let expected = BTreeMap::from([(nodes.1, EXECUTED), (nodes.2, DISK_HIT)]);

    root.apply_session(Command::CloseProject { project });
    let events = run_reopened(&root, &bundle, nodes);
    assert_eq!(outcomes(&events), expected, "after closing the project");
    assert_eq!(yielded(&events), take);

    let root = root.restart();
    let events = run_reopened(&root, &bundle, nodes);
    assert_eq!(outcomes(&events), expected, "after an engine restart");
    assert_eq!(submitted(&events), []);
    assert_eq!(yielded(&events), take);
}

/// Opens the bundle and Runs its Shot of the given Shot, prompt and video
/// Node ids.
fn run_reopened(
    root: &TestRoot,
    bundle: &Path,
    (shot, prompt, video): (ShotId, NodeId, NodeId),
) -> Vec<Event> {
    let (project, _) = root.open(bundle).unwrap();
    let shot = Shot {
        root,
        project,
        shot,
        prompt,
        video,
    };
    shot.run_to_end().1
}

#[test]
fn a_disk_hit_in_another_project_re_ingests_the_blob_into_it() {
    let root = TestRoot::new();
    let (pilot, pilot_bundle, _) = root.create("Pilot", "");
    let original = Shot::in_project(&root, pilot);
    original.run_to_end();
    let (sequel, sequel_bundle, _) = root.create("Sequel", "");
    let shot = Shot::in_project(&root, sequel);

    let (_, events) = shot.run_to_end();

    assert_eq!(
        outcomes(&events),
        BTreeMap::from([(shot.prompt, EXECUTED), (shot.video, DISK_HIT)])
    );
    assert_eq!(submitted(&events), []);
    yielded(&events);
    let bytes = take_bytes(&root, sequel, &sequel_bundle, &shot);
    assert_eq!(bytes, take_bytes(&root, pilot, &pilot_bundle, &original));
    // The sequel now holds the bytes itself, whatever happens to the cache.
    std::fs::remove_dir_all(root.cache_dir()).unwrap();
    let root = root.restart();
    let (sequel, _) = root.open(&sequel_bundle).unwrap();
    assert_eq!(root.snapshot(sequel).project.assets.len(), 1);
}

#[test]
fn deleting_the_cache_directory_breaks_no_project_and_the_next_run_executes_again() {
    let root = TestRoot::new();
    let (project, bundle, _) = root.create("Pilot", "");
    let shot = Shot::in_project(&root, project);
    let take = yielded(&shot.run_to_end().1);

    std::fs::remove_dir_all(root.cache_dir()).unwrap();

    let (_, events) = shot.run_to_end();
    assert_eq!(
        outcomes(&events),
        BTreeMap::from([(shot.prompt, MEMORY_HIT), (shot.video, EXECUTED)])
    );
    assert_eq!(submitted(&events), [shot.video]);
    // The test Provider renders the same bytes again, so it is the same Take.
    assert_eq!(yielded(&events), take);
    let (_, events) = shot.run_to_end();
    assert_eq!(submitted(&events), []);
    root.apply_session(Command::CloseProject { project });
    root.open(&bundle).unwrap();
}

#[test]
fn damaged_cached_bytes_are_never_ingested() {
    let root = TestRoot::new();
    let original = Shot::new(&root);
    original.run_to_end();
    let cached: Vec<_> = files_under(&root.cache_dir())
        .into_iter()
        .filter(|file| file.extension().is_none())
        .collect();
    assert_eq!(cached.len(), 1, "one cached output: {cached:?}");
    let good = std::fs::read(&cached[0]).unwrap();
    std::fs::write(&cached[0], b"not the bytes its name hashes").unwrap();
    let (sequel, bundle, _) = root.create("Sequel", "");
    let shot = Shot::in_project(&root, sequel);

    let (_, events) = shot.run_to_end();

    assert_eq!(outcomes(&events)[&shot.video], EXECUTED);
    assert_eq!(
        take_bytes(&root, sequel, &bundle, &shot),
        std::slice::from_ref(&good)
    );
    assert_eq!(
        std::fs::read(&cached[0]).unwrap(),
        good,
        "the cache is repaired"
    );
}

#[test]
fn outputs_the_disk_cache_cannot_take_are_not_paid_for_twice_in_the_open_project() {
    let root = TestRoot::new();
    // A file where the disk cache keeps its entries, so none can be written.
    std::fs::write(root.cache_dir().join("nodes"), b"").unwrap();
    let shot = Shot::new(&root);
    let take = yielded(&shot.run_to_end().1);

    let (_, events) = shot.run_to_end();

    assert_eq!(
        outcomes(&events),
        BTreeMap::from([(shot.prompt, MEMORY_HIT), (shot.video, MEMORY_HIT)])
    );
    assert_eq!(submitted(&events), []);
    assert_eq!(yielded(&events), take);
}

#[test]
fn a_cached_result_that_cannot_be_ingested_fails_the_node_rather_than_paying_again() {
    let root = TestRoot::new();
    let (pilot, pilot_bundle, _) = root.create("Pilot", "");
    let original = Shot::in_project(&root, pilot);
    original.run_to_end();
    let cached = root.snapshot(pilot).project.assets[0].blob.to_hex();
    let (sequel, sequel_bundle, _) = root.create("Sequel", "");
    let shot = Shot::in_project(&root, sequel);
    // A file where the sequel's blob needs its folder.
    let folder = blob(&sequel_bundle, &cached);
    std::fs::write(folder.parent().unwrap(), b"").unwrap();
    assert!(blob(&pilot_bundle, &cached).is_file());

    let (_, events) = shot.run_to_end();

    assert_eq!(submitted(&events), []);
    let failed = &outcomes(&events)[&shot.video];
    assert!(
        matches!(failed, NodeOutcome::Failed { reason } if reason.contains("cached result")),
        "{failed:?}"
    );
}

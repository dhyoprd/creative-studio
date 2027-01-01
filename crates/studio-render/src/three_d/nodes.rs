//! Which nodes of a glTF Asset are shown, and where each is.

use std::collections::BTreeSet;

use gltf::Node;
use studio_core::MediaError;

use super::damaged;
use super::document::Document;
use crate::set_view::{Matrix, after};

/// Where each node is, by its index.
pub(super) fn places(document: &Document<'_>) -> Result<Vec<Matrix>, MediaError> {
    let nodes: Vec<Node<'_>> = document.gltf.nodes().collect();
    let mut parents = vec![None; nodes.len()];
    for node in &nodes {
        for child in node.children() {
            if parents[child.index()].replace(node.index()).is_some() {
                let twice = child.index();
                return Err(damaged(format!("node {twice} is inside two others")));
            }
        }
    }
    let own = |node: &Node<'_>| {
        node.transform()
            .matrix()
            .map(|column| column.map(f64::from))
    };
    let mut places = vec![None; nodes.len()];
    let mut next: Vec<usize> = (0..nodes.len()).filter(|i| parents[*i].is_none()).collect();
    while let Some(index) = next.pop() {
        let parent = parents[index].and_then(|parent: usize| places[parent]);
        let place = match parent {
            Some(parent) => after(&parent, &own(&nodes[index])),
            None => own(&nodes[index]),
        };
        places[index] = Some(place);
        next.extend(nodes[index].children().map(|child| child.index()));
    }
    let places: Option<Vec<Matrix>> = places.into_iter().collect();
    places.ok_or_else(|| damaged("its nodes are inside one another in a circle"))
}

/// The nodes that are shown, each once: those of the scene that it opens with,
/// or of its first, or all of them if it has none.
pub(super) fn drawn<'a>(document: &'a Document<'_>) -> Vec<Node<'a>> {
    let gltf = &document.gltf;
    let scene = gltf.default_scene().or_else(|| gltf.scenes().next());
    let Some(scene) = scene else {
        return gltf.nodes().collect();
    };
    let mut seen = BTreeSet::new();
    let mut drawn = Vec::new();
    let mut next: Vec<Node<'a>> = scene.nodes().collect();
    next.reverse();
    while let Some(node) = next.pop() {
        if seen.insert(node.index()) {
            next.extend(node.children());
            drawn.push(node);
        }
    }
    drawn
}

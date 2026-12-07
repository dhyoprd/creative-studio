//! The ADR-0003 policy, checked against synthetic crate graphs.

use tier_gate::{CrateGraph, EdgeKind, Rule, Violation, check};

const ALL: [&str; 13] = [
    "studio-app",
    "studio-ui",
    "studio-agent",
    "studio-3d",
    "studio-audio",
    "studio-editing",
    "studio-vfx",
    "studio-biz",
    "studio-ml",
    "studio-render",
    "studio-media",
    "studio-wasm",
    "studio-core",
];

/// The 13 crates, each depending on `studio-core` (except the kernel itself).
fn baseline() -> CrateGraph {
    let mut graph = CrateGraph::new();
    for name in ALL {
        graph.add_crate(name);
        if name != "studio-core" {
            graph.add_edge(name, "studio-core", EdgeKind::Normal);
        }
    }
    graph
}

#[test]
fn the_adr_tier_table_passes() {
    let mut graph = baseline();
    graph.add_edge("studio-ui", "studio-render", EdgeKind::Normal);
    graph.add_edge("studio-ui", "studio-agent", EdgeKind::Normal);
    graph.add_edge("studio-vfx", "studio-render", EdgeKind::Normal);
    graph.add_edge("studio-3d", "studio-ml", EdgeKind::Normal);
    for name in ALL.iter().filter(|n| **n != "studio-app") {
        graph.add_edge("studio-app", name, EdgeKind::Normal);
    }

    let report = check(&graph);

    assert!(report.is_clean(), "{report}");
}

fn edge(from: &str, to: &str, rule: Rule) -> Violation {
    Violation {
        from: from.to_owned(),
        to: Some(to.to_owned()),
        rule,
    }
}

#[test]
fn a_feature_may_not_depend_on_another_feature() {
    let mut graph = baseline();
    graph.add_edge("studio-vfx", "studio-3d", EdgeKind::Normal);

    let report = check(&graph);

    assert_eq!(
        report.violations(),
        [edge("studio-vfx", "studio-3d", Rule::OutsideTierTable)]
    );
}

#[test]
fn edges_the_tier_table_does_not_list_are_forbidden() {
    let forbidden = [
        ("studio-ml", "studio-media"),
        ("studio-ui", "studio-ml"),
        ("studio-agent", "studio-ml"),
        ("studio-wasm", "studio-render"),
        ("studio-biz", "studio-agent"),
        ("studio-render", "studio-ui"),
    ];
    for (from, to) in forbidden {
        let mut graph = baseline();
        graph.add_edge(from, to, EdgeKind::Normal);

        let report = check(&graph);

        assert_eq!(
            report.violations(),
            [edge(from, to, Rule::OutsideTierTable)],
            "{from} -> {to}"
        );
    }
}

#[test]
fn no_crate_may_depend_on_the_composition_root() {
    let mut graph = baseline();
    graph.add_edge("studio-ui", "studio-app", EdgeKind::Normal);
    graph.add_edge("tier-gate", "studio-app", EdgeKind::Dev);

    let report = check(&graph);

    assert_eq!(
        report.violations(),
        [
            edge("studio-ui", "studio-app", Rule::DependsOnCompositionRoot),
            edge("tier-gate", "studio-app", Rule::DependsOnCompositionRoot),
        ]
    );
}

#[test]
fn the_kernel_may_not_depend_on_any_workspace_crate() {
    let mut graph = baseline();
    graph.add_edge("studio-core", "studio-media", EdgeKind::Dev);
    graph.add_edge("studio-core", "tier-gate", EdgeKind::Build);

    let report = check(&graph);

    assert_eq!(
        report.violations(),
        [
            edge(
                "studio-core",
                "studio-media",
                Rule::KernelDependsOnWorkspace
            ),
            edge("studio-core", "tier-gate", Rule::KernelDependsOnWorkspace),
        ]
    );
}

fn problem(name: &str, rule: Rule) -> Violation {
    Violation {
        from: name.to_owned(),
        to: None,
        rule,
    }
}

#[test]
fn every_studio_crate_must_be_in_the_tier_table() {
    let mut graph = baseline();
    graph.add_edge("studio-extra", "studio-core", EdgeKind::Normal);

    let report = check(&graph);

    assert_eq!(
        report.violations(),
        [problem("studio-extra", Rule::NotInTierTable)]
    );
}

#[test]
fn every_crate_in_the_tier_table_must_exist() {
    let mut graph = CrateGraph::new();
    for name in ALL.iter().filter(|n| **n != "studio-biz") {
        graph.add_crate(name);
    }

    let report = check(&graph);

    assert_eq!(
        report.violations(),
        [problem("studio-biz", Rule::MissingFromWorkspace)]
    );
}

#[test]
fn tooling_crates_outside_the_studio_namespace_are_allowed() {
    let mut graph = baseline();
    graph.add_edge("tier-gate", "studio-core", EdgeKind::Normal);

    assert!(check(&graph).is_clean());
}

fn lines(report: &impl std::fmt::Display) -> Vec<String> {
    report.to_string().lines().map(str::to_owned).collect()
}

#[test]
fn the_report_prints_the_graph_with_forbidden_edges_marked() {
    let mut graph = baseline();
    graph.add_edge("studio-vfx", "studio-3d", EdgeKind::Normal);
    graph.add_edge("studio-vfx", "studio-render", EdgeKind::Dev);
    graph.add_edge("studio-vfx", "studio-render", EdgeKind::Build);

    let printed = lines(&check(&graph));

    let vfx = printed
        .iter()
        .position(|l| l == "studio-vfx (feature)")
        .expect("crate heading");
    assert_eq!(
        printed[vfx + 1..vfx + 4],
        [
            "  -> studio-3d  FORBIDDEN: a feature may depend only on studio-core and the engines",
            "  -> studio-core",
            "  -> studio-render [dev, build]",
        ]
    );
    assert!(printed.contains(&"studio-core (kernel)".to_owned()));
    assert_eq!(printed.last().unwrap(), "tier gate: 1 violation");
}

#[test]
fn the_report_explains_each_rule() {
    let mut graph = baseline();
    graph.add_edge("studio-core", "studio-media", EdgeKind::Dev);
    graph.add_edge("studio-ui", "studio-app", EdgeKind::Normal);
    graph.add_edge("studio-extra", "studio-core", EdgeKind::Normal);

    let printed = lines(&check(&graph));

    for expected in [
        "  -> studio-media [dev]  FORBIDDEN: studio-core may not depend on any workspace crate",
        "  -> studio-app  FORBIDDEN: nothing may depend on the composition root",
        "studio-extra  FORBIDDEN: not in the ADR-0003 tier table",
        "tier gate: 3 violations",
    ] {
        assert!(
            printed.contains(&expected.to_owned()),
            "missing {expected:?} in\n{}",
            printed.join("\n")
        );
    }
}

#[test]
fn a_clean_report_says_so() {
    let printed = lines(&check(&baseline()));

    assert_eq!(printed.last().unwrap(), "tier gate: clean");
}

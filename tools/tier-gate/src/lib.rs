//! Enforces the ADR-0003 crate tier table on the workspace's dependency graph.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// How one workspace crate depends on another. Every kind counts as an edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EdgeKind {
    Normal,
    Dev,
    Build,
}

/// The workspace's crates and the dependencies between them.
#[derive(Debug, Default, Clone)]
pub struct CrateGraph {
    crates: BTreeMap<String, BTreeMap<String, BTreeSet<EdgeKind>>>,
}

impl CrateGraph {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_crate(&mut self, name: &str) {
        self.crates.entry(name.to_owned()).or_default();
    }

    pub fn add_edge(&mut self, from: &str, to: &str, kind: EdgeKind) {
        self.add_crate(to);
        self.crates
            .entry(from.to_owned())
            .or_default()
            .entry(to.to_owned())
            .or_default()
            .insert(kind);
    }
}

/// A tier from the ADR-0003 table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    CompositionRoot,
    Presentation,
    Orchestration,
    Feature,
    Engine,
    PluginHost,
    Kernel,
}

/// The ADR-0003 table: every workspace crate and its tier.
const TIER_TABLE: [(&str, Tier); 13] = [
    ("studio-app", Tier::CompositionRoot),
    ("studio-ui", Tier::Presentation),
    ("studio-agent", Tier::Orchestration),
    ("studio-3d", Tier::Feature),
    ("studio-audio", Tier::Feature),
    ("studio-editing", Tier::Feature),
    ("studio-vfx", Tier::Feature),
    ("studio-biz", Tier::Feature),
    ("studio-ml", Tier::Engine),
    ("studio-render", Tier::Engine),
    ("studio-media", Tier::Engine),
    ("studio-wasm", Tier::PluginHost),
    ("studio-core", Tier::Kernel),
];

fn tier_of(name: &str) -> Option<Tier> {
    TIER_TABLE
        .iter()
        .find(|(crate_name, _)| *crate_name == name)
        .map(|(_, tier)| *tier)
}

impl Tier {
    /// Whether ADR-0003 lets a crate in this tier depend on `to`.
    fn may_depend_on(self, to: &str) -> bool {
        let Some(to_tier) = tier_of(to) else {
            return false;
        };
        match self {
            Tier::CompositionRoot => true,
            Tier::Presentation => matches!(to, "studio-core" | "studio-render" | "studio-agent"),
            Tier::Feature => matches!(to_tier, Tier::Kernel | Tier::Engine),
            Tier::Orchestration | Tier::Engine | Tier::PluginHost => to_tier == Tier::Kernel,
            Tier::Kernel => false,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Tier::CompositionRoot => "composition root",
            Tier::Presentation => "presentation",
            Tier::Orchestration => "orchestration",
            Tier::Feature => "feature",
            Tier::Engine => "engine",
            Tier::PluginHost => "plugin host",
            Tier::Kernel => "kernel",
        }
    }

    /// What ADR-0003 lets this tier depend on, as an explanation.
    fn allowance(self) -> &'static str {
        match self {
            Tier::CompositionRoot => "the composition root may depend on any crate",
            Tier::Presentation => {
                "presentation may depend only on studio-core, studio-render and studio-agent"
            }
            Tier::Orchestration => "orchestration may depend only on studio-core",
            Tier::Feature => "a feature may depend only on studio-core and the engines",
            Tier::Engine => "an engine may depend only on studio-core",
            Tier::PluginHost => "the plugin host may depend only on studio-core",
            Tier::Kernel => "studio-core may not depend on any workspace crate",
        }
    }
}

/// Which ADR-0003 rule a violation breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// Nothing may depend on `studio-app`, the composition root.
    DependsOnCompositionRoot,
    /// `studio-core` may not depend on any workspace crate (ADR-0001).
    KernelDependsOnWorkspace,
    /// The edge is not allowed by the tier table.
    OutsideTierTable,
    /// A `studio-*` crate that the tier table doesn't list.
    NotInTierTable,
    /// A crate the tier table lists that the workspace doesn't have.
    MissingFromWorkspace,
}

const STUDIO_PREFIX: &str = "studio-";

const COMPOSITION_ROOT: &str = "studio-app";
const KERNEL: &str = "studio-core";

/// The rule the edge `from -> to` breaks, if any.
fn broken_rule(from: &str, to: &str) -> Option<Rule> {
    if to == COMPOSITION_ROOT {
        return Some(Rule::DependsOnCompositionRoot);
    }
    if from == KERNEL {
        return Some(Rule::KernelDependsOnWorkspace);
    }
    match tier_of(from) {
        Some(tier) if !tier.may_depend_on(to) => Some(Rule::OutsideTierTable),
        _ => None,
    }
}

/// One broken rule: a forbidden edge `from -> to`, or a problem with the crate `from` itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub from: String,
    pub to: Option<String>,
    pub rule: Rule,
}

impl Violation {
    /// Why the rule exists, as printed in the report.
    fn explain(&self) -> String {
        match self.rule {
            Rule::DependsOnCompositionRoot => {
                "FORBIDDEN: nothing may depend on the composition root".to_owned()
            }
            Rule::KernelDependsOnWorkspace => {
                "FORBIDDEN: studio-core may not depend on any workspace crate".to_owned()
            }
            Rule::OutsideTierTable => {
                let tier = tier_of(&self.from).expect("only tiered crates break the table");
                format!("FORBIDDEN: {}", tier.allowance())
            }
            Rule::NotInTierTable => "FORBIDDEN: not in the ADR-0003 tier table".to_owned(),
            Rule::MissingFromWorkspace => {
                "MISSING: in the ADR-0003 tier table but not in the workspace".to_owned()
            }
        }
    }
}

/// The outcome of [`check`]. Its `Display` prints the whole graph, with each
/// forbidden edge marked and explained.
#[derive(Debug)]
pub struct Report {
    graph: CrateGraph,
    violations: Vec<Violation>,
}

impl Report {
    pub fn is_clean(&self) -> bool {
        self.violations.is_empty()
    }

    pub fn violations(&self) -> &[Violation] {
        &self.violations
    }

    fn violation(&self, from: &str, to: Option<&str>) -> Option<&Violation> {
        self.violations
            .iter()
            .find(|v| v.from == from && v.to.as_deref() == to)
    }
}

fn heading(name: &str) -> String {
    match tier_of(name) {
        Some(tier) => format!("{name} ({})", tier.label()),
        None if name.starts_with(STUDIO_PREFIX) => name.to_owned(),
        None => format!("{name} (tooling)"),
    }
}

/// Empty for an ordinary dependency; otherwise every kind the edge has.
fn kinds_suffix(kinds: &BTreeSet<EdgeKind>) -> String {
    if kinds.iter().all(|kind| *kind == EdgeKind::Normal) {
        return String::new();
    }
    let named: Vec<&str> = kinds
        .iter()
        .map(|kind| match kind {
            EdgeKind::Normal => "normal",
            EdgeKind::Dev => "dev",
            EdgeKind::Build => "build",
        })
        .collect();
    format!(" [{}]", named.join(", "))
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (name, deps) in &self.graph.crates {
            write!(f, "{}", heading(name))?;
            match self.violation(name, None) {
                Some(v) => writeln!(f, "  {}", v.explain())?,
                None => writeln!(f)?,
            }
            for (to, kinds) in deps {
                write!(f, "  -> {to}{}", kinds_suffix(kinds))?;
                match self.violation(name, Some(to)) {
                    Some(v) => writeln!(f, "  {}", v.explain())?,
                    None => writeln!(f)?,
                }
            }
        }
        for v in &self.violations {
            if v.rule == Rule::MissingFromWorkspace {
                writeln!(f, "{}  {}", v.from, v.explain())?;
            }
        }
        match self.violations.len() {
            0 => write!(f, "tier gate: clean"),
            1 => write!(f, "tier gate: 1 violation"),
            n => write!(f, "tier gate: {n} violations"),
        }
    }
}

/// Checks a crate graph against ADR-0003.
pub fn check(graph: &CrateGraph) -> Report {
    let mut violations = Vec::new();
    for (name, _) in TIER_TABLE {
        if !graph.crates.contains_key(name) {
            violations.push(Violation {
                from: name.to_owned(),
                to: None,
                rule: Rule::MissingFromWorkspace,
            });
        }
    }
    for name in graph.crates.keys() {
        if name.starts_with(STUDIO_PREFIX) && tier_of(name).is_none() {
            violations.push(Violation {
                from: name.clone(),
                to: None,
                rule: Rule::NotInTierTable,
            });
        }
    }
    for (from, deps) in &graph.crates {
        for to in deps.keys() {
            if let Some(rule) = broken_rule(from, to) {
                violations.push(Violation {
                    from: from.clone(),
                    to: Some(to.clone()),
                    rule,
                });
            }
        }
    }
    Report {
        graph: graph.clone(),
        violations,
    }
}

/// Reads the workspace at `manifest_path` through `cargo metadata`: every
/// workspace member, and every dependency of any kind between members.
pub fn read_workspace(
    manifest_path: &std::path::Path,
) -> Result<CrateGraph, cargo_metadata::Error> {
    use cargo_metadata::{DependencyKind, MetadataCommand};

    let metadata = MetadataCommand::new()
        .manifest_path(manifest_path)
        .no_deps()
        .exec()?;
    let members = metadata.workspace_packages();
    let names: BTreeSet<&str> = members.iter().map(|p| p.name.as_str()).collect();

    let mut graph = CrateGraph::new();
    for package in &members {
        graph.add_crate(&package.name);
        for dep in &package.dependencies {
            if !names.contains(dep.name.as_str()) {
                continue;
            }
            let kind = match dep.kind {
                DependencyKind::Development => EdgeKind::Dev,
                DependencyKind::Build => EdgeKind::Build,
                _ => EdgeKind::Normal,
            };
            graph.add_edge(&package.name, &dep.name, kind);
        }
    }
    Ok(graph)
}

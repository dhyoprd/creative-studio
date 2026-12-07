//! Run scheduler: whole values, cache-first, skip descendants on failure (ADR-0006).
use crate::api::{Event, EventSink, NodeOutcome};
use crate::dag::ExecutionDag;
use crate::ids::*;
use crate::media::MediaRef;
use crate::registry::{CostClass, ExecCtx, NodeRegistry, Services, Value, Values};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

#[derive(Default)]
pub struct OutputCache {
    /// Session memory: every Node output.
    memory: Mutex<HashMap<CacheKey, Values>>,
    /// Per-user disk cache: Expensive outputs only, survives restarts.
    disk: Mutex<HashMap<CacheKey, Values>>,
}

impl OutputCache {
    fn get(&self, k: &CacheKey) -> Option<(Values, &'static str)> {
        if let Some(v) = self.memory.lock().unwrap().get(k) {
            return Some((v.clone(), "memory"));
        }
        self.disk.lock().unwrap().get(k).map(|v| (v.clone(), "disk"))
    }
    fn put(&self, k: CacheKey, v: Values, cost: CostClass) {
        if cost == CostClass::Expensive {
            self.disk.lock().unwrap().insert(k, v.clone());
        }
        self.memory.lock().unwrap().insert(k, v);
    }
    /// Simulates an app restart: memory is gone, disk cache survives.
    pub fn drop_session(&self) {
        self.memory.lock().unwrap().clear();
    }
}

#[derive(Debug)]
pub struct RunReport {
    pub run: RunId,
    pub outcomes: BTreeMap<NodeId, NodeOutcome>,
    /// Some when the Run completed every Output Node: the Take's Assets.
    pub take_outputs: Option<Vec<(NodeId, MediaRef)>>,
}

pub fn run(
    run: RunId,
    dag: &ExecutionDag,
    targets: Option<&[NodeId]>,
    registry: &NodeRegistry,
    services: &Services,
    cache: &OutputCache,
    events: &dyn EventSink,
) -> RunReport {
    let cancel = AtomicBool::new(false);
    // Partial Run: only ancestors of targets.
    let wanted: HashSet<NodeId> = match targets {
        None => dag.nodes.iter().map(|n| n.id.clone()).collect(),
        Some(t) => {
            let mut set: HashSet<NodeId> = t.iter().cloned().collect();
            for n in dag.nodes.iter().rev() {
                if set.contains(&n.id) {
                    set.extend(n.inputs.iter().map(|(_, up, _)| up.clone()));
                }
            }
            set
        }
    };
    let mut values: HashMap<NodeId, Values> = HashMap::new();
    let mut outcomes = BTreeMap::new();
    for n in dag.nodes.iter().filter(|n| wanted.contains(&n.id)) {
        if n.inputs.iter().any(|(_, up, _)| !values.contains_key(up)) {
            outcomes.insert(n.id.clone(), NodeOutcome::Skipped);
            continue;
        }
        let outcome = if let Some((v, tier)) = cache.get(&n.key) {
            values.insert(n.id.clone(), v);
            NodeOutcome::CacheHit(tier)
        } else {
            let inputs: Values = n
                .inputs
                .iter()
                .map(|(p, up, up_port)| (p.clone(), values[up][up_port].clone()))
                .collect();
            let (_, exec) = registry.get(&n.node_type).expect("compiled against this registry");
            let ctx = ExecCtx {
                run,
                node: &n.id,
                params: &n.params,
                seed: n.seed,
                endpoint: n.endpoint.as_ref(),
                assets: &n.assets,
                services,
                events,
                cancel: &cancel,
            };
            match exec.execute(&ctx, &inputs) {
                Ok(v) => {
                    cache.put(n.key, v.clone(), n.cost);
                    values.insert(n.id.clone(), v);
                    NodeOutcome::Executed
                }
                Err(e) => NodeOutcome::Failed(e.0),
            }
        };
        events.emit(Event::NodeFinished { run, node: n.id.clone(), outcome: outcome.clone() });
        outcomes.insert(n.id.clone(), outcome);
    }
    let outputs: Vec<_> = dag.nodes.iter().filter(|n| n.output).collect();
    let take_outputs = if !outputs.is_empty() && outputs.iter().all(|n| values.contains_key(&n.id)) {
        Some(
            outputs
                .iter()
                .flat_map(|n| {
                    values[&n.id].values().filter_map(|v| match v {
                        Value::Media(m) => Some((n.id.clone(), m.clone())),
                        _ => None,
                    })
                })
                .collect(),
        )
    } else {
        None
    };
    RunReport { run, outcomes, take_outputs }
}

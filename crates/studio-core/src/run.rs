//! Runs (ADR-0006, ADR-0019): executing a Shot's Execution DAG off the
//! project's writer. Executors run synchronously on a CPU worker pool, and
//! Nodes that wait on Provider Jobs run on a separate, bounded pool, so a
//! slow Job never starves CPU work. A Node whose key is cached is not run
//! again (ADR-0006). A Run that completes the Shot's Output Nodes yields a
//! Take, which goes back through the writer as its own change.

use std::collections::BTreeMap;
use std::fmt;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::api::{Event, NodeOutcome, RunOutcome};
use crate::blobs::BlobStore;
use crate::cache::{NodeCache, Tier};
use crate::compile::{CacheKey, DagNode, ExecutionDag};
use crate::events::EventBus;
use crate::exec::{ExecCtx, ExecError, MediaRef, Value, Values};
use crate::graph::NodeId;
use crate::job_layer::{JobLayer, JobObserver};
use crate::jobs::{JobId, JobRequest};
use crate::media::MediaReader;
use crate::model::ProjectId;
use crate::node_types::{NodeRegistry, NodeTypeDescriptor, PortDecl};
use crate::pool::WorkerPool;
use crate::providers::EndpointDescriptor;
use crate::services::Services;
use crate::writer::WriterClient;

/// A Run's id, unique within the engine session.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct RunId(pub u64);

impl fmt::Display for RunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// How many threads execute Nodes. The composition root sizes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Workers {
    /// Threads for executors that compute: everything but Job waits.
    pub cpu: usize,
    /// Threads for Nodes waiting on Provider Jobs (ADR-0019). It bounds how
    /// many Jobs one engine waits on at once.
    pub job_waits: usize,
}

impl Default for Workers {
    fn default() -> Workers {
        Workers {
            cpu: std::thread::available_parallelism().map_or(4, |n| n.get()),
            job_waits: 16,
        }
    }
}

/// An Output Node's media, for the Take a Run yields.
#[derive(Debug, Clone)]
pub(crate) struct TakeMedia {
    pub(crate) node: NodeId,
    pub(crate) key: CacheKey,
    pub(crate) media: MediaRef,
}

/// The engine's Run machinery: its worker pools and Job layer.
pub(crate) struct Runner {
    cpu: WorkerPool,
    job_waits: WorkerPool,
    jobs: Arc<JobLayer>,
    services: Services,
    next_run: AtomicU64,
}

impl Runner {
    pub(crate) fn new(services: &Services) -> std::io::Result<Runner> {
        Ok(Runner {
            cpu: WorkerPool::new("studio-exec", services.workers.cpu)?,
            job_waits: WorkerPool::new("studio-job-wait", services.workers.job_waits)?,
            jobs: Arc::new(JobLayer::new(services)?),
            services: services.clone(),
            next_run: AtomicU64::new(1),
        })
    }

    /// Starts a Run of `dag`, a Shot of `project`, whose writer is `writer`.
    /// The Run happens on other threads, from `run_started` on.
    pub(crate) fn start(
        self: &Arc<Self>,
        project: ProjectId,
        dag: ExecutionDag,
        writer: WriterClient,
        events: EventBus,
    ) -> std::io::Result<RunId> {
        let run = RunId(self.next_run.fetch_add(1, Ordering::Relaxed));
        let env = Arc::new(NodeEnv {
            project,
            jobs: self.jobs.clone(),
            blobs: writer.blobs().clone(),
            reader: self.services.media_reader.clone(),
            events: events.clone(),
        });
        let index = dag
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id, i))
            .collect();
        let cache = Arc::new(NodeCache::new(
            writer.memory().clone(),
            self.services.cache_dir.clone(),
            writer.blobs().clone(),
        ));
        let coordinator = Coordinator {
            runner: self.clone(),
            run,
            index,
            dag,
            env,
            cache,
            writer,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        std::thread::Builder::new()
            .name(format!("studio-run-{run}"))
            .spawn(move || coordinator.coordinate())?;
        Ok(run)
    }
}

/// What every Node of one Run shares: where Jobs go, where their outputs
/// are ingested, and where events are published.
pub(crate) struct NodeEnv {
    project: ProjectId,
    jobs: Arc<JobLayer>,
    blobs: BlobStore,
    reader: Arc<dyn MediaReader>,
    events: EventBus,
}

impl NodeEnv {
    /// Runs a Job for Node `node` of Run `run`, publishing its submission
    /// and progress.
    pub(crate) fn run_job(
        &self,
        run: RunId,
        node: NodeId,
        endpoint: &EndpointDescriptor,
        request: JobRequest,
        cancel: &AtomicBool,
    ) -> Result<Vec<MediaRef>, ExecError> {
        let observer = NodeObserver {
            env: self,
            run,
            node,
            endpoint,
        };
        self.jobs.run(
            endpoint,
            request,
            &self.blobs,
            &*self.reader,
            &observer,
            cancel,
        )
    }

    fn publish(&self, event: Event) {
        self.events.publish(&event);
    }
}

/// Turns one Node's Job updates into events.
struct NodeObserver<'a> {
    env: &'a NodeEnv,
    run: RunId,
    node: NodeId,
    endpoint: &'a EndpointDescriptor,
}

impl JobObserver for NodeObserver<'_> {
    fn submitted(&self, job: &JobId) {
        self.env.publish(Event::JobSubmitted {
            project: self.env.project,
            run: self.run,
            node: self.node,
            endpoint: self.endpoint.id.clone(),
            job: job.clone(),
        });
    }

    fn progress(&self, progress: f32) {
        self.env.publish(Event::NodeProgress {
            project: self.env.project,
            run: self.run,
            node: self.node,
            progress,
        });
    }
}

/// Runs one Node with its type's executor, and checks that the executor
/// put a value of the right kind on each of the type's output ports.
fn execute(
    node_types: &NodeRegistry,
    env: &NodeEnv,
    run: RunId,
    node: &DagNode,
    inputs: &Values,
    cancel: &AtomicBool,
) -> Result<Values, ExecError> {
    let (Some(descriptor), Some(executor)) = (
        node_types.get(&node.node_type),
        node_types.executor(&node.node_type),
    ) else {
        return Err(ExecError::failed(format!(
            "the Node type {} is no longer registered",
            node.node_type
        )));
    };
    if cancel.load(Ordering::Relaxed) {
        return Err(ExecError::Cancelled);
    }
    let ctx = ExecCtx {
        run,
        node,
        env,
        cancel,
    };
    let outputs = executor.execute(&ctx, inputs)?;
    if let Some(port) = unfilled_port(descriptor, &outputs) {
        return Err(ExecError::failed(format!(
            "the executor put no {} value on the output {:?}",
            port.ty, port.name
        )));
    }
    Ok(outputs)
}

/// The first of the type's output ports that `outputs` has no value of the
/// right kind for.
fn unfilled_port<'a>(descriptor: &'a NodeTypeDescriptor, outputs: &Values) -> Option<&'a PortDecl> {
    descriptor
        .outputs
        .iter()
        .find(|port| !match outputs.get(&port.name) {
            Some(Value::Text(_)) => !port.ty.is_media(),
            Some(Value::Media(_)) => port.ty.is_media(),
            None => false,
        })
}

/// One Node's outputs, and how it finished: from the cache if its key is
/// there, else from its executor, whose outputs are then cached. A cached
/// result that can't be read fails the Node rather than being made again.
fn cached_or_execute(
    node_types: &NodeRegistry,
    cache: &NodeCache,
    env: &NodeEnv,
    run: RunId,
    node: &DagNode,
    inputs: &Values,
    cancel: &AtomicBool,
) -> Result<(NodeOutcome, Values), ExecError> {
    let run_it = || execute(node_types, env, run, node, inputs, cancel);
    // An unregistered type has nothing to look up; executing it says so.
    let Some(descriptor) = node_types.get(&node.node_type) else {
        return Ok((NodeOutcome::Executed, run_it()?));
    };
    if !cancel.load(Ordering::Relaxed) {
        let cached = cache.get(&node.key, descriptor.cost).map_err(|error| {
            ExecError::failed(format!("cannot read the cached result: {error}"))
        })?;
        if let Some((tier, outputs)) = cached
            && unfilled_port(descriptor, &outputs).is_none()
        {
            let outcome = match tier {
                Tier::Memory => NodeOutcome::MemoryHit,
                Tier::Disk => NodeOutcome::DiskHit,
            };
            return Ok((outcome, outputs));
        }
    }
    let outputs = run_it()?;
    cache.put(node.key, descriptor.cost, &outputs);
    Ok((NodeOutcome::Executed, outputs))
}

/// Drives one Run from its first Node to its Take.
struct Coordinator {
    runner: Arc<Runner>,
    run: RunId,
    dag: ExecutionDag,
    env: Arc<NodeEnv>,
    cache: Arc<NodeCache>,
    writer: WriterClient,
    cancel: Arc<AtomicBool>,
    /// Each Node's position in the DAG.
    index: BTreeMap<NodeId, usize>,
}

/// What a Node's worker reports: the Node's position in the DAG, and how it
/// finished with what outputs.
type Finished = (usize, Result<(NodeOutcome, Values), ExecError>);

/// Where each Node of a Run stands.
#[derive(Clone, PartialEq)]
enum NodeState {
    Waiting,
    Running,
    Done(Values),
    Failed,
    Skipped,
}

impl Coordinator {
    fn coordinate(self) {
        // Published here, so a Run that never got a thread announces nothing.
        self.env.publish(Event::RunStarted {
            project: self.env.project,
            run: self.run,
            shot: self.dag.shot,
            est_cost_usd: self.dag.est_cost_usd,
        });
        let nodes = &self.dag.nodes;
        let mut downstream = vec![Vec::new(); nodes.len()];
        let mut upstream_left = vec![0usize; nodes.len()];
        for (i, node) in nodes.iter().enumerate() {
            let mut feeding: Vec<usize> = node
                .inputs
                .iter()
                .map(|x| self.index[&x.from.node])
                .collect();
            feeding.sort_unstable();
            feeding.dedup();
            upstream_left[i] = feeding.len();
            for from in feeding {
                downstream[from].push(i);
            }
        }
        let mut states = vec![NodeState::Waiting; nodes.len()];
        let (done, finished) = mpsc::channel();
        let sources: Vec<usize> = (0..nodes.len())
            .filter(|&i| upstream_left[i] == 0)
            .collect();
        for i in sources {
            self.start_node(i, &mut states, &done);
        }
        let mut failure = None;
        while states
            .iter()
            .any(|s| matches!(s, NodeState::Waiting | NodeState::Running))
        {
            let (i, result): Finished = finished
                .recv()
                .expect("a Node is running, and its task always reports back");
            let node = nodes[i].id;
            match result {
                Ok((outcome, values)) => {
                    states[i] = NodeState::Done(values);
                    self.publish_finished(node, outcome);
                    for &next in &downstream[i] {
                        upstream_left[next] -= 1;
                        if upstream_left[next] == 0 && states[next] == NodeState::Waiting {
                            self.start_node(next, &mut states, &done);
                        }
                    }
                }
                Err(error) => {
                    states[i] = NodeState::Failed;
                    failure.get_or_insert_with(|| format!("Node {node} failed: {error}"));
                    self.publish_finished(
                        node,
                        NodeOutcome::Failed {
                            reason: error.to_string(),
                        },
                    );
                    self.skip_descendants(i, &downstream, &mut states);
                }
            }
        }
        let (outcome, take) = match failure {
            Some(reason) => (RunOutcome::Failed { reason }, None),
            None => self.yield_take(&states),
        };
        self.env.publish(Event::RunFinished {
            project: self.env.project,
            run: self.run,
            outcome,
            take,
        });
    }

    /// Hands Node `i` its inputs and queues it on its pool.
    fn start_node(&self, i: usize, states: &mut [NodeState], done: &mpsc::Sender<Finished>) {
        let node = self.dag.nodes[i].clone();
        let inputs: Values = node
            .inputs
            .iter()
            .filter_map(|input| {
                let NodeState::Done(values) = &states[self.index[&input.from.node]] else {
                    return None;
                };
                let value = values.get(&input.from.port)?;
                Some((input.port.clone(), value.clone()))
            })
            .collect();
        states[i] = NodeState::Running;
        let (runner, env, cache, cancel, done) = (
            self.runner.clone(),
            self.env.clone(),
            self.cache.clone(),
            self.cancel.clone(),
            done.clone(),
        );
        let run = self.run;
        let work = move || {
            let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                cached_or_execute(
                    &runner.services.node_types,
                    &cache,
                    &env,
                    run,
                    &node,
                    &inputs,
                    &cancel,
                )
            }))
            .unwrap_or_else(|_| Err(ExecError::failed("the executor panicked")));
            // The coordinator waits for every Node it started.
            let _ = done.send((i, result));
        };
        // A Node with a routed Endpoint waits on a Job (ADR-0019).
        if self.dag.nodes[i].endpoint.is_some() {
            self.runner.job_waits.spawn(work);
        } else {
            self.runner.cpu.spawn(work);
        }
    }

    /// Marks every Node downstream of Node `i` skipped, in DAG order.
    fn skip_descendants(&self, i: usize, downstream: &[Vec<usize>], states: &mut [NodeState]) {
        let mut reached = vec![false; states.len()];
        let mut stack = downstream[i].clone();
        while let Some(next) = stack.pop() {
            if !std::mem::replace(&mut reached[next], true) {
                stack.extend(&downstream[next]);
            }
        }
        for (j, reached) in reached.into_iter().enumerate() {
            // Nothing downstream of a failure can have started.
            if reached && states[j] == NodeState::Waiting {
                states[j] = NodeState::Skipped;
                self.publish_finished(self.dag.nodes[j].id, NodeOutcome::Skipped);
            }
        }
    }

    fn publish_finished(&self, node: NodeId, outcome: NodeOutcome) {
        self.env.publish(Event::NodeFinished {
            project: self.env.project,
            run: self.run,
            node,
            outcome,
        });
    }

    /// The Take of a Run whose every Node finished, kept through the writer,
    /// if the DAG has Output Nodes.
    fn yield_take(&self, states: &[NodeState]) -> (RunOutcome, Option<crate::take::TakeId>) {
        let mut media = Vec::new();
        for (node, state) in self.dag.nodes.iter().zip(states) {
            if !node.output {
                continue;
            }
            let NodeState::Done(values) = state else {
                unreachable!("every Node of a Run without failures finished");
            };
            // Compile checked that an Output Node outputs media.
            media.extend(
                values
                    .values()
                    .filter_map(Value::as_media)
                    .map(|m| TakeMedia {
                        node: node.id,
                        key: node.key,
                        media: m.clone(),
                    }),
            );
        }
        if media.is_empty() {
            return (RunOutcome::Succeeded, None);
        }
        match self
            .writer
            .keep_take(self.dag.shot, self.dag.revision, media)
        {
            Ok(take) => (RunOutcome::Succeeded, Some(take)),
            Err(error) => (
                RunOutcome::Failed {
                    reason: format!("the Take could not be kept: {error}"),
                },
                None,
            ),
        }
    }
}

/// Runs single Nodes outside any Run, exactly as a Run executes them: with
/// the registered executor, the Job layer, and Job outputs ingested into a
/// blob folder of its own. For `Executor` contract suites.
pub struct NodeHarness {
    node_types: Arc<NodeRegistry>,
    env: NodeEnv,
}

impl NodeHarness {
    /// A harness over `services`, ingesting Job outputs into `blobs`, an
    /// existing folder.
    pub fn new(services: &Services, blobs: &Path) -> std::io::Result<NodeHarness> {
        Ok(NodeHarness {
            node_types: services.node_types.clone(),
            env: NodeEnv {
                project: ProjectId(0),
                jobs: Arc::new(JobLayer::new(services)?),
                blobs: BlobStore::new(blobs.to_owned()),
                reader: services.media_reader.clone(),
                events: EventBus::default(),
            },
        })
    }

    /// Executes `node` with `inputs`, stopping once `cancel` is set.
    pub fn execute(
        &self,
        node: &DagNode,
        inputs: &Values,
        cancel: &AtomicBool,
    ) -> Result<Values, ExecError> {
        execute(&self.node_types, &self.env, RunId(0), node, inputs, cancel)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::exec::Executor;

    /// An executor that outputs nothing, for tests that never run Nodes.
    pub(crate) struct NoOp;

    impl Executor for NoOp {
        fn execute(&self, _: &ExecCtx<'_>, _: &Values) -> Result<Values, ExecError> {
            Ok(Values::new())
        }
    }
}

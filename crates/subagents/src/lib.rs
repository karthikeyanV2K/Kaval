//! AFOT subagents: roles, a task graph, and a bounded swarm of agents.
//!
//! A [`Swarm`] owns a set of [`SubAgent`]s (each with a [`Role`], an optional
//! worktree, a model and a token budget), a [`TaskGraph`] whose dependencies
//! auto-unblock as tasks complete, a peer-messaging bus, and a set of limits
//! that keep runaway agents in check: a maximum agent count, an iteration cap
//! with a reflection hook, a per-agent token budget that pauses at 85%, and a
//! kill-and-reassign rule after three loops on the same error.
//!
//! [`PlanGate`] blocks code-writing tools until a plan is approved, and
//! [`Swarm::steer`] delivers a one-off steering message to a single agent.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The role an agent plays in a swarm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Coordinates the swarm and owns the plan.
    Lead,
    /// Writes code in its own worktree.
    Builder,
    /// Read-only reviewer; never writes code.
    Reviewer,
    /// Read-only explorer; gathers context.
    Explore,
    /// Produces plans for the [`PlanGate`].
    Plan,
}

impl Role {
    /// Whether this role is allowed to write files.
    pub fn can_write(self) -> bool {
        matches!(self, Role::Lead | Role::Builder | Role::Plan)
    }

    /// Stable lowercase name for logs and matchers.
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Lead => "lead",
            Role::Builder => "builder",
            Role::Reviewer => "reviewer",
            Role::Explore => "explore",
            Role::Plan => "plan",
        }
    }
}

/// Static description of an agent to spawn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSpec {
    /// Human-readable name, unique within a swarm.
    pub name: String,
    /// The role the agent plays.
    pub role: Role,
    /// Optional worktree the agent edits (builders should set this).
    pub worktree: Option<PathBuf>,
    /// Model identifier the agent runs on.
    pub model: String,
    /// Maximum tokens the agent may consume before pausing.
    pub token_budget: u64,
}

impl AgentSpec {
    /// Construct a spec.
    pub fn new(
        name: impl Into<String>,
        role: Role,
        model: impl Into<String>,
        token_budget: u64,
    ) -> Self {
        Self {
            name: name.into(),
            role,
            worktree: None,
            model: model.into(),
            token_budget,
        }
    }

    /// Attach a worktree to this spec.
    pub fn with_worktree(mut self, worktree: impl Into<PathBuf>) -> Self {
        self.worktree = Some(worktree.into());
        self
    }
}

/// Opaque identifier for an agent within a swarm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AgentId(pub u64);

impl std::fmt::Display for AgentId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "agent-{}", self.0)
    }
}

/// Lifecycle state of an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    /// Actively working.
    Running,
    /// Paused (token budget) or blocked on a dependency.
    Waiting,
    /// Blocked pending a human or plan approval.
    NeedsApproval,
    /// Finished successfully.
    Done,
    /// Terminated after repeated failures.
    Failed,
}

/// A live agent: its spec plus mutable progress counters.
#[derive(Debug, Clone)]
pub struct SubAgent {
    /// Identifier.
    pub id: AgentId,
    /// The spec it was spawned with.
    pub spec: AgentSpec,
    /// Current lifecycle state.
    pub state: AgentState,
    /// Iterations consumed so far.
    pub iterations: u32,
    /// Tokens consumed so far.
    pub tokens_used: u64,
    /// The most recent error text, if any.
    pub last_error: Option<String>,
    /// How many consecutive loops have hit the same error.
    pub same_error_loops: u32,
}

impl SubAgent {
    fn new(id: AgentId, spec: AgentSpec) -> Self {
        Self {
            id,
            spec,
            state: AgentState::Running,
            iterations: 0,
            tokens_used: 0,
            last_error: None,
            same_error_loops: 0,
        }
    }
}

/// Opaque identifier for a task in a [`TaskGraph`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TaskId(pub u64);

impl std::fmt::Display for TaskId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "task-{}", self.0)
    }
}

/// A node in the [`TaskGraph`].
#[derive(Debug, Clone)]
pub struct Task {
    /// Identifier.
    pub id: TaskId,
    /// Short description.
    pub title: String,
    /// Tasks that must complete before this one is ready.
    pub deps: Vec<TaskId>,
    /// Whether this task is complete.
    pub done: bool,
    /// The agent currently assigned, if any.
    pub assignee: Option<AgentId>,
}

/// A dependency graph of tasks with automatic unblocking.
///
/// A task is *ready* when it is not done and every dependency is done. As tasks
/// complete, their dependents become ready automatically on the next
/// [`TaskGraph::ready_tasks`] call.
#[derive(Debug, Clone, Default)]
pub struct TaskGraph {
    tasks: Vec<Task>,
    next_id: u64,
}

impl TaskGraph {
    /// An empty graph.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a task and return its id.
    pub fn add_task(&mut self, title: impl Into<String>) -> TaskId {
        let id = TaskId(self.next_id);
        self.next_id += 1;
        self.tasks.push(Task {
            id,
            title: title.into(),
            deps: Vec::new(),
            done: false,
            assignee: None,
        });
        id
    }

    /// Make `task` depend on `dep`. Returns `false` if either id is unknown.
    pub fn add_dep(&mut self, task: TaskId, dep: TaskId) -> bool {
        let t = match self.tasks.iter_mut().find(|t| t.id == task) {
            Some(t) => t,
            None => return false,
        };
        if task == dep || t.deps.contains(&dep) {
            return false;
        }
        t.deps.push(dep);
        true
    }

    /// Ids of tasks that are ready to run now, in insertion order.
    pub fn ready_tasks(&self) -> Vec<TaskId> {
        self.tasks
            .iter()
            .filter(|t| !t.done && t.deps.iter().all(|d| self.is_done(*d)))
            .map(|t| t.id)
            .collect()
    }

    /// Mark a task complete. Returns `false` if the id is unknown.
    pub fn complete_task(&mut self, task: TaskId) -> bool {
        match self.tasks.iter_mut().find(|t| t.id == task) {
            Some(t) => {
                t.done = true;
                true
            }
            None => false,
        }
    }

    /// Assign `task` to `agent`. Returns `false` if the task is unknown.
    pub fn assign(&mut self, task: TaskId, agent: AgentId) -> bool {
        match self.tasks.iter_mut().find(|t| t.id == task) {
            Some(t) => {
                t.assignee = Some(agent);
                true
            }
            None => false,
        }
    }

    /// Clear the assignee of every task owned by `agent`, returning how many
    /// were released. Used when an agent is killed so work can be reassigned.
    pub fn release_assignments(&mut self, agent: AgentId) -> usize {
        let mut n = 0;
        for t in &mut self.tasks {
            if t.assignee == Some(agent) {
                t.assignee = None;
                n += 1;
            }
        }
        n
    }

    /// Look up a task by id.
    pub fn task(&self, id: TaskId) -> Option<&Task> {
        self.tasks.iter().find(|t| t.id == id)
    }

    /// Whether a task is done. Unknown ids count as done (nothing blocks).
    pub fn is_done(&self, id: TaskId) -> bool {
        self.tasks
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.done)
            .unwrap_or(true)
    }

    /// Every task, in insertion order.
    pub fn tasks(&self) -> &[Task] {
        &self.tasks
    }
}

/// Tunable swarm limits.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Maximum number of live agents (default 4).
    pub max_agents: usize,
    /// Maximum iterations before an agent is stopped (default 8).
    pub max_iterations: u32,
    /// Token-budget percentage that triggers a pause (default 85).
    pub token_pause_pct: u8,
    /// Consecutive same-error loops before an agent is killed (default 3).
    pub max_same_error_loops: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_agents: 4,
            max_iterations: 8,
            token_pause_pct: 85,
            max_same_error_loops: 3,
        }
    }
}

impl Limits {
    /// A limit set with a custom maximum agent count.
    pub fn with_max_agents(mut self, n: usize) -> Self {
        self.max_agents = n;
        self
    }
}

/// Produces a short reflection string before an agent retries.
pub trait Reflector: Send + Sync {
    /// Reflect on the agent's state at `iteration`, returning guidance text.
    fn reflect(&self, agent: &SubAgent, iteration: u32) -> String;
}

/// A reflector that returns a fixed hint.
#[derive(Debug, Clone, Copy, Default)]
pub struct StaticReflector;

impl Reflector for StaticReflector {
    fn reflect(&self, _agent: &SubAgent, iteration: u32) -> String {
        format!("retry after iteration {iteration}: reconsider the approach")
    }
}

/// Outcome of asking the budget layer to account for more tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetStatus {
    /// Still below the pause threshold.
    Ok,
    /// At or above the pause threshold; the agent should wait.
    Paused,
    /// The whole budget is spent.
    Exhausted,
}

/// Outcome of recording an error against an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorOutcome {
    /// The agent may keep going.
    Continue,
    /// The agent was killed and its tasks released for reassignment.
    Killed,
}

/// Decision returned before an agent retries an iteration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetryDecision {
    /// Retry, carrying reflection guidance.
    Retry { reflection: String },
    /// Do not retry; the iteration cap was reached.
    Stop,
}

/// The kind of a routed message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    /// A peer-to-peer message between agents.
    Peer,
    /// A steering message from the operator/lead to one agent.
    Steer,
}

/// A message routed to an agent's inbox.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerMessage {
    /// Sender, or `None` for a steering message from the operator.
    pub from: Option<AgentId>,
    /// Recipient.
    pub to: AgentId,
    /// Message body.
    pub text: String,
    /// Whether this is a peer or steering message.
    pub kind: MessageKind,
}

/// A steering message targeting exactly one agent.
///
/// Steering costs one extra LLM call for the target and may conflict with the
/// lead's plan; it is delivered to a single agent's inbox and never broadcast.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Steer {
    /// The one agent to steer.
    pub agent: AgentId,
    /// The steering text.
    pub text: String,
}

/// Errors produced by swarm operations.
#[derive(Debug, Error)]
pub enum SwarmError {
    /// Spawning would exceed [`Limits::max_agents`].
    #[error("agent limit reached ({0})")]
    AgentLimit(usize),
    /// The referenced agent does not exist.
    #[error("unknown agent: {0}")]
    UnknownAgent(AgentId),
    /// The referenced task does not exist.
    #[error("unknown task: {0}")]
    UnknownTask(TaskId),
    /// Two agents were given the same name.
    #[error("duplicate agent name: {0}")]
    DuplicateName(String),
}

/// Convenience result alias used throughout this crate.
pub type Result<T> = std::result::Result<T, SwarmError>;

struct SwarmInner {
    agents: HashMap<AgentId, SubAgent>,
    names: HashSet<String>,
    next_id: u64,
    messages: Vec<PeerMessage>,
}

/// A bounded team of agents sharing a task graph and message bus.
#[derive(Clone)]
pub struct Swarm {
    inner: Arc<Mutex<SwarmInner>>,
    graph: Arc<Mutex<TaskGraph>>,
    limits: Limits,
    reflector: Arc<dyn Reflector>,
}

impl Default for Swarm {
    fn default() -> Self {
        Self::new(Limits::default())
    }
}

impl Swarm {
    /// Create a swarm with the given limits and a [`StaticReflector`].
    pub fn new(limits: Limits) -> Self {
        Self::with_reflector(limits, Arc::new(StaticReflector))
    }

    /// Create a swarm with a custom reflection hook.
    pub fn with_reflector(limits: Limits, reflector: Arc<dyn Reflector>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(SwarmInner {
                agents: HashMap::new(),
                names: HashSet::new(),
                next_id: 1,
                messages: Vec::new(),
            })),
            graph: Arc::new(Mutex::new(TaskGraph::new())),
            limits,
            reflector,
        }
    }

    /// The configured limits.
    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// Spawn an agent, enforcing [`Limits::max_agents`] and name uniqueness.
    pub fn spawn(&self, spec: AgentSpec) -> Result<AgentId> {
        let mut inner = self.inner.lock().unwrap();
        if inner.agents.len() >= self.limits.max_agents {
            return Err(SwarmError::AgentLimit(self.limits.max_agents));
        }
        if inner.names.contains(&spec.name) {
            return Err(SwarmError::DuplicateName(spec.name));
        }
        let id = AgentId(inner.next_id);
        inner.next_id += 1;
        inner.names.insert(spec.name.clone());
        inner.agents.insert(id, SubAgent::new(id, spec));
        Ok(id)
    }

    /// Alias for [`Swarm::spawn`].
    pub fn try_spawn(&self, spec: AgentSpec) -> Result<AgentId> {
        self.spawn(spec)
    }

    /// Snapshot an agent, or `None` if unknown.
    pub fn agent(&self, id: AgentId) -> Option<SubAgent> {
        self.inner.lock().unwrap().agents.get(&id).cloned()
    }

    /// Every agent, ordered by id.
    pub fn agents(&self) -> Vec<SubAgent> {
        let inner = self.inner.lock().unwrap();
        let mut v: Vec<SubAgent> = inner.agents.values().cloned().collect();
        v.sort_by_key(|a| a.id);
        v
    }

    /// The shared task graph; lock it to read or mutate tasks.
    pub fn graph(&self) -> MutexGuard<'_, TaskGraph> {
        self.graph.lock().unwrap()
    }

    /// Route a peer message from one agent to another.
    pub fn post_message(
        &self,
        from: AgentId,
        to: AgentId,
        text: impl Into<String>,
    ) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        if !inner.agents.contains_key(&from) {
            return Err(SwarmError::UnknownAgent(from));
        }
        if !inner.agents.contains_key(&to) {
            return Err(SwarmError::UnknownAgent(to));
        }
        inner.messages.push(PeerMessage {
            from: Some(from),
            to,
            text: text.into(),
            kind: MessageKind::Peer,
        });
        Ok(())
    }

    /// Deliver a steering message to exactly one agent.
    ///
    /// See [`Steer`] for the cost/conflict caveat.
    pub fn steer(&self, agent: AgentId, text: impl Into<String>) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        if !inner.agents.contains_key(&agent) {
            return Err(SwarmError::UnknownAgent(agent));
        }
        let steer = Steer {
            agent,
            text: text.into(),
        };
        inner.messages.push(PeerMessage {
            from: None,
            to: steer.agent,
            text: steer.text,
            kind: MessageKind::Steer,
        });
        Ok(())
    }

    /// Messages addressed to `agent`, in delivery order.
    pub fn messages_for(&self, agent: AgentId) -> Vec<PeerMessage> {
        self.inner
            .lock()
            .unwrap()
            .messages
            .iter()
            .filter(|m| m.to == agent)
            .cloned()
            .collect()
    }

    /// Account for `tokens` more consumed by `agent`, applying the pause rule.
    pub fn add_tokens(&self, id: AgentId, tokens: u64) -> Result<BudgetStatus> {
        let mut inner = self.inner.lock().unwrap();
        let agent = inner
            .agents
            .get_mut(&id)
            .ok_or(SwarmError::UnknownAgent(id))?;
        agent.tokens_used = agent.tokens_used.saturating_add(tokens);
        let budget = agent.spec.token_budget;
        let status = if budget == 0 || agent.tokens_used >= budget {
            BudgetStatus::Exhausted
        } else if agent.tokens_used * 100 >= budget * u64::from(self.limits.token_pause_pct) {
            BudgetStatus::Paused
        } else {
            BudgetStatus::Ok
        };
        if matches!(status, BudgetStatus::Paused | BudgetStatus::Exhausted)
            && matches!(agent.state, AgentState::Running)
        {
            agent.state = AgentState::Waiting;
        }
        Ok(status)
    }

    /// Record an iteration and decide whether to retry, running the reflection
    /// hook first. Stops once [`Limits::max_iterations`] is reached.
    pub fn before_retry(&self, id: AgentId) -> Result<RetryDecision> {
        let agent = {
            let mut inner = self.inner.lock().unwrap();
            let agent = inner
                .agents
                .get_mut(&id)
                .ok_or(SwarmError::UnknownAgent(id))?;
            agent.iterations += 1;
            agent.clone()
        };
        if agent.iterations >= self.limits.max_iterations {
            Ok(RetryDecision::Stop)
        } else {
            Ok(RetryDecision::Retry {
                reflection: self.reflector.reflect(&agent, agent.iterations),
            })
        }
    }

    /// Record an error for `agent`; kills it after
    /// [`Limits::max_same_error_loops`] loops on the same error, releasing its
    /// task assignments so they can be reassigned.
    pub fn record_error(&self, id: AgentId, error: impl Into<String>) -> Result<ErrorOutcome> {
        let mut inner = self.inner.lock().unwrap();
        let error = error.into();
        let outcome = {
            let agent = inner
                .agents
                .get_mut(&id)
                .ok_or(SwarmError::UnknownAgent(id))?;
            if agent.last_error.as_deref() == Some(error.as_str()) {
                agent.same_error_loops += 1;
            } else {
                agent.last_error = Some(error);
                agent.same_error_loops = 1;
            }
            if agent.same_error_loops >= self.limits.max_same_error_loops {
                agent.state = AgentState::Failed;
                ErrorOutcome::Killed
            } else {
                ErrorOutcome::Continue
            }
        };
        if matches!(outcome, ErrorOutcome::Killed) {
            self.graph.lock().unwrap().release_assignments(id);
        }
        Ok(outcome)
    }

    /// Choose which reviewers should run for the current builders.
    ///
    /// Roughly one reviewer per 3-4 builders: `ceil(builders / 4)`.
    pub fn reviewer_gate(&self) -> Vec<AgentId> {
        reviewer_gate(&self.agents())
    }

    /// Number of live agents.
    pub fn len(&self) -> usize {
        self.inner.lock().unwrap().agents.len()
    }

    /// Whether the swarm is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Return the reviewers that should run given the current agents.
///
/// The ratio is one reviewer per 3-4 builders (`ceil(builders / 4)`); with no
/// builders no reviewer is required.
pub fn reviewer_gate(agents: &[SubAgent]) -> Vec<AgentId> {
    let builders = agents
        .iter()
        .filter(|a| a.spec.role == Role::Builder)
        .count();
    let needed = builders.div_ceil(4);
    agents
        .iter()
        .filter(|a| a.spec.role == Role::Reviewer)
        .take(needed)
        .map(|a| a.id)
        .collect()
}

/// A plan-approval gate: code-writing tools stay blocked until a plan is
/// approved.
#[derive(Debug, Clone, Default)]
pub struct PlanGate {
    inner: Arc<Mutex<PlanState>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PlanStatus {
    Pending,
    Approved,
    Denied(String),
}

#[derive(Debug, Clone)]
struct PlanEntry {
    text: String,
    status: PlanStatus,
}

#[derive(Debug, Default)]
struct PlanState {
    plans: HashMap<String, PlanEntry>,
    next_id: u64,
}

impl PlanGate {
    /// An empty gate.
    pub fn new() -> Self {
        Self::default()
    }

    /// Propose a plan, returning its generated id.
    pub fn propose(&self, plan: impl Into<String>) -> String {
        let mut st = self.inner.lock().unwrap();
        let id = format!("plan-{}", st.next_id);
        st.next_id += 1;
        st.plans.insert(
            id.clone(),
            PlanEntry {
                text: plan.into(),
                status: PlanStatus::Pending,
            },
        );
        id
    }

    /// Approve a pending plan. Returns `false` if the id is unknown.
    pub fn approve(&self, id: &str) -> bool {
        let mut st = self.inner.lock().unwrap();
        match st.plans.get_mut(id) {
            Some(entry) => {
                entry.status = PlanStatus::Approved;
                true
            }
            None => false,
        }
    }

    /// Deny a plan with a reason. Returns `false` if the id is unknown.
    pub fn deny(&self, id: &str, reason: impl Into<String>) -> bool {
        let mut st = self.inner.lock().unwrap();
        match st.plans.get_mut(id) {
            Some(entry) => {
                entry.status = PlanStatus::Denied(reason.into());
                true
            }
            None => false,
        }
    }

    /// Whether at least one plan is approved; code-writing tools require this.
    pub fn is_approved(&self) -> bool {
        self.inner
            .lock()
            .unwrap()
            .plans
            .values()
            .any(|e| e.status == PlanStatus::Approved)
    }

    /// The status of a plan, if known.
    pub fn status(&self, id: &str) -> Option<String> {
        let st = self.inner.lock().unwrap();
        st.plans.get(id).map(|e| match &e.status {
            PlanStatus::Pending => "pending".to_string(),
            PlanStatus::Approved => "approved".to_string(),
            PlanStatus::Denied(r) => format!("denied: {r}"),
        })
    }

    /// The text of a proposed plan, if known.
    pub fn plan_text(&self, id: &str) -> Option<String> {
        self.inner
            .lock()
            .unwrap()
            .plans
            .get(id)
            .map(|e| e.text.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builder(name: &str) -> AgentSpec {
        AgentSpec::new(name, Role::Builder, "test-model", 1000)
    }

    #[test]
    fn spawn_up_to_limit_then_rejects() {
        let swarm = Swarm::new(Limits::default());
        assert_eq!(swarm.limits().max_agents, 4);
        for i in 0..4 {
            assert!(swarm.spawn(builder(&format!("b{i}"))).is_ok());
        }
        let err = swarm.spawn(builder("b4")).unwrap_err();
        assert!(matches!(err, SwarmError::AgentLimit(4)));
        assert_eq!(swarm.len(), 4);
    }

    #[test]
    fn duplicate_name_rejected() {
        let swarm = Swarm::new(Limits::default());
        assert!(swarm.spawn(builder("dup")).is_ok());
        assert!(matches!(
            swarm.spawn(builder("dup")).unwrap_err(),
            SwarmError::DuplicateName(_)
        ));
    }

    #[test]
    fn task_graph_auto_unblocks_dependents() {
        let mut g = TaskGraph::new();
        let a = g.add_task("a");
        let b = g.add_task("b");
        assert!(g.add_dep(b, a));
        assert_eq!(g.ready_tasks(), vec![a]);
        assert!(g.complete_task(a));
        assert_eq!(g.ready_tasks(), vec![b]);
        assert!(!g.is_done(b));
        assert!(g.complete_task(b));
        assert!(g.ready_tasks().is_empty());
    }

    #[test]
    fn task_assignments_released_on_kill() {
        let swarm = Swarm::new(Limits::default());
        let a = swarm.spawn(builder("a")).unwrap();
        let t = swarm.graph().add_task("work");
        assert!(swarm.graph().assign(t, a));
        assert_eq!(swarm.graph().task(t).unwrap().assignee, Some(a));
        // Three identical errors kill the agent and free its task.
        for _ in 0..3 {
            let _ = swarm.record_error(a, "boom").unwrap();
        }
        assert_eq!(swarm.agent(a).unwrap().state, AgentState::Failed);
        assert_eq!(swarm.graph().task(t).unwrap().assignee, None);
    }

    #[test]
    fn token_budget_pauses_at_85_percent() {
        let swarm = Swarm::new(Limits::default());
        let a = swarm.spawn(builder("a")).unwrap();
        // Budget 1000, pause at 850.
        assert_eq!(swarm.add_tokens(a, 800).unwrap(), BudgetStatus::Ok);
        assert_eq!(swarm.agent(a).unwrap().state, AgentState::Running);
        assert_eq!(swarm.add_tokens(a, 60).unwrap(), BudgetStatus::Paused);
        assert_eq!(swarm.agent(a).unwrap().state, AgentState::Waiting);
    }

    #[test]
    fn kill_after_three_same_error_loops() {
        let swarm = Swarm::new(Limits::default());
        let a = swarm.spawn(builder("a")).unwrap();
        assert_eq!(
            swarm.record_error(a, "x").unwrap(),
            ErrorOutcome::Continue
        );
        assert_eq!(
            swarm.record_error(a, "x").unwrap(),
            ErrorOutcome::Continue
        );
        assert_eq!(swarm.record_error(a, "x").unwrap(), ErrorOutcome::Killed);
        assert_eq!(swarm.agent(a).unwrap().state, AgentState::Failed);
    }

    #[test]
    fn different_errors_reset_the_loop_counter() {
        let swarm = Swarm::new(Limits::default());
        let a = swarm.spawn(builder("a")).unwrap();
        let _ = swarm.record_error(a, "e1").unwrap();
        let _ = swarm.record_error(a, "e2").unwrap();
        let _ = swarm.record_error(a, "e1").unwrap();
        assert_eq!(
            swarm.agent(a).unwrap().state,
            AgentState::Running,
            "alternating errors must not accumulate"
        );
    }

    #[test]
    fn iteration_cap_stops_with_reflection_before() {
        let swarm = Swarm::new(Limits::default());
        let a = swarm.spawn(builder("a")).unwrap();
        for i in 1..8 {
            match swarm.before_retry(a).unwrap() {
                RetryDecision::Retry { reflection } => {
                    assert!(reflection.contains(&i.to_string()))
                }
                RetryDecision::Stop => panic!("stopped too early at {i}"),
            }
        }
        assert_eq!(swarm.before_retry(a).unwrap(), RetryDecision::Stop);
    }

    #[test]
    fn reviewer_ratio_is_one_per_four_builders() {
        let swarm = Swarm::new(Limits::default().with_max_agents(16));
        for i in 0..8 {
            swarm.spawn(builder(&format!("b{i}"))).unwrap();
        }
        swarm
            .spawn(AgentSpec::new("r0", Role::Reviewer, "m", 1000))
            .unwrap();
        swarm
            .spawn(AgentSpec::new("r1", Role::Reviewer, "m", 1000))
            .unwrap();
        let picked = swarm.reviewer_gate();
        assert_eq!(picked.len(), 2, "8 builders need 2 reviewers");
        assert!(picked.iter().all(|id| swarm
            .agent(*id)
            .unwrap()
            .spec
            .role
            == Role::Reviewer));
    }

    #[test]
    fn plan_gate_blocks_until_approved() {
        let gate = PlanGate::new();
        assert!(!gate.is_approved());
        let id = gate.propose("add caching layer");
        assert!(!gate.is_approved(), "a pending plan must not unblock");
        assert_eq!(gate.plan_text(&id).as_deref(), Some("add caching layer"));
        assert!(gate.approve(&id));
        assert!(gate.is_approved(), "an approved plan unblocks writes");
        assert_eq!(gate.status(&id).as_deref(), Some("approved"));
    }

    #[test]
    fn plan_gate_deny_keeps_blocked() {
        let gate = PlanGate::new();
        let id = gate.propose("risky plan");
        assert!(gate.deny(&id, "too risky"));
        assert!(!gate.is_approved());
        assert!(gate.status(&id).unwrap().starts_with("denied"));
    }

    #[test]
    fn steer_targets_one_agent() {
        let swarm = Swarm::new(Limits::default());
        let a = swarm.spawn(builder("a")).unwrap();
        let b = swarm.spawn(builder("b")).unwrap();
        swarm.steer(a, "focus on the parser").unwrap();
        let a_msgs = swarm.messages_for(a);
        assert_eq!(a_msgs.len(), 1);
        assert_eq!(a_msgs[0].kind, MessageKind::Steer);
        assert_eq!(a_msgs[0].from, None);
        assert!(swarm.messages_for(b).is_empty());
    }

    #[test]
    fn peer_messages_route_between_agents() {
        let swarm = Swarm::new(Limits::default());
        let a = swarm.spawn(builder("a")).unwrap();
        let b = swarm.spawn(builder("b")).unwrap();
        swarm.post_message(a, b, "review this").unwrap();
        let msgs = swarm.messages_for(b);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].kind, MessageKind::Peer);
        assert_eq!(msgs[0].from, Some(a));
        assert!(swarm.messages_for(a).is_empty());
    }
}

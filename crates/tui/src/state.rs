//! Application state types for the TUI.
//!
//! These are plain data structures owned by [`crate::App`]. They mirror the
//! concepts in the README layout spec: modes, dock state, jobs, todos, context
//! items, session tree, models, approvals, budget, and multi-agent panes.

use kaval_protocol::{JobState, StopReason, ToolSpec};

/// Interaction mode controlling how the engine treats the next turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Plan-only: propose steps, do not edit files.
    Plan,
    /// Edit: apply changes with approval gates.
    Edit,
    /// Auto: fully autonomous execution.
    Auto,
}

impl Mode {
    /// Cycles to the next mode in plan → edit → auto order.
    pub fn next(self) -> Self {
        match self {
            Mode::Plan => Mode::Edit,
            Mode::Edit => Mode::Auto,
            Mode::Auto => Mode::Plan,
        }
    }

    /// Lowercase label used in the footer/statusline.
    pub fn label(self) -> &'static str {
        match self {
            Mode::Plan => "plan",
            Mode::Edit => "edit",
            Mode::Auto => "auto",
        }
    }
}

/// Dock visibility/expansion state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockState {
    /// Dock hidden.
    Off,
    /// Two-row compact dock.
    Compact,
    /// Full expanded dock.
    Expanded,
}

impl DockState {
    /// Cycles off → compact → expanded → off.
    pub fn cycle(self) -> Self {
        match self {
            DockState::Off => DockState::Compact,
            DockState::Compact => DockState::Expanded,
            DockState::Expanded => DockState::Off,
        }
    }
}

/// A background job tracked by the engine.
#[derive(Debug, Clone)]
pub struct Job {
    /// Engine-assigned job id (e.g. `job-3` or a bare numeric id).
    pub id: String,
    /// Command line.
    pub command: String,
    /// Current lifecycle state.
    pub state: JobState,
    /// Elapsed age in seconds.
    pub age_secs: u64,
    /// Owning agent name.
    pub owner: String,
    /// Recent output tail lines.
    pub output: Vec<String>,
}

impl Job {
    /// The job id rendered as `job-N`, regardless of how the engine spelled it.
    ///
    /// A bare numeric id (`"3846"`) becomes `job-3846`; an id that already
    /// carries the `job-` prefix is returned unchanged.
    pub fn display_id(&self) -> String {
        if self.id.starts_with("job-") {
            self.id.clone()
        } else {
            format!("job-{}", self.id)
        }
    }

    /// Returns a short state glyph + word, e.g. `running`.
    ///
    /// The spinner glyph is only shown while the job is [`JobState::Running`];
    /// terminated jobs show a static ✓/✗ so no animation leaks into the row.
    pub fn state_label(&self) -> String {
        match &self.state {
            JobState::Running => "⠹ running".to_string(),
            JobState::Completed { exit_code } => format!("✓ done ({exit_code})"),
            JobState::Failed { exit_code } => format!("✗ failed ({exit_code})"),
        }
    }

    /// Whether the job is still running (and thus should animate).
    pub fn is_running(&self) -> bool {
        matches!(self.state, JobState::Running)
    }

    /// Exit code if the job has terminated.
    pub fn exit_code(&self) -> Option<i32> {
        match &self.state {
            JobState::Running => None,
            JobState::Completed { exit_code } | JobState::Failed { exit_code } => Some(*exit_code),
        }
    }
}

/// A single todo/task entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TodoState {
    /// Not started.
    Pending,
    /// In progress.
    Active,
    /// Completed.
    Done,
}

/// A todo item shown in the TASKS dock section.
#[derive(Debug, Clone)]
pub struct Todo {
    /// Task text.
    pub text: String,
    /// Current state.
    pub state: TodoState,
    /// Optional timing note (e.g. `done 38s`).
    pub note: Option<String>,
}

impl Todo {
    /// Checkbox + label rendering, e.g. `[x] Run tests`.
    pub fn render_line(&self) -> String {
        let mark = match self.state {
            TodoState::Pending => "[ ]",
            TodoState::Active => "[>]",
            TodoState::Done => "[x]",
        };
        match &self.note {
            Some(n) => format!("{mark} {}   ({n})", self.text),
            None => format!("{mark} {}", self.text),
        }
    }
}

/// A context-window row shown in the inspector: one kind of item, summed.
#[derive(Debug, Clone)]
pub struct ContextItem {
    /// Row label, e.g. `transcript`.
    pub label: String,
    /// How many context items the row aggregates.
    pub count: u32,
    /// Token total for those items.
    pub tokens: u64,
    /// Whether any of them is pinned.
    pub pinned: bool,
}

/// A node in the session tree.
#[derive(Debug, Clone)]
pub struct SessionNode {
    /// Node label.
    pub label: String,
    /// Child nodes.
    pub children: Vec<SessionNode>,
    /// Outcome note (e.g. `tests pass`).
    pub outcome: Option<String>,
    /// Whether this is the current node.
    pub current: bool,
}

/// A selectable model entry in the model picker.
#[derive(Debug, Clone)]
pub struct ModelEntry {
    /// Model id/name.
    pub name: String,
    /// Provider id.
    pub provider: String,
    /// Context window label, e.g. `128k`.
    pub context: String,
    /// Supports tool calls.
    pub tools: bool,
    /// Supports parallel tool calls.
    pub parallel: bool,
    /// Supports vision.
    pub vision: bool,
    /// Supports extended thinking.
    pub think: bool,
    /// Cost label, e.g. `free`, `$$`.
    pub cost: String,
    /// Whether the cached capability data is stale.
    pub stale: bool,
}

/// A pending approval request.
#[derive(Debug, Clone)]
pub struct ApprovalRequest {
    /// Approval id.
    pub id: String,
    /// Tool name.
    pub tool: String,
    /// Human summary of the action.
    pub summary: String,
    /// Risk tag, e.g. `workspace`, `network`.
    pub risk: String,
    /// Optional diff stats.
    pub diff: Option<(u32, u32)>,
}

/// Budget and usage tracking for the statusline.
#[derive(Debug, Clone)]
pub struct Budget {
    /// Dollars spent.
    pub spent: f64,
    /// Dollar cap (0 = unlimited).
    pub cap: f64,
    /// Token usage.
    pub tokens: u64,
    /// Token budget.
    pub token_budget: u64,
    /// Elapsed seconds.
    pub elapsed_secs: u64,
    /// Wall-clock cap in seconds (0 = none).
    pub time_cap_secs: u64,
    /// Whether budget mode is active.
    pub budget_mode: bool,
}

impl Budget {
    /// Fraction of the token budget consumed (0.0-1.0).
    pub fn token_frac(&self) -> f64 {
        if self.token_budget == 0 {
            0.0
        } else {
            (self.tokens as f64 / self.token_budget as f64).clamp(0.0, 1.0)
        }
    }

    /// Formats a dollar amount with two decimals.
    pub fn money(&self) -> String {
        format!("${:.2}", self.spent)
    }
}

/// Compact token count: exact below 1000, `1.2k` / `45k` / `1.3M` above.
pub fn format_tokens(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=9_999 => format!("{:.1}k", n as f64 / 1000.0),
        10_000..=999_999 => format!("{}k", n / 1000),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0),
    }
}

/// Per-agent lifecycle state used for the header glyph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentState {
    /// Actively running (animated spinner).
    Running,
    /// Waiting on a dependency (dim).
    Waiting,
    /// Needs approval (yellow).
    NeedsApproval,
    /// Completed successfully (green).
    Done,
    /// Failed or stuck (red).
    Failed,
}

impl AgentState {
    /// Header glyph for this state.
    pub fn glyph(self) -> &'static str {
        match self {
            AgentState::Running => "⠹",
            AgentState::Waiting => "○",
            AgentState::NeedsApproval => "?",
            AgentState::Done => "✓",
            AgentState::Failed => "✗",
        }
    }

    /// Lowercase label for this state.
    pub fn label(self) -> &'static str {
        match self {
            AgentState::Running => "running",
            AgentState::Waiting => "waiting",
            AgentState::NeedsApproval => "needs approval",
            AgentState::Done => "done",
            AgentState::Failed => "failed",
        }
    }
}

/// One entry in the swarm roster used to build grid panes from the engine's
/// live agent list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterEntry {
    /// Agent display name (matches the engine agent id used to tag events).
    pub name: String,
    /// Worktree path label shown in the pane footer.
    pub worktree: String,
    /// Token budget for this agent.
    pub token_budget: u64,
    /// Maximum iterations before the agent is stopped.
    pub max_iter: u32,
}

impl RosterEntry {
    /// Construct a roster entry.
    pub fn new(name: impl Into<String>, worktree: impl Into<String>, token_budget: u64, max_iter: u32) -> Self {
        Self { name: name.into(), worktree: worktree.into(), token_budget, max_iter }
    }
}

/// One pane in the multi-agent grid / swarm view.
#[derive(Debug, Clone)]
pub struct Pane {
    /// Agent display name.
    pub name: String,
    /// Lifecycle state.
    pub state: AgentState,
    /// Progress percent (0-100).
    pub progress: u8,
    /// Worktree path label.
    pub worktree: String,
    /// Recent stream lines.
    pub stream: Vec<String>,
    /// Tokens used.
    pub tokens: u64,
    /// Token budget for this pane.
    pub token_budget: u64,
    /// Current iteration.
    pub iter: u32,
    /// Max iterations.
    pub max_iter: u32,
    /// Cost in dollars.
    pub cost: f64,
    /// Whether the agent is paused.
    pub paused: bool,
    /// Spinner phase offset so panes don't animate in lockstep.
    pub spin_offset: u64,
}

impl Pane {
    /// Constructs a pane with sensible defaults.
    pub fn new(name: impl Into<String>) -> Self {
        Pane {
            name: name.into(),
            state: AgentState::Waiting,
            progress: 0,
            worktree: String::new(),
            stream: Vec::new(),
            tokens: 0,
            token_budget: 0,
            iter: 0,
            max_iter: 8,
            cost: 0.0,
            paused: false,
            spin_offset: 0,
        }
    }

    /// Formats `tokens/budget` for the footer.
    pub fn token_label(&self) -> String {
        format!("{}k/{}k", self.tokens / 1000, self.token_budget / 1000)
    }
}

/// A transcript entry rendered in the main scrollback.
#[derive(Debug, Clone)]
pub enum TranscriptLine {
    /// A user message.
    User(String),
    /// An assistant message.
    Assistant(String),
    /// A plan statement.
    Plan(String),
    /// A tool call line (done).
    ToolDone { name: String, detail: String },
    /// A tool call line (running).
    ToolRunning { id: String, name: String, detail: String },
    /// A plain system note.
    Note(String),
}

/// Result of handling an [`kaval_protocol::Op`]: an optional engine-bound op to forward.
///
/// The TUI never talks to the engine directly; it records intent here and the
/// host wires this back to the engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpOutcome {
    /// No outbound op.
    None,
    /// Forward this op to the engine.
    Send(kaval_protocol::Op),
    /// Forward several ops to the engine (e.g. one `Approve` per pending
    /// approval when the user resolves the whole modal at once).
    SendMany(Vec<kaval_protocol::Op>),
    /// A host-local action (the clipboard), which the host performs itself.
    Local(LocalOp),
}

/// An action the host performs locally, without involving the engine.
///
/// The TUI is a pure state machine, so it cannot touch the system clipboard
/// itself: it asks the host to do it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalOp {
    /// Copy this text to the system clipboard.
    Copy(String),
    /// Read the system clipboard and insert it into the prompt.
    Paste,
}

/// Static tool catalogue entry (for palette / spec display).
pub type Spec = ToolSpec;

/// The reason a turn ended, re-exported for convenience.
pub type Stop = StopReason;

/// Stage of the provider-connection (API key) flow.
///
/// `SelectProvider` shows the catalogue with a cursor; `EnterKey` collects
/// the secret for the chosen provider. The key is held in memory only and is
/// forwarded to the engine via [kaval_protocol::Op::SetApiKey] on submit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectState {
    /// Choosing a provider from the catalogue.
    SelectProvider,
    /// Typing an API key for `provider` into `key`.
    EnterKey {
        /// Provider id the key belongs to.
        provider: String,
        /// Key buffer typed so far.
        key: String,
    },
    /// Waiting for a browser (device code) login for `provider`.
    BrowserLogin {
        /// Provider id being signed in to.
        provider: String,
        /// Login URL shown once the engine has a device code.
        url: Option<String>,
        /// Short code to confirm on the login page.
        code: Option<String>,
        /// Status or error line under the link.
        message: String,
    },
}

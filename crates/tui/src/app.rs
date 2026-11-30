//! The [`App`] state machine: owns all TUI state and dispatches rendering.

use kaval_protocol::{Event, JobState, Op, StopReason};
use ratatui::Frame;

use crate::grid::{GridLayout, GridPreset};
use crate::keymap::{self, Action};
use crate::layout;
use crate::screens;
use crate::state::{
    AgentState, ApprovalRequest, Budget, ConnectState, ContextItem, DockState, Job, Mode,
    ModelEntry, OpOutcome, Pane, RosterEntry, SessionNode, Todo, TodoState, TranscriptLine,
};

/// Which overlay (modal / full-screen panel) is currently shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overlay {
    /// No overlay; main screen.
    None,
    /// Approval modal.
    Approval,
    /// Model picker.
    ModelPicker,
    /// Side-by-side diff viewer.
    Diff,
    /// Job monitor.
    Jobs,
    /// Context inspector.
    Context,
    /// Session tree.
    SessionTree,
    /// Command palette.
    Palette,
    /// Provider connection (API key) flow.
    Connect,
}

/// Which pane/region currently has focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    /// Prompt input.
    Prompt,
    /// Transcript scrollback.
    Transcript,
    /// A specific agent pane (index).
    Pane(usize),
}

/// The top-level application state.
#[derive(Debug, Clone)]
pub struct App {
    /// Interaction mode.
    pub mode: Mode,
    /// Dock visibility state.
    pub dock: DockState,
    /// Current focus target.
    pub focus: Focus,
    /// Multi-agent panes.
    pub panes: Vec<Pane>,
    /// Transcript buffer.
    pub transcript: Vec<TranscriptLine>,
    /// Background jobs.
    pub jobs: Vec<Job>,
    /// Todo list.
    pub todos: Vec<Todo>,
    /// Context-window items.
    pub context: Vec<ContextItem>,
    /// Session tree roots.
    pub sessions: Vec<SessionNode>,
    /// Available models.
    pub models: Vec<ModelEntry>,
    /// Provider filter string for the model picker.
    pub model_filter: String,
    /// Whether the model list is stale.
    pub models_stale: bool,
    /// Pending approval queue.
    pub approvals: Vec<ApprovalRequest>,
    /// Budget/usage.
    pub budget: Budget,
    /// Active model name reported by the engine (empty until the first `Stats`).
    pub model: String,
    /// Context-window usage percentage reported by the engine (0-100).
    pub ctx_pct: u8,
    /// Active overlay.
    pub overlay: Overlay,
    /// Whether the swarm/grid view is active.
    pub swarm: bool,
    /// Grid layout preset.
    pub preset: GridPreset,
    /// Index of the zoomed pane, if any.
    pub zoom: Option<usize>,
    /// Prompt input buffer.
    pub prompt: String,
    /// Spinner tick counter (advanced by [`App::tick`]).
    pub tick: u64,
    /// Current diff file label.
    pub diff_file: String,
    /// Diff left lines.
    pub diff_left: Vec<String>,
    /// Diff right lines.
    pub diff_right: Vec<String>,
    /// Optional status error banner.
    pub error: Option<String>,
    /// Whether polling is paused.
    pub polling_paused: bool,
    /// Palette filter text.
    pub palette_query: String,
    /// Known providers and whether each already has a key configured.
    pub providers: Vec<kaval_protocol::ProviderInfo>,
    /// Current stage of the provider-connection flow.
    pub connect: ConnectState,
    /// Cursor index into the provider catalogue (SelectProvider stage).
    pub connect_cursor: usize,
    /// Transcript scrollback offset in visual lines from the bottom.
    ///
    /// `0` means "follow": the newest output stays in view as it arrives.
    pub scroll: u16,
    /// Provider the engine is configured with (shown in the app bar).
    pub provider: String,
    /// Whether a turn is currently running in the engine.
    pub busy: bool,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    /// Creates an empty application in plan mode with the dock expanded.
    pub fn new() -> Self {
        App {
            mode: Mode::Plan,
            dock: DockState::Expanded,
            focus: Focus::Prompt,
            panes: Vec::new(),
            transcript: Vec::new(),
            jobs: Vec::new(),
            todos: Vec::new(),
            context: Vec::new(),
            sessions: Vec::new(),
            models: Vec::new(),
            model_filter: String::new(),
            models_stale: false,
            approvals: Vec::new(),
            budget: Budget {
                spent: 0.0,
                cap: 0.0,
                tokens: 0,
                token_budget: 128_000,
                elapsed_secs: 0,
                time_cap_secs: 0,
                budget_mode: false,
            },
            model: String::new(),
            ctx_pct: 0,
            overlay: Overlay::None,
            swarm: false,
            preset: GridPreset::TwoCol,
            zoom: None,
            prompt: String::new(),
            tick: 0,
            diff_file: String::new(),
            diff_left: Vec::new(),
            diff_right: Vec::new(),
            error: None,
            polling_paused: false,
            palette_query: String::new(),
            providers: Vec::new(),
            connect: ConnectState::SelectProvider,
            connect_cursor: 0,
            scroll: 0,
            provider: String::new(),
            busy: false,
        }
    }

    /// Handles a protocol [`Event`], folding it into state.
    pub fn handle_event(&mut self, event: Event) {
        // New output pulls the viewport back to the tail.
        self.scroll = 0;
        // The engine's own (untagged) output is the lead agent's work: mirror
        // it into the lead pane so the swarm grid is never blank for it.
        if matches!(
            event,
            Event::TextDelta { .. }
                | Event::ToolStarted { .. }
                | Event::ToolFinished { .. }
                | Event::TurnComplete { .. }
                | Event::Stats { .. }
        ) && self.panes.iter().any(|p| p.name == "lead")
        {
            self.route_to_pane("lead", event.clone());
        }
        match event {
            Event::TextDelta { text } => {
                self.push_assistant_delta(&text);
            }
            Event::ToolStarted { id, name } => {
                self.transcript.push(TranscriptLine::ToolRunning {
                    id,
                    name,
                    detail: String::new(),
                });
            }
            Event::ToolFinished { id, output } => {
                // Pair by id: parallel calls finish in any order.
                let pos = self.transcript.iter().rposition(
                    |l| matches!(l, TranscriptLine::ToolRunning { id: rid, .. } if *rid == id),
                );
                match pos {
                    Some(i) => {
                        let name = match &self.transcript[i] {
                            TranscriptLine::ToolRunning { name, .. } => name.clone(),
                            _ => "tool".to_string(),
                        };
                        self.transcript[i] = TranscriptLine::ToolDone { name, detail: output };
                    }
                    None => self.transcript.push(TranscriptLine::ToolDone {
                        name: "tool".to_string(),
                        detail: output,
                    }),
                }
            }
            Event::ApprovalNeeded { id, tool, summary } => {
                self.approvals.push(ApprovalRequest {
                    id,
                    tool,
                    summary,
                    risk: "workspace".to_string(),
                    diff: None,
                });
                self.overlay = Overlay::Approval;
                if let Some(p) = self.panes.iter_mut().find(|p| p.state == AgentState::Running) {
                    p.state = AgentState::NeedsApproval;
                }
            }
            Event::TurnComplete { stop } => {
                self.finish_turn(stop);
            }
            Event::JobStarted { id, command } => {
                self.start_job(&id, command);
            }
            Event::JobUpdated { id, state } => {
                self.update_job(&id, state);
            }
            Event::Stats {
                model,
                ctx_pct,
                cost_usd,
                tokens,
                running_jobs,
            } => {
                self.apply_stats(model, ctx_pct, cost_usd, tokens, running_jobs);
            }
            Event::Agent { agent, event } => {
                if self.panes.iter().any(|p| p.name == agent) {
                    self.route_to_pane(&agent, *event);
                } else {
                    // No pane for this agent (grid not built yet): fall back to
                    // the global handler so the event is not silently dropped.
                    self.handle_event(*event);
                }
            }
            Event::Providers { providers } => {
                self.providers = providers;
            }
            Event::Models { models, stale } => {
                self.apply_models(models, stale);
            }
            Event::Context { items, total_tokens: _, budget_tokens } => {
                self.apply_context(items, budget_tokens);
            }
            Event::SessionTree { branches } => {
                self.apply_session_tree(&branches);
            }
        }
    }

    /// Replaces the context-inspector rows with the engine's snapshot.
    ///
    /// The token budget comes from the same snapshot so the screen measures
    /// the window against the limit the engine is actually enforcing.
    fn apply_context(&mut self, items: Vec<kaval_protocol::ContextItemInfo>, budget_tokens: u64) {
        self.context = items
            .into_iter()
            .map(|i| crate::state::ContextItem {
                label: i.label,
                count: i.count,
                tokens: i.tokens,
                pinned: i.pinned,
            })
            .collect();
        if budget_tokens > 0 {
            self.budget.token_budget = budget_tokens;
        }
    }

    /// Rebuilds the session tree from the engine's branch snapshot.
    ///
    /// Branches are reported flat (each with its parent), so they are nested
    /// here: the root branch is the trunk and every fork hangs off its parent.
    fn apply_session_tree(&mut self, branches: &[kaval_protocol::BranchInfo]) {
        fn node(branches: &[kaval_protocol::BranchInfo], b: &kaval_protocol::BranchInfo) -> SessionNode {
            let mut label = if b.parent.is_none() {
                "main".to_string()
            } else {
                format!("branch-{}", b.id)
            };
            label.push_str(&format!(
                "  {}",
                crate::screens::count(b.events as usize, "event")
            ));
            if let Some(at) = b.fork_at {
                label.push_str(&format!(" from event-{at}"));
            }
            SessionNode {
                label,
                children: branches
                    .iter()
                    .filter(|c| c.parent == Some(b.id))
                    .map(|c| node(branches, c))
                    .collect(),
                outcome: b.last_stop.as_ref().map(outcome_label),
                current: b.head,
            }
        }
        self.sessions = branches
            .iter()
            .filter(|b| b.parent.is_none())
            .map(|b| node(branches, b))
            .collect();
    }

    /// Replaces the model-picker list with the engine's snapshot.
    fn apply_models(&mut self, models: Vec<kaval_protocol::ModelSummary>, stale: bool) {
        self.models = models
            .into_iter()
            .map(|m| crate::state::ModelEntry {
                name: m.id,
                provider: m.provider,
                context: m
                    .context_window
                    .map(|c| crate::state::format_tokens(u64::from(c)))
                    .unwrap_or_else(|| "?".to_string()),
                tools: m.tools,
                parallel: m.parallel,
                vision: m.vision,
                think: m.reasoning,
                cost: m.cost,
                stale,
            })
            .collect();
        self.models_stale = stale;
    }

    /// Folds an [`Event::Stats`] snapshot into the header/budget state.
    ///
    /// The model name and context percentage are stored verbatim; cost and the
    /// token total update the budget; the running-job count is recorded so the
    /// header/statusline can show it without re-scanning the job list.
    fn apply_stats(
        &mut self,
        model: String,
        ctx_pct: u8,
        cost_usd: f64,
        tokens: u64,
        _running_jobs: u32,
    ) {
        if !model.is_empty() {
            self.model = model;
        }
        self.ctx_pct = ctx_pct.min(100);
        self.budget.spent = cost_usd;
        self.budget.tokens = tokens;
    }

    /// Rebuild the swarm panes from the engine's agent roster.
    ///
    /// One pane is created per roster entry, in order (the lead is first, so it
    /// lands in pane 1). Existing per-pane stream/state is preserved for agents
    /// that remain across roster syncs.
    pub fn set_swarm_roster(&mut self, entries: &[RosterEntry]) {
        let existing: std::collections::HashMap<String, Pane> =
            self.panes.iter().map(|p| (p.name.clone(), p.clone())).collect();
        let mut panes = Vec::with_capacity(entries.len());
        for e in entries {
            let mut pane = existing
                .get(&e.name)
                .cloned()
                .unwrap_or_else(|| Pane::new(e.name.clone()));
            pane.name = e.name.clone();
            pane.worktree = e.worktree.clone();
            pane.token_budget = e.token_budget;
            pane.max_iter = e.max_iter;
            panes.push(pane);
        }
        self.panes = panes;
    }

    /// Route a sub-agent event to the pane whose name matches `agent`.
    ///
    /// Updates only that pane's stream/state/progress/tokens from the wrapped
    /// event. Nested [`Event::Agent`] values are routed to their own agent pane
    /// when one exists. Returns `true` if a matching pane was found.
    fn route_to_pane(&mut self, agent: &str, event: Event) -> bool {
        if let Event::Agent { agent: inner, event: inner_event } = event {
            let inner_event = *inner_event;
            let target = if inner != agent && self.panes.iter().any(|p| p.name == inner) {
                inner
            } else {
                agent.to_string()
            };
            return self.route_to_pane(&target, inner_event);
        }
        let Some(idx) = self.panes.iter().position(|p| p.name == agent) else {
            return false;
        };
        let pane = &mut self.panes[idx];
        match event {
            Event::TextDelta { text } => {
                pane.stream.push(text);
                pane.state = AgentState::Running;
            }
            Event::ToolStarted { name, .. } => {
                pane.stream.push(format!("\u{2192} {name}"));
                pane.state = AgentState::Running;
            }
            Event::ToolFinished { output, .. } => {
                pane.stream.push(format!("\u{2713} {output}"));
            }
            Event::ApprovalNeeded { .. } => {
                pane.state = AgentState::NeedsApproval;
            }
            Event::TurnComplete { stop } => {
                pane.state = match stop {
                    StopReason::Error(_) => AgentState::Failed,
                    _ => AgentState::Done,
                };
                pane.progress = 100;
            }
            Event::Stats { tokens, .. } => {
                pane.tokens = tokens;
            }
            Event::JobUpdated { .. } | Event::JobStarted { .. } => {}
            Event::Agent { .. } => unreachable!("nested agent handled above"),
            Event::Providers { providers } => {
                self.providers = providers;
            }
            Event::Models { models, stale } => {
                self.apply_models(models, stale);
            }
            // Global snapshots, not per-agent stream content.
            Event::Context { .. } | Event::SessionTree { .. } => {}
        }
        true
    }

    fn push_assistant_delta(&mut self, text: &str) {
        if let Some(TranscriptLine::Assistant(buf)) = self.transcript.last_mut() {
            buf.push_str(text);
        } else {
            self.transcript.push(TranscriptLine::Assistant(text.to_string()));
        }
    }

    fn finish_turn(&mut self, stop: StopReason) {
        match stop {
            StopReason::Cancelled => {
                self.transcript.push(TranscriptLine::Note("cancelled".to_string()));
            }
            StopReason::Error(e) => {
                self.error = Some(e);
            }
            _ => {}
        }
        for p in &mut self.panes {
            if p.state == AgentState::Running {
                p.state = AgentState::Done;
            }
        }
    }

    fn start_job(&mut self, id: &str, command: String) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) {
            job.command = command;
        } else {
            self.jobs.push(Job {
                id: id.to_string(),
                command,
                state: JobState::Running,
                age_secs: 0,
                owner: "lead".to_string(),
                output: Vec::new(),
            });
        }
    }

    fn update_job(&mut self, id: &str, state: JobState) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) {
            job.state = state;
        } else {
            self.jobs.push(Job {
                id: id.to_string(),
                command: id.to_string(),
                state,
                age_secs: 0,
                owner: "lead".to_string(),
                output: Vec::new(),
            });
        }
    }

    /// Handles a UI [`Action`], mutating state and returning any op to forward.
    pub fn handle_action(&mut self, action: Action) -> OpOutcome {
        match action {
            Action::CycleDock => {
                self.dock = self.dock.cycle();
                OpOutcome::None
            }
            Action::ToggleSwarm => {
                self.swarm = !self.swarm;
                if !self.swarm {
                    self.zoom = None;
                }
                OpOutcome::None
            }
            Action::OpenJobs => {
                self.overlay = Overlay::Jobs;
                OpOutcome::None
            }
            Action::OpenContext => {
                self.overlay = Overlay::Context;
                OpOutcome::None
            }
            Action::OpenSessionTree => {
                self.overlay = Overlay::SessionTree;
                OpOutcome::None
            }
            Action::OpenPalette => {
                self.overlay = Overlay::Palette;
                self.palette_query.clear();
                OpOutcome::None
            }
            Action::OpenModelPicker => {
                self.overlay = Overlay::ModelPicker;
                OpOutcome::None
            }
            Action::OpenConnect => {
                self.overlay = Overlay::Connect;
                self.connect = ConnectState::SelectProvider;
                self.connect_cursor = 0;
                OpOutcome::None
            }
            Action::FocusNext => {
                self.focus = self.next_focus();
                OpOutcome::None
            }
            Action::FocusPrev => {
                self.focus = self.prev_focus();
                OpOutcome::None
            }
            Action::CycleMode => {
                self.mode = self.mode.next();
                OpOutcome::None
            }
            Action::Cancel => {
                if self.overlay != Overlay::None {
                    self.overlay = Overlay::None;
                    OpOutcome::None
                } else {
                    OpOutcome::Send(Op::Cancel)
                }
            }
            Action::CloseOverlay => {
                self.overlay = Overlay::None;
                OpOutcome::None
            }
            Action::JumpPane(n) => {
                if n >= 1 && n <= self.panes.len() {
                    self.focus = Focus::Pane(n - 1);
                }
                OpOutcome::None
            }
            Action::Zoom => {
                if self.swarm {
                    self.zoom = match self.zoom {
                        Some(_) => None,
                        None => Some(self.focused_pane_index()),
                    };
                }
                OpOutcome::None
            }
            Action::LayoutNext => {
                self.preset = self.preset.next();
                OpOutcome::None
            }
            Action::LayoutPrev => {
                let all = GridPreset::ALL;
                let idx = all.iter().position(|p| *p == self.preset).unwrap_or(0);
                self.preset = all[(idx + all.len() - 1) % all.len()];
                OpOutcome::None
            }
            Action::Kill => {
                if let Focus::Pane(i) = self.focus {
                    if let Some(p) = self.panes.get_mut(i) {
                        p.state = AgentState::Failed;
                    }
                }
                OpOutcome::None
            }
            Action::Pause => {
                if let Focus::Pane(i) = self.focus {
                    if let Some(p) = self.panes.get_mut(i) {
                        p.paused = !p.paused;
                    }
                }
                OpOutcome::None
            }
            Action::Char(c) => {
                if self.overlay == Overlay::Palette {
                    self.palette_query.push(c);
                } else {
                    self.prompt.push(c);
                }
                OpOutcome::None
            }
            Action::Backspace => {
                if self.overlay == Overlay::Palette {
                    self.palette_query.pop();
                } else {
                    self.prompt.pop();
                }
                OpOutcome::None
            }
            Action::Submit if self.overlay == Overlay::Palette => {
                // Run the best match; never forward palette text to the model.
                let query = std::mem::take(&mut self.palette_query);
                self.overlay = Overlay::None;
                match crate::screens::palette::resolve(&query) {
                    Some(action) => self.handle_action(action),
                    None => OpOutcome::None,
                }
            }
            Action::Submit => {
                // One turn at a time: keep the draft instead of dropping it.
                if self.busy {
                    self.transcript.push(TranscriptLine::Note(
                        "still working — esc cancels the current turn".to_string(),
                    ));
                    return OpOutcome::None;
                }
                let text = std::mem::take(&mut self.prompt);
                if !text.trim().is_empty() {
                    self.transcript.push(TranscriptLine::User(text.clone()));
                    OpOutcome::Send(Op::SendUserMessage { text })
                } else {
                    OpOutcome::None
                }
            }
            Action::ScrollUp => {
                self.scroll = self.scroll.saturating_add(5);
                OpOutcome::None
            }
            Action::ScrollDown => {
                self.scroll = self.scroll.saturating_sub(5);
                OpOutcome::None
            }
            Action::ScrollTop => {
                self.scroll = u16::MAX;
                OpOutcome::None
            }
            Action::ScrollEnd => {
                self.scroll = 0;
                OpOutcome::None
            }
            Action::None => OpOutcome::None,
        }
    }

    /// Handles a raw key event, returning any op to forward to the engine.
    ///
    /// When the approval modal is open, `y` approves and `n` denies every
    /// pending request, closing the modal.
    pub fn handle_key(&mut self, key: crossterm::event::KeyEvent) -> OpOutcome {
        // Windows reports a release event after every press. Acting on both
        // would insert each character twice and fire every hotkey twice.
        if key.kind == crossterm::event::KeyEventKind::Release {
            return OpOutcome::None;
        }
        if self.overlay == Overlay::Approval {
            match key.code {
                crossterm::event::KeyCode::Char('y') => return self.resolve_approvals(true),
                crossterm::event::KeyCode::Char('n') => return self.resolve_approvals(false),
                _ => {}
            }
        }
        if self.overlay == Overlay::Connect {
            return self.handle_connect_key(key);
        }
        let overlay_open = self.overlay != Overlay::None;
        let mut action = keymap::map(key, overlay_open);
        // Pane hotkeys (z x p [ ] 1-4) only apply in the swarm grid with an empty
        // prompt; everywhere else those keys are ordinary text.
        let plain = !key.modifiers.intersects(
            crossterm::event::KeyModifiers::CONTROL | crossterm::event::KeyModifiers::ALT,
        );
        if plain && !(self.swarm && self.prompt.is_empty() && !overlay_open) {
            if let crossterm::event::KeyCode::Char(c) = key.code {
                action = Action::Char(c);
            }
        }
        self.handle_action(action)
    }

    /// Handles raw keys while the provider-connection overlay is open.
    ///
    /// In `SelectProvider`, Up/Down move the cursor and Enter descends into
    /// `EnterKey`. In `EnterKey`, printable chars append to the key buffer,
    /// Backspace pops, Enter emits [`Op::SetApiKey`] and closes the overlay,
    /// and Esc returns to `SelectProvider`. Esc in `SelectProvider` closes.
    fn handle_connect_key(&mut self, key: crossterm::event::KeyEvent) -> OpOutcome {
        use crossterm::event::KeyCode;
        let in_key = matches!(self.connect, ConnectState::EnterKey { .. });
        if key.code == KeyCode::Esc {
            if in_key {
                self.connect = ConnectState::SelectProvider;
            } else {
                self.overlay = Overlay::None;
            }
            return OpOutcome::None;
        }
        if !in_key {
            return match key.code {
                KeyCode::Up => {
                    self.connect_cursor = self.connect_cursor.saturating_sub(1);
                    OpOutcome::None
                }
                KeyCode::Down => {
                    let n = screens::connect::catalogue().len();
                    if n > 0 {
                        self.connect_cursor = (self.connect_cursor + 1) % n;
                    }
                    OpOutcome::None
                }
                KeyCode::Enter => {
                    let id = screens::connect::catalogue()
                        .get(self.connect_cursor)
                        .map(|p| p.id)
                        .unwrap_or("")
                        .to_string();
                    self.connect = ConnectState::EnterKey { provider: id, key: String::new() };
                    OpOutcome::None
                }
                _ => OpOutcome::None,
            };
        }
        match key.code {
            KeyCode::Char(c) => {
                if let ConnectState::EnterKey { key, .. } = &mut self.connect {
                    key.push(c);
                }
                OpOutcome::None
            }
            KeyCode::Backspace => {
                if let ConnectState::EnterKey { key, .. } = &mut self.connect {
                    key.pop();
                }
                OpOutcome::None
            }
            KeyCode::Enter => {
                let op = match &self.connect {
                    ConnectState::EnterKey { provider, key } => Op::SetApiKey {
                        provider: provider.clone(),
                        api_key: key.clone(),
                    },
                    ConnectState::SelectProvider => Op::Cancel,
                };
                self.overlay = Overlay::None;
                OpOutcome::Send(op)
            }
            _ => OpOutcome::None,
        }
    }

    /// Approve or deny every pending approval, closing the modal.
    ///
    /// Returns one `Op::Approve` per affected request: a single `Send` when
    /// only one is pending, otherwise `SendMany`.
    fn resolve_approvals(&mut self, allow: bool) -> OpOutcome {
        if self.approvals.is_empty() {
            self.overlay = Overlay::None;
            return OpOutcome::None;
        }
        let ops: Vec<Op> = self
            .approvals
            .drain(..)
            .map(|a| Op::Approve { id: a.id, allow })
            .collect();
        self.overlay = Overlay::None;
        for p in &mut self.panes {
            if p.state == AgentState::NeedsApproval {
                p.state = AgentState::Running;
            }
        }
        if ops.len() == 1 {
            OpOutcome::Send(ops.into_iter().next().expect("one op"))
        } else {
            OpOutcome::SendMany(ops)
        }
    }

    /// Convenience: handle an [`Op`] the host wants to reflect (e.g. echo).
    pub fn handle_op(&mut self, op: Op) -> OpOutcome {
        match op {
            Op::SendUserMessage { text } => {
                self.transcript.push(TranscriptLine::User(text.clone()));
                OpOutcome::Send(Op::SendUserMessage { text })
            }
            other => OpOutcome::Send(other),
        }
    }

    /// Advances animation by one frame. Call at up to 30 fps.
    ///
    /// Only the spinner phase advances; at most one spinner is shown per pane.
    pub fn tick(&mut self) {
        self.tick = self.tick.wrapping_add(1);
    }

    /// Advances the wall-clock counters by one real second (session timer and
    /// running-job ages). Separate from [`App::tick`], which is the ~30 Hz
    /// animation frame and must not drive clocks.
    pub fn clock_tick(&mut self) {
        self.budget.elapsed_secs = self.budget.elapsed_secs.saturating_add(1);
        for j in &mut self.jobs {
            if matches!(j.state, JobState::Running) {
                j.age_secs = j.age_secs.saturating_add(1);
            }
        }
    }

    /// Renders the current screen into `frame`.
    pub fn render(&self, frame: &mut Frame) {
        let area = frame.area();
        match self.overlay {
            Overlay::None => {
                if self.swarm {
                    screens::swarm::render(self, frame, area);
                } else {
                    screens::main::render(self, frame, area);
                }
            }
            Overlay::Approval => screens::approval::render(self, frame, area),
            Overlay::ModelPicker => screens::model_picker::render(self, frame, area),
            Overlay::Diff => screens::diff::render(self, frame, area),
            Overlay::Jobs => screens::jobs::render(self, frame, area),
            Overlay::Context => screens::context::render(self, frame, area),
            Overlay::SessionTree => screens::session_tree::render(self, frame, area),
            Overlay::Palette => screens::palette::render(self, frame, area),
            Overlay::Connect => screens::connect::render(self, frame, area),
        }
    }

    fn next_focus(&self) -> Focus {
        match self.focus {
            Focus::Prompt => Focus::Transcript,
            Focus::Transcript => {
                if self.panes.is_empty() {
                    Focus::Prompt
                } else {
                    Focus::Pane(0)
                }
            }
            Focus::Pane(i) => {
                if i + 1 < self.panes.len() {
                    Focus::Pane(i + 1)
                } else {
                    Focus::Prompt
                }
            }
        }
    }

    fn prev_focus(&self) -> Focus {
        match self.focus {
            Focus::Prompt => {
                if self.panes.is_empty() {
                    Focus::Prompt
                } else {
                    Focus::Pane(self.panes.len() - 1)
                }
            }
            Focus::Transcript => Focus::Prompt,
            Focus::Pane(0) => Focus::Transcript,
            Focus::Pane(i) => Focus::Pane(i - 1),
        }
    }

    fn focused_pane_index(&self) -> usize {
        match self.focus {
            Focus::Pane(i) => i,
            _ => 0,
        }
    }

    /// Computes the grid layout for the current swarm state and terminal size.
    pub fn grid_layout(&self, area: ratatui::layout::Rect) -> GridLayout {
        let visible = self.visible_panes();
        crate::grid::compute(area, visible.len(), self.preset, area.width, area.height)
    }

    /// Returns the panes to display, honoring zoom.
    pub fn visible_panes(&self) -> Vec<&Pane> {
        if let Some(i) = self.zoom {
            if let Some(p) = self.panes.get(i) {
                return vec![p];
            }
        }
        self.panes.iter().collect()
    }

    /// Total number of running jobs.
    pub fn running_jobs(&self) -> usize {
        self.jobs.iter().filter(|j| matches!(j.state, JobState::Running)).count()
    }

    /// Number of completed todos.
    pub fn done_todos(&self) -> usize {
        self.todos.iter().filter(|t| t.state == TodoState::Done).count()
    }

    /// Total context size in tokens, as reported by the inspector.
    pub fn context_tokens(&self) -> u64 {
        self.context.iter().map(|c| c.tokens).sum()
    }

    /// `true` when the dock has any content to show.
    pub fn dock_has_content(&self) -> bool {
        !self.todos.is_empty()
            || !self.transcript.is_empty()
            || !self.jobs.is_empty()
            || self.running_jobs() > 0
    }
}

/// Short result label for a branch's most recent turn, used by the session
/// tree (a check for a clean finish, a cross for a failure, a bar for cancel).
fn outcome_label(stop: &StopReason) -> String {
    match stop {
        StopReason::EndTurn => "\u{2713} done".to_string(),
        StopReason::MaxIterations => "\u{2717} max iterations".to_string(),
        StopReason::Cancelled => "\u{2298} cancelled".to_string(),
        StopReason::Error(_) => "\u{2717} failed".to_string(),
    }
}

/// Re-export the row-budget helper for callers/tests.
pub use layout::main_bands;

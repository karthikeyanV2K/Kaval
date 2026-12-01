//! The [`App`] state machine: owns all TUI state and dispatches rendering.

use std::cell::{Cell, RefCell};

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use kaval_protocol::{Event, JobState, Op, StopReason};
use ratatui::layout::{Position, Rect};
use ratatui::Frame;
use unicode_width::UnicodeWidthChar;

use crate::grid::{GridLayout, GridPreset};
use crate::keymap::{self, Action};
use crate::layout;
use crate::screens;
use crate::state::{
    AgentState, ApprovalRequest, Budget, ConnectState, ContextItem, DockState, Job, LocalOp, Mode,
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

/// Rectangles recorded during the last render, used for mouse hit-testing.
///
/// `render` takes `&self` (the CLI hands it to `terminal.draw`), so the cache
/// lives in a [`Cell`] and is refreshed on every frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HitLayout {
    /// Whole terminal area.
    pub area: Rect,
    /// Transcript scrollback region.
    pub transcript: Rect,
    /// Monitor dock region.
    pub dock: Rect,
    /// Outer prompt panel.
    pub prompt: Rect,
    /// Prompt text area (inside the border and padding).
    pub prompt_inner: Rect,
    /// Statusline region.
    pub footer: Rect,
    /// Open overlay's inner area.
    pub overlay: Rect,
    /// Clickable rows inside an overlay list.
    pub overlay_list: Rect,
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
    /// Age of the model list in seconds (for the "fetched N ago" label).
    pub models_age_secs: Option<u64>,
    /// Selected provider chip in the model picker (0 = all).
    pub model_provider_chip: usize,
    /// Pending approval queue.
    pub approvals: Vec<ApprovalRequest>,
    /// Cursor row in the approval queue.
    pub approval_cursor: usize,
    /// One tick per pending approval; `y` approves exactly the ticked rows.
    pub approval_checked: Vec<bool>,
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
    /// Cursor position in [`App::prompt`], as a byte index on a char boundary.
    pub prompt_cursor: usize,
    /// Submitted prompts, oldest first, recalled with Up/Down.
    pub history: Vec<String>,
    /// Index into [`App::history`] while browsing; `None` means the live draft.
    pub history_pos: Option<usize>,
    /// Draft saved when history browsing started.
    history_draft: String,
    /// Highlighted row in the filtered command palette.
    pub palette_cursor: usize,
    /// Highlighted row in the filtered model picker.
    pub model_cursor: usize,
    /// Scroll offset (in rows) for non-interactive overlays.
    pub overlay_scroll: u16,
    /// Layout recorded by the last render for mouse handling.
    hit: Cell<HitLayout>,
    /// Agent pane rectangles from the last render, paired with their pane index.
    pane_hits: RefCell<Vec<(usize, Rect)>>,
    /// Transcript rows from the last render: screen row and the text on it.
    transcript_rows: RefCell<Vec<(u16, String)>>,
    /// Horizontal prompt scroll in columns, recorded by the last render.
    prompt_scroll: Cell<u16>,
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
    /// Working directory shown in the app bar (set by the host).
    pub cwd: String,
    /// Current git branch shown in the app bar (set by the host).
    pub branch: String,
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
            models_age_secs: None,
            model_provider_chip: 0,
            approvals: Vec::new(),
            approval_cursor: 0,
            approval_checked: Vec::new(),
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
            prompt_cursor: 0,
            history: Vec::new(),
            history_pos: None,
            history_draft: String::new(),
            palette_cursor: 0,
            model_cursor: 0,
            overlay_scroll: 0,
            hit: Cell::new(HitLayout::default()),
            pane_hits: RefCell::new(Vec::new()),
            transcript_rows: RefCell::new(Vec::new()),
            prompt_scroll: Cell::new(0),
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
            cwd: String::new(),
            branch: String::new(),
            busy: false,
        }
    }

    // -----------------------------------------------------------------------
    // Render-recorded layout (mouse hit-testing)
    // -----------------------------------------------------------------------

    /// The hit rectangles recorded by the last rendered frame.
    pub fn hit_layout(&self) -> HitLayout {
        self.hit.get()
    }

    /// Records the whole terminal area for the current frame.
    pub fn set_hit_area(&self, area: Rect) {
        let mut hit = self.hit.get();
        hit.area = area;
        self.hit.set(hit);
    }

    /// Records the main-screen bands.
    pub fn set_bands(&self, bands: layout::MainBands) {
        let mut hit = self.hit.get();
        hit.transcript = bands.transcript;
        hit.dock = bands.dock;
        hit.prompt = bands.prompt;
        hit.footer = bands.footer;
        self.hit.set(hit);
    }

    /// Records the prompt text area inside its panel.
    pub fn set_prompt_inner(&self, inner: Rect) {
        let mut hit = self.hit.get();
        hit.prompt_inner = inner;
        self.hit.set(hit);
    }

    /// Records the open overlay's inner and clickable-list rectangles.
    pub fn set_overlay_hit(&self, inner: Rect, list: Rect) {
        let mut hit = self.hit.get();
        hit.overlay = inner;
        hit.overlay_list = list;
        self.hit.set(hit);
    }

    /// Clears the pane rectangles at the start of a frame.
    pub fn clear_pane_hits(&self) {
        self.pane_hits.borrow_mut().clear();
    }

    /// Appends one pane rectangle, paired with the pane's real index.
    pub fn push_pane_hit(&self, index: usize, rect: Rect) {
        self.pane_hits.borrow_mut().push((index, rect));
    }

    /// Rectangles of the visible agent panes from the last render.
    pub fn pane_hits(&self) -> Vec<(usize, Rect)> {
        self.pane_hits.borrow().clone()
    }

    /// Clears the transcript row cache at the start of a frame.
    pub fn clear_transcript_rows(&self) {
        self.transcript_rows.borrow_mut().clear();
    }

    /// Records the text shown on a transcript row (screen row).
    pub fn push_transcript_row(&self, row: u16, text: &str) {
        self.transcript_rows.borrow_mut().push((row, text.to_string()));
    }

    /// The text on the transcript row at `row`, if any.
    pub fn transcript_row_at(&self, row: u16) -> Option<String> {
        self.transcript_rows
            .borrow()
            .iter()
            .find(|(r, _)| *r == row)
            .map(|(_, text)| text.clone())
    }

    /// Records the horizontal prompt scroll used by the last render.
    pub fn set_prompt_scroll(&self, cols: u16) {
        self.prompt_scroll.set(cols);
    }

    /// Horizontal prompt scroll (columns) from the last render.
    pub fn prompt_scroll(&self) -> u16 {
        self.prompt_scroll.get()
    }

    // -----------------------------------------------------------------------
    // Prompt editing
    // -----------------------------------------------------------------------

    /// Cursor clamped to the buffer and to a UTF-8 char boundary.
    fn cursor(&self) -> usize {
        let mut c = self.prompt_cursor.min(self.prompt.len());
        while !self.prompt.is_char_boundary(c) {
            c -= 1;
        }
        c
    }

    fn prev_boundary(&self) -> usize {
        self.prompt[..self.cursor()]
            .char_indices()
            .last()
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn next_boundary(&self) -> usize {
        let c = self.cursor();
        self.prompt[c..]
            .chars()
            .next()
            .map(|ch| c + ch.len_utf8())
            .unwrap_or(self.prompt.len())
    }

    fn prev_word_boundary(&self) -> usize {
        let mut idx = self.cursor();
        for (i, ch) in self.prompt[..idx].char_indices().rev() {
            if ch.is_whitespace() {
                idx = i;
            } else {
                break;
            }
        }
        for (i, ch) in self.prompt[..idx].char_indices().rev() {
            if ch.is_whitespace() {
                break;
            }
            idx = i;
        }
        idx
    }

    fn next_word_boundary(&self) -> usize {
        let base = self.cursor();
        let mut seen = false;
        let mut end = self.prompt.len();
        for (i, ch) in self.prompt[base..].char_indices() {
            if ch.is_whitespace() {
                if seen {
                    end = base + i;
                    break;
                }
            } else {
                seen = true;
            }
        }
        if !seen {
            return self.prompt.len();
        }
        let mut idx = end;
        for (i, ch) in self.prompt[end..].char_indices() {
            if !ch.is_whitespace() {
                idx = end + i;
                break;
            }
        }
        idx
    }

    /// Leaves history browsing (typing starts a fresh draft).
    fn leave_history(&mut self) {
        self.history_pos = None;
    }

    fn insert_char(&mut self, c: char) {
        self.leave_history();
        let at = self.cursor();
        self.prompt.insert(at, c);
        self.prompt_cursor = at + c.len_utf8();
    }

    fn backspace(&mut self) {
        self.leave_history();
        let at = self.cursor();
        let prev = self.prev_boundary();
        self.prompt.replace_range(prev..at, "");
        self.prompt_cursor = prev;
    }

    fn delete_forward(&mut self) {
        let at = self.cursor();
        let next = self.next_boundary();
        self.prompt.replace_range(at..next, "");
        self.prompt_cursor = at;
    }

    fn delete_word_back(&mut self) {
        self.leave_history();
        let at = self.cursor();
        let prev = self.prev_word_boundary();
        self.prompt.replace_range(prev..at, "");
        self.prompt_cursor = prev;
    }

    fn delete_to_start(&mut self) {
        self.leave_history();
        let at = self.cursor();
        self.prompt.replace_range(..at, "");
        self.prompt_cursor = 0;
    }

    fn delete_to_end(&mut self) {
        self.leave_history();
        let at = self.cursor();
        self.prompt.truncate(at);
        self.prompt_cursor = at;
    }

    fn cursor_left(&mut self) {
        self.prompt_cursor = self.prev_boundary();
    }

    fn cursor_right(&mut self) {
        self.prompt_cursor = self.next_boundary();
    }

    fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        match self.history_pos {
            None => {
                self.history_draft = std::mem::take(&mut self.prompt);
                self.history_pos = Some(self.history.len() - 1);
            }
            Some(0) => return,
            Some(i) => self.history_pos = Some(i - 1),
        }
        if let Some(i) = self.history_pos {
            self.prompt = self.history[i].clone();
            self.prompt_cursor = self.prompt.len();
        }
    }

    fn history_next(&mut self) {
        match self.history_pos {
            None => {}
            Some(i) if i + 1 < self.history.len() => {
                self.history_pos = Some(i + 1);
                self.prompt = self.history[i + 1].clone();
                self.prompt_cursor = self.prompt.len();
            }
            Some(_) => {
                self.history_pos = None;
                self.prompt = std::mem::take(&mut self.history_draft);
                self.prompt_cursor = self.prompt.len();
            }
        }
    }

    /// Stores a submitted prompt for Up/Down recall (consecutive duplicates
    /// collapse so one message is not replayed twice).
    fn remember_history(&mut self, text: &str) {
        if text.trim().is_empty() || self.history.last().map(String::as_str) == Some(text) {
            return;
        }
        self.history.push(text.to_string());
        if self.history.len() > 200 {
            self.history.remove(0);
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
                let risk = if tool == "web_search" {
                    "network"
                } else {
                    "workspace"
                };
                self.approvals.push(ApprovalRequest {
                    id,
                    tool,
                    summary,
                    risk: risk.to_string(),
                    diff: None,
                });
                // A new request arrives ticked: the safe default is to let
                // the batch through, and the user unticks what they doubt.
                self.approval_checked.push(true);
                self.approval_cursor = self.approvals.len().saturating_sub(1);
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
            Event::Notice { text } => {
                self.transcript.push(TranscriptLine::Note(text));
            }
            Event::ProviderChanged { provider, model } => {
                self.provider = provider;
                self.model = model;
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
        // Notices and provider changes belong to the whole session, not to one
        // pane, so they go through the global path.
        if matches!(
            event,
            Event::Notice { .. } | Event::ProviderChanged { .. }
        ) {
            self.handle_event(event);
            return true;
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
            // Handled above, before the pane was picked.
            Event::Notice { .. } | Event::ProviderChanged { .. } => {}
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
                // A rejected key is the most common first-run failure, so the
                // statusline says where the fix lives instead of only quoting
                // the provider's response.
                self.error = Some(if looks_like_auth_error(&e) {
                    format!("{e} — run /connect to set the API key")
                } else {
                    e
                });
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
                self.open_overlay(Overlay::Jobs);
                OpOutcome::None
            }
            Action::OpenContext => {
                self.open_overlay(Overlay::Context);
                OpOutcome::None
            }
            Action::OpenSessionTree => {
                self.open_overlay(Overlay::SessionTree);
                OpOutcome::None
            }
            Action::OpenPalette => {
                self.open_overlay(Overlay::Palette);
                self.palette_query.clear();
                self.palette_cursor = 0;
                OpOutcome::None
            }
            Action::OpenModelPicker => {
                self.open_overlay(Overlay::ModelPicker);
                self.model_cursor = 0;
                OpOutcome::None
            }
            Action::OpenConnect => {
                self.open_overlay(Overlay::Connect);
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
                    self.close_overlay();
                    OpOutcome::None
                } else {
                    OpOutcome::Send(Op::Cancel)
                }
            }
            Action::CloseOverlay => {
                self.close_overlay();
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
                match self.overlay {
                    Overlay::Palette => {
                        self.palette_query.push(c);
                        self.palette_cursor = 0;
                    }
                    Overlay::None => self.insert_char(c),
                    // Typing in a read-only overlay must not edit the hidden prompt.
                    _ => {}
                }
                OpOutcome::None
            }
            Action::Backspace => {
                match self.overlay {
                    Overlay::Palette => {
                        self.palette_query.pop();
                        self.palette_cursor = 0;
                    }
                    Overlay::None => self.backspace(),
                    _ => {}
                }
                OpOutcome::None
            }
            Action::Delete if self.overlay == Overlay::None => {
                self.delete_forward();
                OpOutcome::None
            }
            Action::DeleteWordBack if self.overlay == Overlay::None => {
                self.delete_word_back();
                OpOutcome::None
            }
            Action::DeleteToStart if self.overlay == Overlay::None => {
                self.delete_to_start();
                OpOutcome::None
            }
            Action::DeleteToEnd if self.overlay == Overlay::None => {
                self.delete_to_end();
                OpOutcome::None
            }
            Action::CursorLeft if self.overlay == Overlay::None => {
                self.cursor_left();
                OpOutcome::None
            }
            Action::CursorRight if self.overlay == Overlay::None => {
                self.cursor_right();
                OpOutcome::None
            }
            Action::CursorWordLeft if self.overlay == Overlay::None => {
                self.prompt_cursor = self.prev_word_boundary();
                OpOutcome::None
            }
            Action::CursorWordRight if self.overlay == Overlay::None => {
                self.prompt_cursor = self.next_word_boundary();
                OpOutcome::None
            }
            Action::CursorLeft
            | Action::CursorRight
            | Action::CursorWordLeft
            | Action::CursorWordRight
            | Action::Delete
            | Action::DeleteWordBack
            | Action::DeleteToStart
            | Action::DeleteToEnd => OpOutcome::None,
            Action::Up => {
                self.move_selection(-1);
                OpOutcome::None
            }
            Action::Down => {
                self.move_selection(1);
                OpOutcome::None
            }
            Action::Home => {
                self.jump_selection(false);
                OpOutcome::None
            }
            Action::End => {
                self.jump_selection(true);
                OpOutcome::None
            }
            Action::Submit if self.overlay == Overlay::Palette => {
                // Run the highlighted match; never forward palette text to the model.
                let action =
                    crate::screens::palette::action_at(&self.palette_query, self.palette_cursor);
                self.palette_query.clear();
                self.palette_cursor = 0;
                self.close_overlay();
                match action {
                    Some(action) => self.handle_action(action),
                    None => OpOutcome::None,
                }
            }
            // Enter in the model picker applies the highlighted model.
            Action::Submit if self.overlay == Overlay::ModelPicker => {
                let model = self.selected_model();
                self.close_overlay();
                match model {
                    Some(model) => OpOutcome::Send(Op::SetModel { model }),
                    None => OpOutcome::None,
                }
            }
            // Enter in any other overlay dismisses it instead of sending the
            // hidden prompt to the engine.
            Action::Submit if self.overlay != Overlay::None => {
                self.close_overlay();
                OpOutcome::None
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
                self.prompt_cursor = 0;
                self.history_pos = None;
                self.history_draft.clear();
                // A command typed straight into the prompt (`/jobs`) runs like
                // a palette entry instead of being sent to the model.
                let trimmed = text.trim();
                let lower = trimmed.to_lowercase();
                let is_search = lower == "/search" || lower.starts_with("/search ");
                if is_search {
                    let query = trimmed["/search".len()..].trim().to_string();
                    let has_exa = self
                        .providers
                        .iter()
                        .any(|p| p.id == "exa" && p.has_key);
                    if !has_exa {
                        // Open the connect flow on the Exa entry.
                        self.open_overlay(Overlay::Connect);
                        self.connect = crate::state::ConnectState::SelectProvider;
                        let catalogue = crate::screens::connect::catalogue();
                        self.connect_cursor = catalogue
                            .iter()
                            .position(|p| p.id == "exa")
                            .unwrap_or(0);
                        return OpOutcome::None;
                    }
                    if query.is_empty() {
                        self.transcript.push(TranscriptLine::Note(
                            "usage: /search <query>".to_string(),
                        ));
                        return OpOutcome::None;
                    }
                    let message = format!("search the web for: {query}");
                    self.remember_history(&text);
                    self.transcript.push(TranscriptLine::User(text.clone()));
                    return OpOutcome::Send(Op::SendUserMessage { text: message });
                }
                if let Some(action) = crate::screens::palette::exact(&text) {
                    return self.handle_action(action);
                }
                if !text.trim().is_empty() {
                    self.remember_history(&text);
                    self.transcript.push(TranscriptLine::User(text.clone()));
                    OpOutcome::Send(Op::SendUserMessage { text })
                } else {
                    OpOutcome::None
                }
            }
            Action::ScrollUp => {
                if self.overlay != Overlay::None {
                    self.page_selection(-5);
                } else {
                    self.scroll = self.scroll.saturating_add(5);
                }
                OpOutcome::None
            }
            Action::ScrollDown => {
                if self.overlay != Overlay::None {
                    self.page_selection(5);
                } else {
                    self.scroll = self.scroll.saturating_sub(5);
                }
                OpOutcome::None
            }
            Action::ScrollTop => {
                if self.overlay != Overlay::None {
                    self.jump_selection(false);
                } else {
                    self.scroll = u16::MAX;
                }
                OpOutcome::None
            }
            Action::ScrollEnd => {
                if self.overlay != Overlay::None {
                    self.jump_selection(true);
                } else {
                    self.scroll = 0;
                }
                OpOutcome::None
            }
            Action::Paste => {
                // The host reads the clipboard and calls `insert_text`.
                OpOutcome::Local(LocalOp::Paste)
            }
            Action::CopyLastReply => match self.last_reply() {
                Some(text) => OpOutcome::Local(LocalOp::Copy(text)),
                None => {
                    self.transcript.push(TranscriptLine::Note(
                        "nothing to copy yet — no reply in the transcript".to_string(),
                    ));
                    OpOutcome::None
                }
            },
            Action::None => OpOutcome::None,
        }
    }

    /// Shows `overlay`, resetting list/scroll state.
    fn open_overlay(&mut self, overlay: Overlay) {
        self.overlay = overlay;
        self.overlay_scroll = 0;
    }

    /// Closes the current overlay and forgets its scroll position.
    fn close_overlay(&mut self) {
        self.overlay = Overlay::None;
        self.overlay_scroll = 0;
        self.history_pos = None;
    }

    fn palette_len(&self) -> usize {
        screens::palette::filtered(&self.palette_query).len()
    }

    fn model_len(&self) -> usize {
        screens::model_picker::visible_indices(self).len()
    }

    /// The model under the highlight in the model picker.
    fn selected_model(&self) -> Option<String> {
        let visible = screens::model_picker::visible_indices(self);
        let selected = self.model_cursor.min(visible.len().saturating_sub(1));
        visible
            .get(selected)
            .and_then(|i| self.models.get(*i))
            .map(|m| m.name.clone())
    }

    /// Moves the highlighted row of the active list, or the prompt history.
    fn move_selection(&mut self, delta: i32) {
        match self.overlay {
            Overlay::Palette => {
                let n = self.palette_len();
                self.palette_cursor = wrap_index(self.palette_cursor, n, delta);
            }
            Overlay::ModelPicker => {
                let n = self.model_len();
                self.model_cursor = wrap_index(self.model_cursor, n, delta);
            }
            Overlay::Connect => {
                if matches!(self.connect, ConnectState::SelectProvider) {
                    let n = screens::connect::catalogue().len();
                    self.connect_cursor = wrap_index(self.connect_cursor, n, delta);
                }
            }
            Overlay::Approval => {}
            Overlay::None => match self.focus {
                Focus::Prompt => {
                    if delta < 0 {
                        self.history_prev();
                    } else {
                        self.history_next();
                    }
                }
                _ => {
                    if delta < 0 {
                        self.scroll = self.scroll.saturating_add(1);
                    } else {
                        self.scroll = self.scroll.saturating_sub(1);
                    }
                }
            },
            _ => {
                if delta < 0 {
                    self.overlay_scroll = self.overlay_scroll.saturating_sub((-delta) as u16);
                } else {
                    self.overlay_scroll = self.overlay_scroll.saturating_add(delta as u16);
                }
            }
        }
    }

    /// PageUp/PageDown: scrollback pages on the main screen, list pages in an
    /// overlay.
    fn page_selection(&mut self, delta: i32) {
        if self.overlay == Overlay::None {
            if delta < 0 {
                self.scroll = self.scroll.saturating_add((-delta) as u16);
            } else {
                self.scroll = self.scroll.saturating_sub(delta as u16);
            }
        } else {
            self.move_selection(delta);
        }
    }

    /// Home/End: jump to the first or last row (or the start/end of the prompt).
    fn jump_selection(&mut self, to_end: bool) {
        match self.overlay {
            Overlay::Palette => {
                let n = self.palette_len();
                self.palette_cursor = if to_end { n.saturating_sub(1) } else { 0 };
            }
            Overlay::ModelPicker => {
                let n = self.model_len();
                self.model_cursor = if to_end { n.saturating_sub(1) } else { 0 };
            }
            Overlay::Connect => {
                if matches!(self.connect, ConnectState::SelectProvider) {
                    let n = screens::connect::catalogue().len();
                    self.connect_cursor = if to_end { n.saturating_sub(1) } else { 0 };
                }
            }
            Overlay::Approval => {}
            Overlay::None => match self.focus {
                Focus::Prompt => {
                    self.prompt_cursor = if to_end { self.prompt.len() } else { 0 };
                }
                _ => {
                    self.scroll = if to_end { 0 } else { u16::MAX };
                }
            },
            _ => {
                self.overlay_scroll = if to_end { 0 } else { u16::MAX };
            }
        }
    }

    /// Inserts text at the cursor (a paste).
    ///
    /// Newlines become spaces: the prompt is one line, and a pasted block
    /// should not turn into a dozen separate messages.
    pub fn insert_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        match self.overlay {
            Overlay::Palette => {
                self.palette_query.push_str(&text.replace(['\r', '\n'], " "));
                self.palette_cursor = 0;
            }
            Overlay::None => {
                for c in text.replace(['\r', '\n'], " ").chars() {
                    self.insert_char(c);
                }
            }
            // The API-key field takes a paste as well: keys are long and are
            // usually copied from somewhere else.
            Overlay::Connect => {
                if let ConnectState::EnterKey { key, .. } = &mut self.connect {
                    key.push_str(text.trim_end_matches(['\r', '\n']));
                }
            }
            // Read-only overlays have nowhere to put the text.
            _ => {}
        }
    }

    /// The last reply from the agent, for copying to the clipboard.
    pub fn last_reply(&self) -> Option<String> {
        self.transcript.iter().rev().find_map(|line| match line {
            TranscriptLine::Assistant(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
            _ => None,
        })
    }

    /// Adds a short note to the transcript (e.g. "copied 42 characters").
    pub fn note(&mut self, text: String) {
        self.transcript.push(TranscriptLine::Note(text));
    }

    /// Handles a mouse event, returning any op to forward.
    ///
    /// Left-click focuses the region under the pointer (and places the prompt
    /// cursor); the wheel scrolls the transcript or moves the active list.
    /// Clicking outside an open overlay dismisses it.
    pub fn handle_mouse(&mut self, mouse: MouseEvent) -> OpOutcome {
        let pos = Position::new(mouse.column, mouse.row);
        if self.overlay != Overlay::None {
            return self.handle_overlay_mouse(mouse, pos);
        }
        let hit = self.hit.get();
        match mouse.kind {
            MouseEventKind::ScrollUp => self.scroll = self.scroll.saturating_add(3),
            MouseEventKind::ScrollDown => self.scroll = self.scroll.saturating_sub(3),
            MouseEventKind::Down(MouseButton::Left) => {
                if inside(hit.prompt, pos) {
                    self.focus = Focus::Prompt;
                    self.set_cursor_from_click(mouse.column);
                } else if inside(hit.transcript, pos) || inside(hit.dock, pos) {
                    self.focus = Focus::Transcript;
                    // Clicking a line copies it to the clipboard.
                    if let Some(text) = self.transcript_row_at(mouse.row) {
                        return OpOutcome::Local(LocalOp::Copy(text));
                    }
                } else if let Some(i) = self.pane_at(pos) {
                    self.focus = Focus::Pane(i);
                }
            }
            _ => {}
        }
        OpOutcome::None
    }

    fn handle_overlay_mouse(&mut self, mouse: MouseEvent, pos: Position) -> OpOutcome {
        let hit = self.hit.get();
        if !inside(hit.overlay, pos) {
            // An approval gate must be answered with y/n, not dismissed by a
            // stray click.
            if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
                && self.overlay != Overlay::Approval
            {
                self.close_overlay();
            }
            return OpOutcome::None;
        }
        match mouse.kind {
            MouseEventKind::ScrollUp => self.move_selection(-1),
            MouseEventKind::ScrollDown => self.move_selection(1),
            MouseEventKind::Down(MouseButton::Left) if inside(hit.overlay_list, pos) => {
                let row = (pos.y - hit.overlay_list.y) as usize;
                self.click_row(row);
            }
            _ => {}
        }
        OpOutcome::None
    }

    /// Selects `row` in whichever list the open overlay shows.
    fn click_row(&mut self, row: usize) {
        match self.overlay {
            Overlay::Palette => {
                if row < self.palette_len() {
                    self.palette_cursor = row;
                }
            }
            Overlay::ModelPicker => {
                if row < self.model_len() {
                    self.model_cursor = row;
                }
            }
            Overlay::Connect
                if matches!(self.connect, ConnectState::SelectProvider)
                    && row < screens::connect::catalogue().len() =>
            {
                self.connect_cursor = row;
            }
            _ => {}
        }
    }

    fn pane_at(&self, pos: Position) -> Option<usize> {
        self.pane_hits()
            .into_iter()
            .find(|(_, rect)| inside(*rect, pos))
            .map(|(index, _)| index)
    }

    /// Places the prompt cursor at the character nearest the clicked column.
    fn set_cursor_from_click(&mut self, column: u16) {
        let hit = self.hit.get();
        if hit.prompt_inner.width == 0 {
            return;
        }
        let prefix = crate::wrap::width(&format!("{} ", crate::theme::glyph::PROMPT)) as u16;
        let col = column
            .saturating_sub(hit.prompt_inner.x)
            .saturating_add(self.prompt_scroll.get());
        let target = col.saturating_sub(prefix) as usize;
        let mut used = 0usize;
        let mut at = 0usize;
        for (i, ch) in self.prompt.char_indices() {
            let w = ch.width().unwrap_or(0);
            if used + w > target {
                at = i;
                break;
            }
            used += w;
            at = i + ch.len_utf8();
        }
        self.prompt_cursor = at.min(self.prompt.len());
        while !self.prompt.is_char_boundary(self.prompt_cursor) {
            self.prompt_cursor -= 1;
        }
    }

    /// Handles a raw key event, returning any op to forward to the engine.
    ///
    /// When the approval modal is open, `y` approves and `n` denies every
    /// pending request, closing the modal.
    pub fn handle_key(&mut self, key: KeyEvent) -> OpOutcome {
        // Windows reports a release event after every press. Acting on both
        // would insert each character twice and fire every hotkey twice.
        if key.kind == KeyEventKind::Release {
            return OpOutcome::None;
        }
        if self.overlay == Overlay::Approval {
            return match key.code {
                KeyCode::Char('y') => self.resolve_approvals(true, false),
                KeyCode::Char('a') => self.resolve_approvals(true, true),
                KeyCode::Char('n') => self.resolve_approvals(false, true),
                KeyCode::Up => {
                    self.approval_cursor = self.approval_cursor.saturating_sub(1);
                    OpOutcome::None
                }
                KeyCode::Down => {
                    if self.approval_cursor + 1 < self.approvals.len() {
                        self.approval_cursor += 1;
                    }
                    OpOutcome::None
                }
                KeyCode::Char(' ') => {
                    if let Some(ticked) = self.approval_checked.get_mut(self.approval_cursor) {
                        *ticked = !*ticked;
                    }
                    OpOutcome::None
                }
                KeyCode::Esc => {
                    self.close_overlay();
                    OpOutcome::None
                }
                // Every other key is ignored: an approval needs y/a/n/space.
                _ => OpOutcome::None,
            };
        }
        if self.overlay == Overlay::Connect {
            return self.handle_connect_key(key);
        }
        // In the model list, `k` goes straight to the key flow so a provider
        // whose key expired can be fixed without leaving the picker.
        if self.overlay == Overlay::ModelPicker && key.code == KeyCode::Char('k') {
            return self.handle_action(Action::OpenConnect);
        }
        // Model-picker shortcuts: refresh, probe, and Tab cycles provider chips.
        if self.overlay == Overlay::ModelPicker {
            match key.code {
                KeyCode::Char('r') => {
                    return OpOutcome::Send(Op::RefreshModels);
                }
                KeyCode::Char('p') => {
                    if let Some(model) = self.selected_model() {
                        return OpOutcome::Send(Op::ProbeModel { model });
                    }
                    return OpOutcome::None;
                }
                KeyCode::Tab => {
                    let n = screens::model_picker::provider_chips(self).len().max(1);
                    self.model_provider_chip = (self.model_provider_chip + 1) % n;
                    self.model_cursor = 0;
                    return OpOutcome::None;
                }
                _ => {}
            }
        }
        let overlay_open = self.overlay != Overlay::None;
        let plain = !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);

        // `/` on an empty prompt opens the command palette, the way opencode
        // does. With text already in the box it is an ordinary character, so
        // paths like `src/main.rs` still work.
        if plain
            && self.overlay == Overlay::None
            && self.prompt.is_empty()
            && key.code == KeyCode::Char('/')
        {
            return self.handle_action(Action::OpenPalette);
        }

        let mut action = keymap::map(key, overlay_open);
        // Pane hotkeys (z x p [ ] 1-4) only apply in the swarm grid with an empty
        // prompt; everywhere else those keys are ordinary text.
        if plain && !(self.swarm && self.prompt.is_empty() && !overlay_open) {
            if let KeyCode::Char(c) = key.code {
                action = Action::Char(c);
            }
        }
        // Tab changes the agent mode in the main view; in the swarm view it
        // moves the pane focus instead.
        if key.code == KeyCode::Tab && self.overlay == Overlay::None && !self.swarm {
            action = Action::CycleMode;
        }
        self.handle_action(action)
    }

    /// Handles raw keys while the provider-connection overlay is open.
    ///
    /// In `SelectProvider`, Up/Down move the cursor and Enter descends into
    /// `EnterKey`. In `EnterKey`, printable chars append to the key buffer,
    /// Backspace pops, Enter emits [`Op::SetApiKey`] and closes the overlay,
    /// and Esc returns to `SelectProvider`. Esc in `SelectProvider` closes.
    fn handle_connect_key(&mut self, key: KeyEvent) -> OpOutcome {
        let in_key = matches!(self.connect, ConnectState::EnterKey { .. });
        if key.code == KeyCode::Esc {
            if in_key {
                self.connect = ConnectState::SelectProvider;
            } else {
                self.overlay = Overlay::None;
            }
            return OpOutcome::None;
        }
        // A key is long and usually copied from somewhere else, so pasting it
        // has to work here too.
        if in_key
            && key.code == KeyCode::Char('v')
            && key.modifiers.contains(KeyModifiers::CONTROL)
        {
            return OpOutcome::Local(LocalOp::Paste);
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

    /// Approves or denies the ticked approvals; `all` takes the whole queue.
    ///
    /// Returns one `Op::Approve` per affected request: a single `Send` when
    /// only one is pending, otherwise `SendMany`. Rows left unticked stay in
    /// the queue and keep the modal open, so a batch can be split.
    fn resolve_approvals(&mut self, allow: bool, all: bool) -> OpOutcome {
        let ticked: Vec<usize> = self
            .approval_checked
            .iter()
            .enumerate()
            .filter(|(i, on)| **on && *i < self.approvals.len())
            .map(|(i, _)| i)
            .collect();
        let mut chosen: Vec<usize> = if all || ticked.is_empty() {
            (0..self.approvals.len()).collect()
        } else {
            ticked
        };
        if chosen.is_empty() {
            self.close_overlay();
            return OpOutcome::None;
        }
        chosen.sort_unstable();
        chosen.dedup();
        let mut ops = Vec::with_capacity(chosen.len());
        for i in chosen.into_iter().rev() {
            let request = self.approvals.remove(i);
            self.approval_checked.remove(i);
            ops.push(Op::Approve {
                id: request.id,
                allow,
            });
        }
        ops.reverse();
        self.approval_cursor = self.approval_cursor.min(self.approvals.len().saturating_sub(1));
        // Anything still pending keeps the gate open for the next decision.
        if self.approvals.is_empty() {
            self.close_overlay();
            for p in &mut self.panes {
                if p.state == AgentState::NeedsApproval {
                    p.state = AgentState::Running;
                }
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
        // Start every frame with a clean hit-test map; the screen renderers
        // fill in the regions they actually draw.
        self.hit.set(HitLayout {
            area,
            ..HitLayout::default()
        });
        self.clear_pane_hits();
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
        self.visible_pane_indices()
            .into_iter()
            .filter_map(|i| self.panes.get(i))
            .collect()
    }

    /// Indices (into `self.panes`) of the panes currently visible.
    pub fn visible_pane_indices(&self) -> Vec<usize> {
        if let Some(i) = self.zoom {
            if i < self.panes.len() {
                return vec![i];
            }
        }
        (0..self.panes.len()).collect()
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

/// Wraps `index` by `delta` within `len` rows (`len == 0` stays at 0).
fn wrap_index(index: usize, len: usize, delta: i32) -> usize {
    if len == 0 {
        return 0;
    }
    let moved = index as i32 + delta;
    moved.rem_euclid(len as i32) as usize
}

/// `true` when an error message looks like a missing or rejected API key.
fn looks_like_auth_error(message: &str) -> bool {
    let lower = message.to_lowercase();
    ["401", "403", "unauthorized", "api key", "api_key"]
        .iter()
        .any(|needle| lower.contains(needle))
}

/// `true` when `pos` lies inside `rect`.
fn inside(rect: Rect, pos: Position) -> bool {
    rect.width > 0
        && rect.height > 0
        && pos.x >= rect.x
        && pos.x < rect.x.saturating_add(rect.width)
        && pos.y >= rect.y
        && pos.y < rect.y.saturating_add(rect.height)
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

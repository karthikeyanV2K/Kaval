//! The [`App`] state machine: owns all TUI state and dispatches rendering.

use kaval_protocol::{Event, JobState, Op, StopReason};
use ratatui::Frame;

use crate::grid::{GridLayout, GridPreset};
use crate::keymap::{self, Action};
use crate::layout;
use crate::screens;
use crate::state::{
    AgentState, ApprovalRequest, Budget, ContextItem, DockState, Job, Mode, ModelEntry, OpOutcome,
    Pane, SessionNode, Todo, TodoState, TranscriptLine,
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
    /// Transcript scrollback offset in visual lines from the bottom.
    ///
    /// `0` means "follow": the newest output stays in view as it arrives.
    pub scroll: u16,
    /// Model the engine is configured with (shown in the app bar).
    pub model: String,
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
            scroll: 0,
            model: String::new(),
            provider: String::new(),
            busy: false,
        }
    }

    /// Handles a protocol [`Event`], folding it into state.
    pub fn handle_event(&mut self, event: Event) {
        // New output pulls the viewport back to the tail.
        self.scroll = 0;
        match event {
            Event::TextDelta { text } => {
                self.push_assistant_delta(&text);
            }
            Event::ToolStarted { id, name } => {
                let _ = id;
                self.transcript.push(TranscriptLine::ToolRunning {
                    name,
                    detail: String::new(),
                });
            }
            Event::ToolFinished { id, output } => {
                let _ = id;
                if let Some(TranscriptLine::ToolRunning { name, .. }) = self.transcript.last() {
                    let name = name.clone();
                    self.transcript.pop();
                    self.transcript.push(TranscriptLine::ToolDone { name, detail: output });
                } else {
                    self.transcript.push(TranscriptLine::ToolDone {
                        name: "tool".to_string(),
                        detail: output,
                    });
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
            Event::JobUpdated { id, state } => {
                self.update_job(&id, state);
            }
        }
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

    fn update_job(&mut self, id: &str, state: JobState) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.pid.to_string() == id) {
            job.state = state;
        } else {
            self.jobs.push(Job {
                pid: id.parse().unwrap_or(0),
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
                self.prompt.push(c);
                OpOutcome::None
            }
            Action::Backspace => {
                self.prompt.pop();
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
    pub fn handle_key(&mut self, key: crossterm::event::KeyEvent) -> OpOutcome {
        let overlay_open = self.overlay != Overlay::None;
        let action = keymap::map(key, overlay_open);
        self.handle_action(action)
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

    /// Total context size in KB.
    pub fn context_kb(&self) -> f32 {
        self.context.iter().map(|c| c.kb).sum()
    }

    /// `true` when the dock has any content to show.
    pub fn dock_has_content(&self) -> bool {
        !self.todos.is_empty()
            || !self.transcript.is_empty()
            || !self.jobs.is_empty()
            || self.running_jobs() > 0
    }
}

/// Re-export the row-budget helper for callers/tests.
pub use layout::main_bands;

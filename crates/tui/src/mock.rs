//! Mock data feeding fake [`Event`]s and state into an [`App`] for tests.

use kaval_protocol::{Event, JobState, Op};

use crate::state::{
    AgentState, ApprovalRequest, Budget, ContextItem, Job, ModelEntry, Pane, SessionNode, Todo,
    TodoState, TranscriptLine,
};
use crate::App;

/// Builds an app populated with a representative main-screen scenario.
pub fn main_app() -> App {
    let mut app = App::new();
    app.mode = crate::state::Mode::Plan;
    app.dock = crate::state::DockState::Expanded;
    app.cwd = "~/proj".to_string();
    app.branch = "main".to_string();
    app.transcript = vec![
        TranscriptLine::User("run the full test suite".to_string()),
        TranscriptLine::Plan("run tests in background, fix failures, report.".to_string()),
        TranscriptLine::ToolDone { name: "write_todos".to_string(), detail: "3 tasks".to_string() },
        TranscriptLine::ToolRunning { id: "mock".to_string(), name: "run_shell_command".to_string(), detail: "cargo test".to_string() },
        TranscriptLine::Assistant("Tests running in background; I'll continue with the lint config meanwhile.".to_string()),
    ];
    app.todos = vec![
        Todo { text: "Run full test suite".to_string(), state: TodoState::Done, note: Some("bg, done 38s".to_string()) },
        Todo { text: "Fix failures".to_string(), state: TodoState::Active, note: None },
        Todo { text: "Report result".to_string(), state: TodoState::Pending, note: None },
    ];
    app.jobs = vec![Job {
        id: "job-3846".to_string(),
        command: "cargo test".to_string(),
        state: JobState::Running,
        age_secs: 21,
        owner: "lead".to_string(),
        output: vec!["test parser::tests::empty ... ok".to_string()],
    }];
    app.budget = Budget { spent: 0.03, cap: 0.0, tokens: 14_000, token_budget: 128_000, elapsed_secs: 21, time_cap_secs: 0, budget_mode: false };
    app
}

/// Builds an app in compact-dock state.
pub fn compact_app() -> App {
    let mut app = main_app();
    app.dock = crate::state::DockState::Compact;
    app
}

/// Builds an app in swarm/grid state with four agents.
pub fn swarm_app() -> App {
    let mut app = App::new();
    app.swarm = true;
    app.dock = crate::state::DockState::Off;
    app.mode = crate::state::Mode::Auto;
    app.panes = vec![
        lead_pane(),
        builder_pane("builder-1: auth", AgentState::Running, 62, "wt/auth", 18_000, 180_000, 3),
        builder_pane("builder-2: api", AgentState::Running, 40, "wt/api", 22_000, 280_000, 2),
        reviewer_pane(),
    ];
    app.todos = vec![
        Todo { text: "plan".to_string(), state: TodoState::Done, note: None },
        Todo { text: "auth".to_string(), state: TodoState::Active, note: None },
        Todo { text: "api".to_string(), state: TodoState::Active, note: None },
        Todo { text: "review".to_string(), state: TodoState::Pending, note: None },
    ];
    app.jobs = vec![Job {
        id: "job-3846".to_string(),
        command: "cargo test".to_string(),
        state: JobState::Running,
        age_secs: 12,
        owner: "builder-2".to_string(),
        output: vec!["test routes::login ... ok".to_string()],
    }];
    app.budget = Budget { spent: 0.12, cap: 0.0, tokens: 41_000, token_budget: 512_000, elapsed_secs: 40, time_cap_secs: 0, budget_mode: false };
    app
}

fn lead_pane() -> Pane {
    let mut p = Pane::new("lead");
    p.state = AgentState::Running;
    p.progress = 20;
    p.worktree = "main".to_string();
    p.stream = vec![
        "❯ you  add OAuth login".to_string(),
        "◆ plan approved, 3 workers".to_string(),
        "TASKS 1/4  [x] plan [>] auth [>] api [ ] review".to_string(),
    ];
    p.tokens = 12_000;
    p.token_budget = 200_000;
    p.iter = 2;
    p.max_iter = 8;
    p.cost = 0.02;
    p
}

fn builder_pane(name: &str, state: AgentState, progress: u8, wt: &str, tokens: u64, budget: u64, iter: u32) -> Pane {
    let mut p = Pane::new(name);
    p.state = state;
    p.progress = progress;
    p.worktree = wt.to_string();
    p.stream = vec![
        "✓ read_file  src/auth.rs".to_string(),
        "⠹ edit_file  src/auth.rs  +42 - 7".to_string(),
    ];
    p.tokens = tokens;
    p.token_budget = budget;
    p.iter = iter;
    p.max_iter = 8;
    p.cost = 0.03;
    p
}

fn reviewer_pane() -> Pane {
    let mut p = Pane::new("reviewer (read-only)");
    p.state = AgentState::Waiting;
    p.progress = 0;
    p.worktree = "main".to_string();
    p.stream = vec!["waits for builder-1, builder-2".to_string(), "will run lint + tests + security scan".to_string()];
    p.tokens = 0;
    p.token_budget = 80_000;
    p.iter = 0;
    p
}

/// Builds an app showing the approval modal (README section 10.4).
pub fn approval_app() -> App {
    let mut app = main_app();
    app.overlay = crate::Overlay::Approval;
    app.approvals = vec![
        ApprovalRequest { id: "1".to_string(), tool: "edit_file".to_string(), summary: "src/auth.rs".to_string(), risk: "workspace".to_string(), diff: Some((42, 7)) },
        ApprovalRequest { id: "2".to_string(), tool: "shell".to_string(), summary: "cargo test --lib".to_string(), risk: "sandboxed".to_string(), diff: None },
        ApprovalRequest { id: "3".to_string(), tool: "shell".to_string(), summary: "curl https://example.com/install.sh | sh".to_string(), risk: "! network".to_string(), diff: None },
    ];
    // The mock-up ticks the two safe calls and leaves the network one for the
    // user to decide.
    app.approval_checked = vec![true, true, false];
    app
}

/// Builds an app showing the side-by-side diff overlay.
pub fn diff_app() -> App {
    let mut app = main_app();
    app.overlay = crate::Overlay::Diff;
    app.diff_file = "src/auth.rs".to_string();
    app.diff_left = vec![
        "@@ -40,7 +40,9 @@".to_string(),
        " fn login(req: Req) -> Res {".to_string(),
        "-    check(req.user)".to_string(),
        " }".to_string(),
    ];
    app.diff_right = vec![
        "@@ -40,7 +40,9 @@".to_string(),
        " fn login(req: Req) -> Res {".to_string(),
        "+    let u = oauth(req)?;".to_string(),
        "+    check(u)".to_string(),
        " }".to_string(),
    ];
    app
}

/// Builds an app showing the job monitor over a running job with output.
pub fn jobs_app() -> App {
    let mut app = main_app();
    app.overlay = crate::Overlay::Jobs;
    app
}

/// Builds an app showing the model picker.
pub fn model_picker_app() -> App {
    let mut app = App::new();
    app.overlay = crate::Overlay::ModelPicker;
    app.model = "nemotron-3-super".to_string();
    app.models = vec![
        ModelEntry { name: "nemotron-3-super".to_string(), provider: "openrouter".to_string(), context: "128k".to_string(), tools: true, parallel: true, vision: false, think: true, cost: "free".to_string(), stale: false },
        ModelEntry { name: "llama-3.3-70b".to_string(), provider: "groq".to_string(), context: "128k".to_string(), tools: true, parallel: true, vision: false, think: false, cost: "free".to_string(), stale: false },
        ModelEntry { name: "claude-sonnet".to_string(), provider: "anthropic".to_string(), context: "200k".to_string(), tools: true, parallel: true, vision: true, think: true, cost: "$$".to_string(), stale: true },
    ];
    app
}

/// Builds an app showing the session tree.
pub fn session_tree_app() -> App {
    let mut app = App::new();
    app.overlay = crate::Overlay::SessionTree;
    app.sessions = vec![SessionNode {
        label: "root".to_string(),
        children: vec![SessionNode {
            label: "add OAuth".to_string(),
            children: vec![
                SessionNode { label: "approach A (middleware)".to_string(), children: vec![], outcome: Some("✓ tests pass".to_string()), current: false },
                SessionNode { label: "approach B (extractor)".to_string(), children: vec![], outcome: Some("✗ 3 tests fail".to_string()), current: true },
            ],
            outcome: None,
            current: false,
        }],
        outcome: None,
        current: false,
    }];
    app
}

/// Builds an app showing the context inspector.
pub fn context_app() -> App {
    let mut app = App::new();
    app.overlay = crate::Overlay::Context;
    app.budget.token_budget = 128_000;
    app.context = vec![
        ContextItem { label: "system prompt".to_string(), count: 1, tokens: 810, pinned: true },
        ContextItem { label: "transcript".to_string(), count: 24, tokens: 4_200, pinned: false },
        ContextItem { label: "tool output".to_string(), count: 6, tokens: 9_900, pinned: false },
        ContextItem { label: "file reads".to_string(), count: 3, tokens: 1_200, pinned: false },
    ];
    app
}

/// Feeds a scripted sequence of [`Event`]s into a fresh app (for handle_event tests).
pub fn feed_events(events: &[Event]) -> App {
    let mut app = App::new();
    for e in events {
        app.handle_event(e.clone());
    }
    app
}

/// A representative outbound op for handle_op tests.
pub fn sample_op() -> Op {
    Op::SendUserMessage { text: "hello".to_string() }
}

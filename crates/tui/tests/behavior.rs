//! Behavior tests for the App state machine, keymap, grid, and row budget.

use kaval_protocol::{Event, JobState, Op, StopReason};
use kaval_tui::app::{Focus, Overlay};
use kaval_tui::grid::{self, GridMode, GridPreset};
use kaval_tui::keymap::{self, Action};
use kaval_tui::layout;
use kaval_tui::state::{DockState, OpOutcome, TodoState};
use kaval_tui::App;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, mods)
}

#[test]
fn text_delta_accumulates_into_one_assistant_line() {
    let mut app = App::new();
    app.handle_event(Event::TextDelta { text: "Hello ".into() });
    app.handle_event(Event::TextDelta { text: "world".into() });
    let assistant_lines = app
        .transcript
        .iter()
        .filter(|l| matches!(l, kaval_tui::state::TranscriptLine::Assistant(_)))
        .count();
    assert_eq!(assistant_lines, 1);
}

#[test]
fn tool_started_then_finished_becomes_done() {
    let mut app = App::new();
    app.handle_event(Event::ToolStarted { id: "1".into(), name: "read_file".into() });
    app.handle_event(Event::ToolFinished { id: "1".into(), output: "contents".into() });
    match app.transcript.last() {
        Some(kaval_tui::state::TranscriptLine::ToolDone { name, detail }) => {
            assert_eq!(name, "read_file");
            assert_eq!(detail, "contents");
        }
        other => panic!("expected ToolDone, got {other:?}"),
    }
}

#[test]
fn approval_event_opens_modal_and_marks_pane() {
    let mut app = App::new();
    app.panes.push(kaval_tui::state::Pane::new("builder"));
    app.panes[0].state = kaval_tui::state::AgentState::Running;
    app.handle_event(Event::ApprovalNeeded {
        id: "a1".into(),
        tool: "shell".into(),
        summary: "rm -rf /".into(),
    });
    assert_eq!(app.overlay, Overlay::Approval);
    assert_eq!(app.approvals.len(), 1);
    assert_eq!(app.panes[0].state, kaval_tui::state::AgentState::NeedsApproval);
}

#[test]
fn job_updated_tracks_running_and_completed() {
    let mut app = App::new();
    app.handle_event(Event::JobUpdated { id: "3846".into(), state: JobState::Running });
    assert_eq!(app.running_jobs(), 1);
    app.handle_event(Event::JobUpdated {
        id: "3846".into(),
        state: JobState::Completed { exit_code: 0 },
    });
    assert_eq!(app.running_jobs(), 0);
}

#[test]
fn turn_complete_cancelled_adds_note() {
    let mut app = App::new();
    app.handle_event(Event::TurnComplete { stop: StopReason::Cancelled });
    assert!(app
        .transcript
        .iter()
        .any(|l| matches!(l, kaval_tui::state::TranscriptLine::Note(n) if n == "cancelled")));
}

#[test]
fn submit_prompt_emits_send_user_message() {
    let mut app = App::new();
    app.handle_action(keymap::Action::Char('h'));
    app.handle_action(keymap::Action::Char('i'));
    let outcome = app.handle_action(keymap::Action::Submit);
    match outcome {
        OpOutcome::Send(Op::SendUserMessage { text }) => assert_eq!(text, "hi"),
        other => panic!("expected SendUserMessage, got {other:?}"),
    }
    assert!(app.prompt.is_empty());
}

#[test]
fn handle_op_send_user_message_records_transcript() {
    let mut app = App::new();
    let outcome = app.handle_op(Op::SendUserMessage { text: "hello".into() });
    assert!(matches!(outcome, OpOutcome::Send(Op::SendUserMessage { .. })));
    assert!(app
        .transcript
        .iter()
        .any(|l| matches!(l, kaval_tui::state::TranscriptLine::User(t) if t == "hello")));
}

#[test]
fn tick_advances_spinner_and_job_age() {
    let mut app = App::new();
    app.handle_event(Event::JobUpdated { id: "1".into(), state: JobState::Running });
    let t0 = app.tick;
    app.tick();
    app.tick();
    assert_eq!(app.tick, t0 + 2);
    assert_eq!(app.jobs[0].age_secs, 2);
}

#[test]
fn alt_t_cycles_dock() {
    let mut app = App::new();
    app.dock = DockState::Off;
    app.handle_key(key(KeyCode::Char('t'), KeyModifiers::ALT));
    assert_eq!(app.dock, DockState::Compact);
    app.handle_key(key(KeyCode::Char('t'), KeyModifiers::ALT));
    assert_eq!(app.dock, DockState::Expanded);
    app.handle_key(key(KeyCode::Char('t'), KeyModifiers::ALT));
    assert_eq!(app.dock, DockState::Off);
}

#[test]
fn shift_tab_cycles_mode_when_no_overlay() {
    let mut app = App::new();
    app.mode = kaval_tui::state::Mode::Plan;
    app.handle_key(key(KeyCode::Tab, KeyModifiers::SHIFT));
    assert_eq!(app.mode, kaval_tui::state::Mode::Edit);
}

#[test]
fn ctrl_k_opens_palette_and_esc_closes() {
    let mut app = App::new();
    app.handle_key(key(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert_eq!(app.overlay, Overlay::Palette);
    app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.overlay, Overlay::None);
}

#[test]
fn number_key_jumps_to_pane() {
    let mut app = App::new();
    app.panes.push(kaval_tui::state::Pane::new("a"));
    app.panes.push(kaval_tui::state::Pane::new("b"));
    app.handle_key(key(KeyCode::Char('2'), KeyModifiers::NONE));
    assert_eq!(app.focus, Focus::Pane(1));
}

#[test]
fn grid_two_agents_side_by_side() {
    let area = ratatui::layout::Rect::new(0, 0, 100, 30);
    let g = grid::compute(area, 2, GridPreset::Single, 100, 30);
    assert_eq!(g.mode, GridMode::Grid);
    assert_eq!(g.panes.len(), 2);
    // Side by side: same y, different x.
    assert_eq!(g.panes[0].y, g.panes[1].y);
    assert!(g.panes[0].x < g.panes[1].x);
}

#[test]
fn grid_three_agents_one_tall_two_stacked() {
    let area = ratatui::layout::Rect::new(0, 0, 120, 30);
    let g = grid::compute(area, 3, GridPreset::TwoCol, 120, 30);
    assert_eq!(g.panes.len(), 3);
    // Right column stacked: panes 1 and 2 share x, differ in y.
    assert_eq!(g.panes[1].x, g.panes[2].x);
    assert!(g.panes[1].y < g.panes[2].y);
}

#[test]
fn grid_four_agents_two_by_two() {
    let area = ratatui::layout::Rect::new(0, 0, 140, 36);
    let g = grid::compute(area, 4, GridPreset::TwoByTwo, 140, 36);
    assert_eq!(g.panes.len(), 4);
    // Two distinct rows.
    assert_eq!(g.panes[0].y, g.panes[1].y);
    assert_eq!(g.panes[2].y, g.panes[3].y);
    assert!(g.panes[0].y < g.panes[2].y);
}

#[test]
fn grid_tabs_below_80_cols() {
    let area = ratatui::layout::Rect::new(0, 0, 70, 30);
    let g = grid::compute(area, 4, GridPreset::TwoByTwo, 70, 30);
    assert_eq!(g.mode, GridMode::Tabs);
    assert_eq!(g.panes.len(), 1);
}

#[test]
fn dock_budget_expanded_is_min_18_h_minus_16() {
    // H=40 -> min(18, 24) = 18.
    assert_eq!(layout::dock_height(DockState::Expanded, 40), 18);
    // H=30 -> min(18, 14) = 14.
    assert_eq!(layout::dock_height(DockState::Expanded, 30), 14);
}

#[test]
fn dock_budget_compact_is_two_rows() {
    assert_eq!(layout::dock_height(DockState::Compact, 40), 2);
    assert_eq!(layout::dock_height(DockState::Off, 40), 0);
}

#[test]
fn main_bands_sum_to_height() {
    let area = ratatui::layout::Rect::new(0, 0, 100, 40);
    let bands = layout::main_bands(area, DockState::Expanded);
    let sum = bands.header.height
        + bands.transcript.height
        + bands.dock.height
        + bands.prompt.height
        + bands.footer.height;
    assert_eq!(sum, 40);
    // prompt + footer = 5.
    assert_eq!(bands.prompt.height + bands.footer.height, 5);
}

#[test]
fn todo_render_marks() {
    let t = kaval_tui::state::Todo { text: "x".into(), state: TodoState::Done, note: None };
    assert_eq!(t.render_line(), "[x] x");
}

#[test]
fn parallel_tool_calls_pair_by_id_in_any_order() {
    use kaval_protocol::Event;
    use kaval_tui::state::TranscriptLine;
    let mut app = kaval_tui::App::new();
    app.transcript.clear();
    for (id, name) in [("a", "read_file"), ("b", "grep"), ("c", "shell")] {
        app.handle_event(Event::ToolStarted { id: id.into(), name: name.into() });
    }
    // finish out of order
    app.handle_event(Event::ToolFinished { id: "b".into(), output: "B".into() });
    app.handle_event(Event::ToolFinished { id: "c".into(), output: "C".into() });
    app.handle_event(Event::ToolFinished { id: "a".into(), output: "A".into() });
    assert_eq!(app.transcript.len(), 3, "no extra rows");
    let done: Vec<(String, String)> = app
        .transcript
        .iter()
        .filter_map(|l| match l {
            TranscriptLine::ToolDone { name, detail } => Some((name.clone(), detail.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        done,
        vec![
            ("read_file".into(), "A".into()),
            ("grep".into(), "B".into()),
            ("shell".into(), "C".into())
        ]
    );
}

//! Behavior tests for the App state machine, keymap, grid, and row budget.

use kaval_protocol::{Event, JobState, Op, StopReason};
use kaval_tui::app::{Focus, Overlay};
use kaval_tui::grid::{self, GridMode, GridPreset};
use kaval_tui::keymap;
use kaval_tui::layout;
use kaval_tui::state::{DockState, LocalOp, OpOutcome, TodoState};
use kaval_tui::App;

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, mods)
}

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

#[test]
fn key_release_does_not_type_the_character_twice() {
    // Windows reports both a press and a release for every key. Only the press
    // may insert text, otherwise typing "a" yields "aa".
    let mut app = App::new();
    app.handle_key(KeyEvent::new_with_kind(
        KeyCode::Char('a'),
        KeyModifiers::NONE,
        KeyEventKind::Press,
    ));
    app.handle_key(KeyEvent::new_with_kind(
        KeyCode::Char('a'),
        KeyModifiers::NONE,
        KeyEventKind::Release,
    ));
    assert_eq!(app.prompt, "a");
}

#[test]
fn arrow_keys_move_the_prompt_cursor_and_insert_in_the_middle() {
    let mut app = App::new();
    for c in "abc".chars() {
        app.handle_key(key(KeyCode::Char(c), KeyModifiers::NONE));
    }
    assert_eq!(app.prompt_cursor, 3);

    app.handle_key(key(KeyCode::Left, KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Left, KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Char('X'), KeyModifiers::NONE));
    assert_eq!(app.prompt, "aXbc");
    assert_eq!(app.prompt_cursor, 2, "cursor follows the inserted char");

    app.handle_key(key(KeyCode::Home, KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Char('_'), KeyModifiers::NONE));
    assert_eq!(app.prompt, "_aXbc");

    app.handle_key(key(KeyCode::End, KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Backspace, KeyModifiers::NONE));
    assert_eq!(app.prompt, "_aXb");
    assert_eq!(app.prompt_cursor, 4);
}

#[test]
fn delete_removes_the_character_under_the_cursor() {
    let mut app = App::new();
    for c in "abc".chars() {
        app.handle_key(key(KeyCode::Char(c), KeyModifiers::NONE));
    }
    app.handle_key(key(KeyCode::Home, KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Delete, KeyModifiers::NONE));
    assert_eq!(app.prompt, "bc");
    assert_eq!(app.prompt_cursor, 0);
}

#[test]
fn ctrl_arrow_keys_move_by_words() {
    let mut app = App::new();
    for c in "alpha beta gamma".chars() {
        app.handle_key(key(KeyCode::Char(c), KeyModifiers::NONE));
    }
    app.handle_key(key(KeyCode::Left, KeyModifiers::CONTROL));
    assert_eq!(app.prompt_cursor, "alpha beta ".len());
    app.handle_key(key(KeyCode::Left, KeyModifiers::CONTROL));
    assert_eq!(app.prompt_cursor, "alpha ".len());
    app.handle_key(key(KeyCode::Right, KeyModifiers::CONTROL));
    assert_eq!(app.prompt_cursor, "alpha beta ".len());
}

#[test]
fn up_and_down_recall_submitted_prompts() {
    let mut app = App::new();
    for text in ["one", "two"] {
        for c in text.chars() {
            app.handle_key(key(KeyCode::Char(c), KeyModifiers::NONE));
        }
        app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    }
    assert!(app.prompt.is_empty());
    assert_eq!(app.history, vec!["one".to_string(), "two".to_string()]);

    app.handle_key(key(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(app.prompt, "two");
    assert_eq!(app.prompt_cursor, 3);
    app.handle_key(key(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(app.prompt, "one");
    app.handle_key(key(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.prompt, "two");
    app.handle_key(key(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.prompt, "", "the live draft comes back");
}

#[test]
fn palette_arrows_choose_the_command_that_enter_runs() {
    let mut app = App::new();
    app.handle_key(key(KeyCode::Char('/'), KeyModifiers::NONE));
    assert_eq!(app.overlay, Overlay::Palette);
    // Empty query lists /model first; Down moves to /jobs (index 4).
    for _ in 0..4 {
        app.handle_key(key(KeyCode::Down, KeyModifiers::NONE));
    }
    assert_eq!(app.palette_cursor, 4);
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.overlay, Overlay::Jobs);
}

#[test]
fn enter_does_not_dismiss_the_approval_modal() {
    let mut app = App::new();
    app.handle_event(Event::ApprovalNeeded {
        id: "a1".into(),
        tool: "shell".into(),
        summary: "rm -rf /".into(),
    });
    let outcome = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(outcome, OpOutcome::None));
    assert_eq!(app.overlay, Overlay::Approval);
    assert_eq!(app.approvals.len(), 1);
}

#[test]
fn enter_in_a_read_only_overlay_closes_it_without_sending_the_prompt() {
    let mut app = App::new();
    for c in "hi".chars() {
        app.handle_action(keymap::Action::Char(c));
    }
    app.overlay = Overlay::Jobs;
    let outcome = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(outcome, OpOutcome::None));
    assert_eq!(app.overlay, Overlay::None);
    assert_eq!(app.prompt, "hi", "the draft is untouched");
}

#[test]
fn model_picker_arrows_move_and_wrap_the_selection() {
    let mut app = kaval_tui::mock::model_picker_app();
    app.overlay = Overlay::ModelPicker;
    app.model_cursor = 0;
    app.handle_key(key(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.model_cursor, 1);
    app.handle_key(key(KeyCode::Up, KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(app.model_cursor, 2, "Up wraps to the last row");
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.overlay, Overlay::None);
}

#[test]
fn mouse_click_focuses_the_prompt_and_the_wheel_scrolls() {
    let mut app = kaval_tui::mock::main_app();
    app.focus = Focus::Transcript;
    let _ = kaval_tui::render_to_string(&app, 100, 40);
    let hit = app.hit_layout();
    assert!(hit.prompt.height > 0, "prompt band recorded: {hit:?}");

    app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        hit.prompt.x + 4,
        hit.prompt.y + 1,
    ));
    assert_eq!(app.focus, Focus::Prompt, "clicking the input focuses it");

    app.scroll = 0;
    app.handle_mouse(mouse(
        MouseEventKind::ScrollUp,
        hit.transcript.x + 1,
        hit.transcript.y + 1,
    ));
    assert_eq!(app.scroll, 3);
}

#[test]
fn mouse_click_selects_a_palette_row() {
    let mut app = App::new();
    app.handle_action(keymap::Action::OpenPalette);
    let _ = kaval_tui::render_to_string(&app, 100, 40);
    let list = app.hit_layout().overlay_list;
    assert!(list.height > 0, "palette list recorded");
    // Row 4 is /jobs; click it, then Enter runs the highlighted command.
    app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        list.x + 2,
        list.y + 4,
    ));
    assert_eq!(app.palette_cursor, 4);
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.overlay, Overlay::Jobs);
}

#[test]
fn mouse_wheel_moves_the_palette_selection() {
    let mut app = App::new();
    app.handle_action(keymap::Action::OpenPalette);
    let _ = kaval_tui::render_to_string(&app, 100, 40);
    let hit = app.hit_layout();
    let (x, y) = (hit.overlay.x + 1, hit.overlay.y + 1);
    app.handle_mouse(mouse(MouseEventKind::ScrollDown, x, y));
    assert_eq!(app.palette_cursor, 1);
    app.handle_mouse(mouse(MouseEventKind::ScrollUp, x, y));
    assert_eq!(app.palette_cursor, 0);
}

#[test]
fn mouse_click_outside_an_overlay_closes_it() {
    let mut app = App::new();
    app.handle_action(keymap::Action::OpenPalette);
    let _ = kaval_tui::render_to_string(&app, 100, 40);
    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 0, 0));
    assert_eq!(app.overlay, Overlay::None);
}

#[test]
fn ctrl_v_asks_the_host_to_paste() {
    let mut app = App::new();
    let outcome = app.handle_key(key(KeyCode::Char('v'), KeyModifiers::CONTROL));
    assert_eq!(outcome, OpOutcome::Local(LocalOp::Paste));
}

#[test]
fn copy_takes_the_last_reply() {
    let mut app = App::new();
    app.handle_event(Event::TextDelta { text: "the answer".into() });
    let outcome = app.handle_key(key(KeyCode::Char('y'), KeyModifiers::CONTROL));
    assert_eq!(
        outcome,
        OpOutcome::Local(LocalOp::Copy("the answer".to_string()))
    );
}

#[test]
fn copy_without_a_reply_says_so() {
    let mut app = App::new();
    let outcome = app.handle_key(key(KeyCode::Char('y'), KeyModifiers::CONTROL));
    assert!(matches!(outcome, OpOutcome::None));
    assert!(matches!(
        app.transcript.last(),
        Some(kaval_tui::state::TranscriptLine::Note(_))
    ));
}

#[test]
fn pasted_text_lands_in_the_prompt_on_one_line() {
    let mut app = App::new();
    app.insert_text("first line\nsecond line");
    assert_eq!(app.prompt, "first line second line");
}

#[test]
fn clicking_a_transcript_line_copies_it() {
    let mut app = kaval_tui::mock::main_app();
    let _ = kaval_tui::render_to_string(&app, 100, 40);
    let hit = app.hit_layout();
    // The first body row of the transcript holds the user's message.
    let outcome = app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        hit.transcript.x + 3,
        hit.transcript.y + 1,
    ));
    match outcome {
        OpOutcome::Local(LocalOp::Copy(text)) => {
            assert!(!text.is_empty(), "the copied line must not be empty");
        }
        other => panic!("expected a copy, got {other:?}"),
    }
}

#[test]
fn the_model_picker_sends_the_chosen_model() {
    let mut app = kaval_tui::mock::model_picker_app();
    app.overlay = Overlay::ModelPicker;
    app.model_cursor = 1;
    let outcome = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    let expected = app.models[1].name.clone();
    match outcome {
        OpOutcome::Send(Op::SetModel { model }) => assert_eq!(model, expected),
        other => panic!("expected SetModel, got {other:?}"),
    }
    assert_eq!(app.overlay, Overlay::None);
}

#[test]
fn a_notice_event_becomes_a_transcript_note() {
    let mut app = App::new();
    app.handle_event(Event::Notice {
        text: "anthropic key saved".into(),
    });
    assert!(matches!(
        app.transcript.last(),
        Some(kaval_tui::state::TranscriptLine::Note(t)) if t == "anthropic key saved"
    ));
}

#[test]
fn a_provider_change_updates_the_header() {
    let mut app = App::new();
    app.handle_event(Event::ProviderChanged {
        provider: "anthropic".into(),
        model: "claude-3-5-sonnet".into(),
    });
    assert_eq!(app.provider, "anthropic");
    assert_eq!(app.model, "claude-3-5-sonnet");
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
fn submit_while_busy_keeps_the_draft() {
    let mut app = App::new();
    app.busy = true;
    app.handle_action(keymap::Action::Char('h'));
    app.handle_action(keymap::Action::Char('i'));
    let outcome = app.handle_action(keymap::Action::Submit);
    assert!(matches!(outcome, OpOutcome::None));
    assert_eq!(app.prompt, "hi");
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
fn frames_animate_but_only_real_seconds_age_jobs() {
    let mut app = App::new();
    app.handle_event(Event::JobUpdated { id: "1".into(), state: JobState::Running });
    let t0 = app.tick;
    for _ in 0..100 {
        app.tick(); // ~30 Hz animation frames
    }
    assert_eq!(app.tick, t0 + 100);
    assert_eq!(app.jobs[0].age_secs, 0, "animation frames must not advance clocks");
    app.clock_tick();
    app.clock_tick();
    assert_eq!(app.jobs[0].age_secs, 2);
    assert_eq!(app.budget.elapsed_secs, 2);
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
fn slash_opens_palette_and_esc_closes() {
    let mut app = App::new();
    app.handle_key(key(KeyCode::Char('/'), KeyModifiers::NONE));
    assert_eq!(app.overlay, Overlay::Palette);
    app.handle_key(key(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.overlay, Overlay::None);
}

#[test]
fn ctrl_k_no_longer_opens_the_palette() {
    let mut app = App::new();
    app.handle_key(key(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert_eq!(app.overlay, Overlay::None);
}

#[test]
fn slash_inside_a_draft_is_ordinary_text() {
    let mut app = App::new();
    app.handle_key(key(KeyCode::Char('a'), KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Char('/'), KeyModifiers::NONE));
    assert_eq!(app.overlay, Overlay::None, "the palette stays closed");
    assert_eq!(app.prompt, "a/", "the slash goes into the prompt");
}

#[test]
fn a_slash_command_typed_in_the_prompt_runs_on_enter() {
    let mut app = App::new();
    for c in "/jobs".chars() {
        app.handle_key(key(KeyCode::Char(c), KeyModifiers::NONE));
    }
    // The first slash opens the palette; the rest filters it.
    assert_eq!(app.overlay, Overlay::Palette);
    assert_eq!(app.palette_query, "jobs");
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.overlay, Overlay::Jobs);
}

#[test]
fn tab_cycles_the_agent_mode_in_the_main_view() {
    let mut app = App::new();
    assert_eq!(app.mode, kaval_tui::state::Mode::Plan);
    app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.mode, kaval_tui::state::Mode::Edit);
    app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.mode, kaval_tui::state::Mode::Auto);
    app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.mode, kaval_tui::state::Mode::Plan);
}

#[test]
fn tab_moves_the_pane_focus_in_the_swarm_view() {
    let mut app = App::new();
    app.panes.push(kaval_tui::state::Pane::new("a"));
    app.panes.push(kaval_tui::state::Pane::new("b"));
    app.swarm = true;
    let before = app.mode;
    app.handle_key(key(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.mode, before, "the mode does not change in the swarm view");
}

#[test]
fn number_key_jumps_to_pane() {
    let mut app = App::new();
    app.panes.push(kaval_tui::state::Pane::new("a"));
    app.panes.push(kaval_tui::state::Pane::new("b"));
    app.swarm = true; // pane hotkeys only apply in the swarm grid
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

#[test]
fn stats_event_updates_header_fields() {
    let mut app = App::new();
    app.handle_event(Event::Stats {
        model: "claude-sonnet".into(),
        ctx_pct: 37,
        cost_usd: 0.42,
        tokens: 14_000,
        running_jobs: 2,
    });
    assert_eq!(app.model, "claude-sonnet");
    assert_eq!(app.ctx_pct, 37);
    assert!((app.budget.spent - 0.42).abs() < 1e-9);
    assert_eq!(app.budget.tokens, 14_000);
}

#[test]
fn models_event_fills_the_picker_and_marks_stale() {
    use kaval_protocol::ModelSummary;
    let mut app = App::new();
    assert!(app.models.is_empty());
    app.handle_event(Event::Models {
        models: vec![ModelSummary {
            id: "gpt-4o".into(),
            provider: "openai".into(),
            context_window: Some(128_000),
            tools: true,
            parallel: true,
            vision: true,
            reasoning: false,
            cost: "$$".into(),
        }],
        stale: true,
    });
    assert_eq!(app.models.len(), 1);
    assert_eq!(app.models[0].context, "128k");
    assert!(app.models_stale);
}

#[test]
fn token_counts_are_exact_below_a_thousand() {
    use kaval_tui::state::format_tokens;
    assert_eq!(format_tokens(0), "0");
    assert_eq!(format_tokens(999), "999");
    assert_eq!(format_tokens(1_200), "1.2k");
    assert_eq!(format_tokens(45_000), "45k");
    assert_eq!(format_tokens(1_300_000), "1.3M");
}

#[test]
fn stats_event_renders_model_and_counters_in_header() {
    use kaval_tui::render_to_string;
    let mut app = App::new();
    app.handle_event(Event::Stats {
        model: "claude-sonnet".into(),
        ctx_pct: 37,
        cost_usd: 0.42,
        tokens: 14_000,
        running_jobs: 0,
    });
    let out = render_to_string(&app, 120, 40);
    let header = out.lines().next().unwrap_or("");
    assert!(header.contains("claude-sonnet"), "header was {header:?}");
    assert!(header.contains("ctx 37%"), "header was {header:?}");
    assert!(header.contains("$0.42"), "header was {header:?}");
    assert!(!header.contains("no model"), "header was {header:?}");
}

#[test]
fn completed_job_updated_renders_job_id_no_spinner_nonzero_age() {
    use kaval_tui::render_to_string;
    let mut app = App::new();
    app.dock = kaval_tui::state::DockState::Expanded;
    // A running job that has aged a little, then completes.
    app.handle_event(Event::JobUpdated { id: "7".into(), state: JobState::Running });
    app.clock_tick();
    app.clock_tick();
    app.clock_tick();
    app.handle_event(Event::JobUpdated {
        id: "7".into(),
        state: JobState::Completed { exit_code: 0 },
    });
    let job = &app.jobs[0];
    assert_eq!(job.display_id(), "job-7");
    assert!(!job.is_running());
    assert!(job.age_secs > 0, "age was {}", job.age_secs);

    let out = render_to_string(&app, 120, 40);
    assert!(out.contains("job-7"), "output missing job-7:\n{out}");
    assert!(out.contains("done (0)"), "output missing done state:\n{out}");
    // No spinner glyph anywhere on the completed job row.
    let job_row = out
        .lines()
        .find(|l| l.contains("job-7"))
        .expect("job row present");
    for frame in kaval_tui::theme::SPINNER {
        assert!(!job_row.contains(frame), "spinner {frame:?} leaked into {job_row:?}");
    }
    // Real, non-zero age is shown (not 00:00).
    assert!(job_row.contains("00:03"), "row missing real age: {job_row:?}");
}

#[test]
fn approve_key_sends_approve_true_and_closes_modal() {
    let mut app = App::new();
    app.handle_event(Event::ApprovalNeeded {
        id: "a1".into(),
        tool: "shell".into(),
        summary: "rm -rf /".into(),
    });
    let outcome = app.handle_key(key(KeyCode::Char('y'), KeyModifiers::NONE));
    match outcome {
        OpOutcome::Send(Op::Approve { id, allow }) => {
            assert_eq!(id, "a1");
            assert!(allow);
        }
        other => panic!("expected Send(Approve allow:true), got {other:?}"),
    }
    assert_eq!(app.overlay, Overlay::None);
    assert!(app.approvals.is_empty());
}

#[test]
fn deny_key_sends_approve_false_and_closes_modal() {
    let mut app = App::new();
    app.handle_event(Event::ApprovalNeeded {
        id: "a1".into(),
        tool: "shell".into(),
        summary: "rm -rf /".into(),
    });
    let outcome = app.handle_key(key(KeyCode::Char('n'), KeyModifiers::NONE));
    match outcome {
        OpOutcome::Send(Op::Approve { id, allow }) => {
            assert_eq!(id, "a1");
            assert!(!allow);
        }
        other => panic!("expected Send(Approve allow:false), got {other:?}"),
    }
    assert_eq!(app.overlay, Overlay::None);
    assert!(app.approvals.is_empty());
}

#[test]
fn approve_key_resolves_all_pending_with_send_many() {
    let mut app = App::new();
    app.handle_event(Event::ApprovalNeeded { id: "a1".into(), tool: "shell".into(), summary: "one".into() });
    app.handle_event(Event::ApprovalNeeded { id: "a2".into(), tool: "edit_file".into(), summary: "two".into() });
    let outcome = app.handle_key(key(KeyCode::Char('y'), KeyModifiers::NONE));
    match outcome {
        OpOutcome::SendMany(ops) => {
            assert_eq!(ops.len(), 2);
            assert!(ops.iter().all(|op| matches!(op, Op::Approve { allow: true, .. })));
        }
        other => panic!("expected SendMany, got {other:?}"),
    }
    assert!(app.approvals.is_empty());
}

#[test]
fn unticking_a_row_leaves_it_pending_for_the_next_decision() {
    let mut app = App::new();
    app.handle_event(Event::ApprovalNeeded {
        id: "a1".into(),
        tool: "shell".into(),
        summary: "one".into(),
    });
    app.handle_event(Event::ApprovalNeeded {
        id: "a2".into(),
        tool: "shell".into(),
        summary: "two".into(),
    });
    // The cursor starts on the newest request; untick it, then approve only
    // the rows that are still ticked.
    app.handle_key(key(KeyCode::Char(' '), KeyModifiers::NONE));
    let outcome = app.handle_key(key(KeyCode::Char('y'), KeyModifiers::NONE));
    match outcome {
        OpOutcome::Send(Op::Approve { id, allow }) => {
            assert_eq!(id, "a1");
            assert!(allow);
        }
        other => panic!("expected Send(Approve a1), got {other:?}"),
    }
    assert_eq!(app.approvals.len(), 1, "the unticked row stays queued");
    assert_eq!(app.approvals[0].id, "a2");
    assert_eq!(app.overlay, Overlay::Approval);
}

#[test]
fn always_approves_the_whole_queue_even_with_rows_unticked() {
    let mut app = App::new();
    app.handle_event(Event::ApprovalNeeded { id: "a1".into(), tool: "shell".into(), summary: "one".into() });
    app.handle_event(Event::ApprovalNeeded { id: "a2".into(), tool: "shell".into(), summary: "two".into() });
    app.handle_key(key(KeyCode::Char(' '), KeyModifiers::NONE));
    let outcome = app.handle_key(key(KeyCode::Char('a'), KeyModifiers::NONE));
    match outcome {
        OpOutcome::SendMany(ops) => {
            assert_eq!(ops.len(), 2);
            assert!(ops.iter().all(|op| matches!(op, Op::Approve { allow: true, .. })));
        }
        other => panic!("expected SendMany, got {other:?}"),
    }
    assert!(app.approvals.is_empty());
    assert_eq!(app.overlay, Overlay::None);
}

#[test]
fn agent_tagged_text_delta_updates_only_that_pane() {
    use kaval_tui::state::RosterEntry;
    let mut app = App::new();
    app.swarm = true;
    app.set_swarm_roster(&[
        RosterEntry::new("lead", "main", 200_000, 8),
        RosterEntry::new("builder-1", "wt/auth", 180_000, 8),
        RosterEntry::new("builder-2", "wt/api", 280_000, 8),
    ]);
    let before1 = app.panes[1].stream.clone();
    let before2 = app.panes[2].stream.clone();

    app.handle_event(Event::Agent {
        agent: "builder-1".into(),
        event: Box::new(Event::TextDelta { text: "editing auth.rs".into() }),
    });

    // Only builder-1's pane changed.
    assert_eq!(app.panes[1].stream.last().map(String::as_str), Some("editing auth.rs"));
    assert_eq!(app.panes[1].state, kaval_tui::state::AgentState::Running);
    assert_eq!(app.panes[2].stream, before2, "builder-2 pane must be untouched");
    assert_eq!(app.panes[0].stream, Vec::<String>::new(), "lead pane must be untouched");
    assert_ne!(app.panes[1].stream, before1);
}

#[test]
fn palette_connect_command_opens_connect_overlay() {
    let mut app = App::new();
    app.handle_key(key(KeyCode::Char('/'), KeyModifiers::NONE));
    assert_eq!(app.overlay, Overlay::Palette);
    for c in "connect".chars() {
        app.handle_key(key(KeyCode::Char(c), KeyModifiers::NONE));
    }
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.overlay, Overlay::Connect);
    assert!(matches!(
        app.connect,
        kaval_tui::state::ConnectState::SelectProvider
    ));
}

#[test]
fn connect_select_provider_enter_enters_key_stage() {
    let mut app = App::new();
    app.overlay = Overlay::Connect;
    app.connect = kaval_tui::state::ConnectState::SelectProvider;
    app.connect_cursor = 0;
    // Down moves the cursor to the second catalogue entry (openai).
    app.handle_key(key(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.connect_cursor, 1);
    app.handle_key(key(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(app.connect_cursor, 0);
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    match &app.connect {
        kaval_tui::state::ConnectState::EnterKey { provider, key } => {
            assert_eq!(provider, "groq");
            assert!(key.is_empty());
        }
        other => panic!("expected EnterKey, got {other:?}"),
    }
    assert_eq!(app.overlay, Overlay::Connect);
}

#[test]
fn connect_enter_key_emits_set_api_key_and_closes() {
    let mut app = App::new();
    app.overlay = Overlay::Connect;
    app.connect = kaval_tui::state::ConnectState::EnterKey {
        provider: "groq".into(),
        key: String::new(),
    };
    for c in "secret".chars() {
        app.handle_key(key(KeyCode::Char(c), KeyModifiers::NONE));
    }
    // Backspace pops the last char.
    app.handle_key(key(KeyCode::Backspace, KeyModifiers::NONE));
    app.handle_key(key(KeyCode::Char('t'), KeyModifiers::NONE));
    let outcome = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    match outcome {
        OpOutcome::Send(Op::SetApiKey { provider, api_key }) => {
            assert_eq!(provider, "groq");
            assert_eq!(api_key, "secret");
        }
        other => panic!("expected SetApiKey, got {other:?}"),
    }
    assert_eq!(app.overlay, Overlay::None);
}

#[test]
fn providers_event_populates_providers() {
    let mut app = App::new();
    app.handle_event(Event::Providers {
        providers: vec![
            kaval_protocol::ProviderInfo {
                id: "groq".into(),
                label: "Groq".into(),
                has_key: true,
            },
            kaval_protocol::ProviderInfo {
                id: "openai".into(),
                label: "OpenAI".into(),
                has_key: false,
            },
        ],
    });
    assert_eq!(app.providers.len(), 2);
    assert!(app.providers[0].has_key);
    assert_eq!(app.providers[1].id, "openai");
    assert!(!app.providers[1].has_key);
}

#[test]
fn palette_typing_filters_and_enter_runs_command_without_sending_to_model() {
    use kaval_tui::keymap::Action;
    let mut app = kaval_tui::App::new();
    app.handle_action(Action::OpenPalette);
    for c in "jobs".chars() {
        app.handle_action(Action::Char(c));
    }
    assert_eq!(app.palette_query, "jobs");
    assert!(app.prompt.is_empty(), "palette text must not leak into the prompt");
    let out = app.handle_action(Action::Submit);
    assert!(matches!(out, kaval_tui::state::OpOutcome::None), "no op sent to the engine");
    assert_eq!(app.overlay, kaval_tui::Overlay::Jobs);
}

#[test]
fn palette_unknown_command_closes_and_sends_nothing() {
    use kaval_tui::keymap::Action;
    let mut app = kaval_tui::App::new();
    app.handle_action(Action::OpenPalette);
    for c in "zzzz".chars() {
        app.handle_action(Action::Char(c));
    }
    let out = app.handle_action(Action::Submit);
    assert!(matches!(out, kaval_tui::state::OpOutcome::None));
}

#[test]
fn plain_letters_typed_in_prompt_are_text_not_hotkeys() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut app = kaval_tui::App::new();
    for c in "python box zip [1]".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    assert_eq!(app.prompt, "python box zip [1]");
}

#[test]
fn pane_hotkeys_still_work_in_swarm_with_empty_prompt() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut app = kaval_tui::App::new();
    app.swarm = true;
    app.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE));
    assert!(app.prompt.is_empty(), "z is a zoom hotkey in swarm with an empty prompt");
}

#[test]
fn page_up_scrolls_and_end_follows() {
    use kaval_tui::keymap::Action;
    let mut app = kaval_tui::App::new();
    app.handle_action(Action::ScrollUp);
    assert_eq!(app.scroll, 5);
    app.handle_action(Action::ScrollDown);
    assert_eq!(app.scroll, 0);
    app.handle_action(Action::ScrollUp);
    app.handle_action(Action::ScrollEnd);
    assert_eq!(app.scroll, 0);
}

#[test]
fn job_started_shows_the_command_and_running_state() {
    let mut app = App::new();
    app.handle_event(Event::JobStarted { id: "job-1".into(), command: "sleep 4; echo BG".into() });
    assert_eq!(app.jobs.len(), 1);
    assert_eq!(app.jobs[0].command, "sleep 4; echo BG");
    assert!(app.jobs[0].is_running());
    // The later completion updates the same row instead of adding another.
    app.handle_event(Event::JobUpdated { id: "job-1".into(), state: JobState::Completed { exit_code: 0 } });
    assert_eq!(app.jobs.len(), 1);
    assert_eq!(app.jobs[0].command, "sleep 4; echo BG");
    assert!(!app.jobs[0].is_running());
}

#[test]
fn untagged_output_feeds_the_lead_pane() {
    let mut app = kaval_tui::mock::swarm_app();
    let before = app.panes.iter().find(|p| p.name == "lead").unwrap().stream.len();
    app.handle_event(Event::TextDelta { text: "hello from lead".into() });
    let lead = app.panes.iter().find(|p| p.name == "lead").unwrap();
    assert_eq!(lead.stream.len(), before + 1);
}

#[test]
fn empty_context_title_has_no_negative_zero() {
    let out = kaval_tui::render_to_string(&{
        let mut a = App::new();
        a.overlay = kaval_tui::app::Overlay::Context;
        a
    }, 100, 30);
    assert!(!out.contains("-0k"), "{out}");
}

#[test]
fn context_snapshot_fills_the_inspector() {
    let mut app = App::new();
    app.handle_event(Event::Context {
        items: vec![
            kaval_protocol::ContextItemInfo { label: "system prompt".into(), count: 1, tokens: 800, pinned: true },
            kaval_protocol::ContextItemInfo { label: "transcript".into(), count: 12, tokens: 2_400, pinned: false },
        ],
        total_tokens: 3_200,
        budget_tokens: 200_000,
    });
    assert_eq!(app.context.len(), 2);
    assert_eq!(app.context[1].label, "transcript");
    assert_eq!(app.context[1].count, 12);
    assert_eq!(app.context_tokens(), 3_200);
    // The screen measures against the engine's real budget, not the default.
    assert_eq!(app.budget.token_budget, 200_000);
}

#[test]
fn session_tree_snapshot_nests_forks_and_marks_the_head() {
    let mut app = App::new();
    app.handle_event(Event::SessionTree {
        branches: vec![
            kaval_protocol::BranchInfo {
                id: 1,
                parent: None,
                fork_at: None,
                events: 12,
                head: false,
                last_stop: Some(StopReason::EndTurn),
            },
            kaval_protocol::BranchInfo {
                id: 2,
                parent: Some(1),
                fork_at: Some(9),
                events: 4,
                head: true,
                last_stop: Some(StopReason::Cancelled),
            },
        ],
    });
    assert_eq!(app.sessions.len(), 1, "one root: {:?}", app.sessions);
    let root = &app.sessions[0];
    assert!(root.label.starts_with("main"), "{:?}", root.label);
    assert!(root.label.contains("12 events"), "{:?}", root.label);
    assert_eq!(root.outcome.as_deref(), Some("✓ done"));
    assert_eq!(root.children.len(), 1);
    let fork = &root.children[0];
    assert!(fork.label.contains("branch-2"), "{:?}", fork.label);
    assert!(fork.label.contains("from event-9"), "{:?}", fork.label);
    assert!(fork.current, "the head branch is the current one");
    assert!(!root.current);
    assert!(fork.outcome.as_deref().unwrap_or("").contains("cancelled"));
}

#[test]
fn ctrl_w_deletes_the_word_before_the_cursor() {
    let mut app = App::new();
    app.insert_text("cargo test --lib");
    app.handle_key(key(KeyCode::Char('w'), KeyModifiers::CONTROL));
    assert_eq!(app.prompt, "cargo test ");
}

#[test]
fn ctrl_u_and_ctrl_k_kill_to_the_prompt_edges() {
    let mut app = App::new();
    app.insert_text("alpha beta gamma");
    // Put the cursor between "beta" and " gamma".
    for _ in 0..6 {
        app.handle_key(key(KeyCode::Left, KeyModifiers::NONE));
    }
    app.handle_key(key(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert_eq!(app.prompt, "alpha beta");
    app.handle_key(key(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert_eq!(app.prompt, "");
    assert_eq!(app.prompt_cursor, 0);

    app.insert_text("kept");
    assert_eq!(app.prompt, "kept", "editing continues after a kill");
}

#[test]
fn connect_flow_stores_the_exa_search_key() {
    let mut app = App::new();
    app.handle_action(keymap::Action::OpenConnect);
    assert_eq!(app.overlay, Overlay::Connect);

    // The catalogue lists chat providers and the search key; Exa is the last
    // row before "Custom".
    let exa = kaval_tui::screens::connect::catalogue()
        .iter()
        .position(|entry| entry.id == "exa")
        .expect("Exa is in the catalogue");
    for _ in 0..exa {
        app.handle_key(key(KeyCode::Down, KeyModifiers::NONE));
    }
    app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        matches!(&app.connect, kaval_tui::state::ConnectState::EnterKey { provider, .. } if provider == "exa"),
        "enter on Exa opens its key field: {:?}",
        app.connect
    );

    for c in "exa-test-key".chars() {
        app.handle_key(key(KeyCode::Char(c), KeyModifiers::NONE));
    }
    let outcome = app.handle_key(key(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        outcome,
        OpOutcome::Send(Op::SetApiKey {
            provider: "exa".to_string(),
            api_key: "exa-test-key".to_string(),
        })
    );
    assert_eq!(app.overlay, Overlay::None, "the overlay closes after storing");
}

#[test]
fn web_search_approvals_are_tagged_as_network() {
    let mut app = App::new();
    app.handle_event(Event::ApprovalNeeded {
        id: "1".to_string(),
        tool: "web_search".to_string(),
        summary: "rust async book".to_string(),
    });
    assert_eq!(app.approvals[0].risk, "network");
    assert_eq!(app.overlay, Overlay::Approval);
}

#[test]
fn an_auth_error_points_at_the_connect_flow() {
    let mut app = App::new();
    app.handle_event(Event::TurnComplete {
        stop: StopReason::Error("401 Unauthorized: invalid api key".to_string()),
    });
    let err = app.error.expect("an error banner");
    assert!(err.contains("/connect"), "error was {err:?}");

    // A plain failure is quoted without the key advice.
    let mut app = App::new();
    app.handle_event(Event::TurnComplete {
        stop: StopReason::Error("provider 500".to_string()),
    });
    assert_eq!(app.error.as_deref(), Some("provider 500"));
}

// -----------------------------------------------------------------------
// Phase A: provider chips, r/p shortcuts, /search handling
// -----------------------------------------------------------------------

#[test]
fn phase_a_provider_chips_list_all_then_distinct_providers_in_order() {
    let app = kaval_tui::mock::model_picker_app();
    let chips = kaval_tui::screens::model_picker::provider_chips(&app);
    assert_eq!(
        chips,
        vec!["all", "openrouter", "groq", "anthropic"]
    );
}

#[test]
fn phase_a_provider_chips_empty_models_yields_just_all() {
    let app = kaval_tui::App::new();
    let chips = kaval_tui::screens::model_picker::provider_chips(&app);
    assert_eq!(chips, vec!["all"]);
}

#[test]
fn phase_a_visible_indices_all_chip_returns_every_model() {
    let app = kaval_tui::mock::model_picker_app();
    let visible = kaval_tui::screens::model_picker::visible_indices(&app);
    assert_eq!(visible, vec![0, 1, 2]);
}

#[test]
fn phase_a_visible_indices_chip_filters_to_provider() {
    let mut app = kaval_tui::mock::model_picker_app();
    app.overlay = kaval_tui::Overlay::ModelPicker;
    // chip 1 = openrouter -> only model 0
    app.model_provider_chip = 1;
    assert_eq!(
        kaval_tui::screens::model_picker::visible_indices(&app),
        vec![0]
    );
    // chip 2 = groq -> only model 1
    app.model_provider_chip = 2;
    assert_eq!(
        kaval_tui::screens::model_picker::visible_indices(&app),
        vec![1]
    );
    // chip 3 = anthropic -> only model 2
    app.model_provider_chip = 3;
    assert_eq!(
        kaval_tui::screens::model_picker::visible_indices(&app),
        vec![2]
    );
}

#[test]
fn phase_a_visible_indices_combines_chip_and_name_filter() {
    let mut app = kaval_tui::mock::model_picker_app();
    app.model_provider_chip = 0;
    app.model_filter = "claude".to_string();
    assert_eq!(
        kaval_tui::screens::model_picker::visible_indices(&app),
        vec![2]
    );
    // chip for anthropic plus a non-matching filter -> empty
    app.model_provider_chip = 3;
    app.model_filter = "zzz".to_string();
    assert!(kaval_tui::screens::model_picker::visible_indices(&app).is_empty());
}

#[test]
fn phase_a_tab_cycles_provider_chips_and_resets_cursor() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut app = kaval_tui::mock::model_picker_app();
    app.overlay = kaval_tui::Overlay::ModelPicker;
    app.model_cursor = 2;
    app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.model_provider_chip, 1);
    assert_eq!(app.model_cursor, 0);
    // cycle to the end and wrap
    let n = kaval_tui::screens::model_picker::provider_chips(&app).len();
    for _ in 0..(n - 1) {
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    }
    assert_eq!(app.model_provider_chip, 0);
}

#[test]
fn phase_a_r_shortcut_emits_refresh_models() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut app = kaval_tui::mock::model_picker_app();
    app.overlay = kaval_tui::Overlay::ModelPicker;
    let outcome = app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    assert_eq!(outcome, kaval_tui::state::OpOutcome::Send(kaval_protocol::Op::RefreshModels));
    assert_eq!(app.overlay, kaval_tui::Overlay::ModelPicker, "picker stays open");
}

#[test]
fn phase_a_p_shortcut_emits_probe_model_for_selected() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut app = kaval_tui::mock::model_picker_app();
    app.overlay = kaval_tui::Overlay::ModelPicker;
    app.model_cursor = 1;
    let outcome = app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
    match outcome {
        kaval_tui::state::OpOutcome::Send(kaval_protocol::Op::ProbeModel { model }) => {
            assert_eq!(model, "llama-3.3-70b");
        }
        other => panic!("expected ProbeModel, got {other:?}"),
    }
}

#[test]
fn phase_a_p_shortcut_with_no_selection_emits_nothing() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut app = kaval_tui::App::new();
    app.overlay = kaval_tui::Overlay::ModelPicker;
    // no models -> no selection
    let outcome = app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
    assert!(matches!(outcome, kaval_tui::state::OpOutcome::None));
}

#[test]
fn phase_a_search_without_exa_opens_connect_on_exa() {
    use kaval_tui::keymap::Action;
    let mut app = kaval_tui::App::new();
    app.insert_text("/search rust async");
    let outcome = app.handle_action(Action::Submit);
    assert!(matches!(outcome, kaval_tui::state::OpOutcome::None));
    assert_eq!(app.overlay, kaval_tui::Overlay::Connect);
    assert!(matches!(
        app.connect,
        kaval_tui::state::ConnectState::SelectProvider
    ));
    // connect_cursor points at the Exa entry.
    let exa = kaval_tui::screens::connect::catalogue()
        .iter()
        .position(|e| e.id == "exa")
        .expect("exa in catalogue");
    assert_eq!(app.connect_cursor, exa);
}

#[test]
fn phase_a_search_with_exa_key_sends_transformed_message() {
    use kaval_protocol::ProviderInfo;
    use kaval_tui::keymap::Action;
    let mut app = kaval_tui::App::new();
    app.providers = vec![ProviderInfo {
        id: "exa".into(),
        label: "Exa".into(),
        has_key: true,
    }];
    app.insert_text("/search rust async");
    let outcome = app.handle_action(Action::Submit);
    match outcome {
        kaval_tui::state::OpOutcome::Send(kaval_protocol::Op::SendUserMessage { text }) => {
            assert_eq!(text, "search the web for: rust async");
        }
        other => panic!("expected SendUserMessage, got {other:?}"),
    }
    // transcript records the original command text
    assert!(app.transcript.iter().any(|l| matches!(
        l,
        kaval_tui::state::TranscriptLine::User(t) if t == "/search rust async"
    )));
}

#[test]
fn phase_a_search_empty_query_shows_usage() {
    use kaval_protocol::ProviderInfo;
    use kaval_tui::keymap::Action;
    let mut app = kaval_tui::App::new();
    app.providers = vec![ProviderInfo {
        id: "exa".into(),
        label: "Exa".into(),
        has_key: true,
    }];
    app.insert_text("/search");
    let outcome = app.handle_action(Action::Submit);
    assert!(matches!(outcome, kaval_tui::state::OpOutcome::None));
    assert!(app.transcript.iter().any(|l| matches!(
        l,
        kaval_tui::state::TranscriptLine::Note(n) if n == "usage: /search <query>"
    )));
}

#[test]
fn phase_a_search_is_case_insensitive_command() {
    use kaval_protocol::ProviderInfo;
    use kaval_tui::keymap::Action;
    let mut app = kaval_tui::App::new();
    app.providers = vec![ProviderInfo {
        id: "exa".into(),
        label: "Exa".into(),
        has_key: true,
    }];
    app.insert_text("/SEARCH hello");
    let outcome = app.handle_action(Action::Submit);
    match outcome {
        kaval_tui::state::OpOutcome::Send(kaval_protocol::Op::SendUserMessage { text }) => {
            assert_eq!(text, "search the web for: hello");
        }
        other => panic!("expected SendUserMessage, got {other:?}"),
    }
}

#[test]
fn phase_a_search_does_not_match_searching_prefix() {
    use kaval_tui::keymap::Action;
    // "/searching" is not the /search command: it falls through (empty prompt send).
    let mut app = kaval_tui::App::new();
    app.insert_text("/searching foo");
    let outcome = app.handle_action(Action::Submit);
    // no exa key -> but because not a search command, it is treated as a normal
    // (non-empty) message send.
    assert!(matches!(
        outcome,
        kaval_tui::state::OpOutcome::Send(kaval_protocol::Op::SendUserMessage { .. })
    ));
}

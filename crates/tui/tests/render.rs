//! Hermetic rendering tests using substring assertions (no `insta`).

use kaval_tui::mock;
use kaval_tui::render_to_string;

#[test]
fn main_screen_renders_key_substrings() {
    let app = mock::main_app();
    for width in [80u16, 100, 140] {
        let out = render_to_string(&app, width, 40);
        assert!(out.contains("kaval"), "width {width}: missing kaval\n{out}");
        assert!(out.contains("TASKS"), "width {width}: missing TASKS\n{out}");
        assert!(out.contains("JOBS"), "width {width}: missing JOBS\n{out}");
        assert!(out.contains("cargo test"), "width {width}: missing job cmd\n{out}");
        assert!(out.contains("plan"), "width {width}: missing mode\n{out}");
        assert!(out.contains("Run full test suite"), "width {width}: missing todo\n{out}");
    }
}

#[test]
fn compact_dock_renders_two_row_status() {
    let app = mock::compact_app();
    for width in [80u16, 100, 140] {
        let out = render_to_string(&app, width, 40);
        assert!(out.contains("Alt+T"), "width {width}: missing Alt+T hint\n{out}");
        assert!(out.contains("cargo test"), "width {width}: missing job\n{out}");
        assert!(out.contains("poll"), "width {width}: missing poll\n{out}");
    }
}

#[test]
fn swarm_grid_renders_all_panes() {
    let app = mock::swarm_app();
    for width in [80u16, 100, 140] {
        let out = render_to_string(&app, width, 40);
        assert!(out.contains("lead"), "width {width}: missing lead\n{out}");
        assert!(out.contains("builder-1"), "width {width}: missing builder-1\n{out}");
        assert!(out.contains("builder-2"), "width {width}: missing builder-2\n{out}");
        assert!(out.contains("reviewer"), "width {width}: missing reviewer\n{out}");
        assert!(out.contains("Tab focus"), "width {width}: missing footer\n{out}");
    }
}

#[test]
fn swarm_falls_back_to_tabs_below_80_cols() {
    let app = mock::swarm_app();
    let out = render_to_string(&app, 70, 40);
    // Tabs mode shows all agent names in the header strip.
    assert!(out.contains("lead"), "missing lead in tabs\n{out}");
    assert!(out.contains("builder-1"), "missing builder-1 in tabs\n{out}");
}

#[test]
fn approval_modal_lists_actions() {
    let app = mock::approval_app();
    let out = render_to_string(&app, 100, 40);
    assert!(out.contains("Approve 3 actions"), "missing title\n{out}");
    assert!(out.contains("edit_file"), "missing edit_file\n{out}");
    assert!(out.contains("cargo test --lib"), "missing shell cmd\n{out}");
}

#[test]
fn model_picker_shows_providers_and_stale() {
    let app = mock::model_picker_app();
    let out = render_to_string(&app, 100, 40);
    assert!(out.contains("Models"), "missing title\n{out}");
    assert!(out.contains("openrouter"), "missing provider\n{out}");
    assert!(out.contains("nemotron-3-super"), "missing model\n{out}");
    assert!(out.contains("stale"), "missing stale mark\n{out}");
}

#[test]
fn session_tree_shows_nodes() {
    let app = mock::session_tree_app();
    let out = render_to_string(&app, 100, 40);
    assert!(out.contains("root"), "missing root\n{out}");
    assert!(out.contains("add OAuth"), "missing child\n{out}");
    assert!(out.contains("current"), "missing current marker\n{out}");
}

#[test]
fn context_inspector_shows_items() {
    let app = mock::context_app();
    let out = render_to_string(&app, 100, 40);
    assert!(out.contains("Context"), "missing title\n{out}");
    assert!(out.contains("system prompt"), "missing item\n{out}");
    assert!(out.contains("transcript"), "missing transcript item\n{out}");
}

#[test]
fn budget_statusline_renders() {
    let mut app = mock::main_app();
    app.budget.budget_mode = true;
    app.budget.cap = 0.5;
    app.budget.time_cap_secs = 120;
    let out = render_to_string(&app, 100, 40);
    assert!(out.contains("budget"), "missing budget label\n{out}");
}

#[test]
fn error_statusline_renders() {
    let mut app = mock::main_app();
    app.error = Some("provider 429 - retry in 12s".to_string());
    let out = render_to_string(&app, 100, 40);
    assert!(out.contains("provider 429"), "missing error text\n{out}");
}

#[test]
fn transcript_follows_newest_output_when_it_overflows() {
    use kaval_tui::state::TranscriptLine;
    let mut app = kaval_tui::App::new();
    for i in 0..80 {
        app.transcript.push(TranscriptLine::Assistant(format!("message number {i}")));
    }
    let out = render_to_string(&app, 100, 30);
    assert!(out.contains("message number 79"), "newest line must be visible\n{out}");
    assert!(!out.contains("message number 0 "), "oldest line scrolled away\n{out}");
}

#[test]
fn scrolled_back_transcript_shows_older_lines_and_a_follow_hint() {
    use kaval_tui::state::TranscriptLine;
    let mut app = kaval_tui::App::new();
    for i in 0..80 {
        app.transcript.push(TranscriptLine::Assistant(format!("message number {i}")));
    }
    app.scroll = 40;
    let out = render_to_string(&app, 100, 30);
    assert!(out.contains("End: follow"), "hint missing\n{out}");
    assert!(!out.contains("message number 79"), "newest is below the viewport\n{out}");
    assert!(out.contains("message number 6"), "older lines must be visible\n{out}");
}

#[test]
fn multiline_tool_output_is_one_summary_row() {
    use kaval_tui::state::TranscriptLine;
    let mut app = kaval_tui::App::new();
    app.transcript.push(TranscriptLine::ToolDone {
        name: "grep".into(),
        detail: "first hit\nsecond hit\nthird hit".into(),
    });
    let out = render_to_string(&app, 100, 30);
    // However many lines the tool printed, it is a single transcript row.
    assert!(out.contains("first hit"), "{out}");
    assert_eq!(out.lines().filter(|l| l.contains("grep")).count(), 1, "{out}");
}

#[test]
fn approval_modal_is_sized_to_its_content() {
    let app = mock::approval_app();
    let out = render_to_string(&app, 100, 40);
    let top = out.lines().position(|l| l.contains("Approve")).expect("title");
    let bottom = out.lines().collect::<Vec<_>>().iter().rposition(|l| l.contains('╰')).expect("bottom border");
    assert!(bottom - top < 14, "modal is {} rows tall\n{out}", bottom - top);
}

#[test]
fn empty_jobs_and_sessions_explain_themselves() {
    use kaval_tui::app::Overlay;
    let mut app = kaval_tui::App::new();
    app.overlay = Overlay::Jobs;
    let out = render_to_string(&app, 100, 30);
    assert!(out.contains("no background jobs yet"), "{out}");
    assert!(out.contains("in the background"), "{out}");

    let mut app = kaval_tui::App::new();
    app.overlay = Overlay::SessionTree;
    let out = render_to_string(&app, 100, 30);
    assert!(out.contains("no sessions"), "{out}");
}

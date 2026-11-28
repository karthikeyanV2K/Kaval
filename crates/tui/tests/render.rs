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

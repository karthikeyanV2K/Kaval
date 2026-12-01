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
fn main_screen_shows_the_timeline_first_and_dock_order() {
    let app = mock::main_app();
    for width in [80u16, 100, 140] {
        let out = render_to_string(&app, width, 40);
        assert!(out.contains("TIMELINE"), "width {width}: missing timeline\n{out}");
        assert!(
            out.contains("●──◐──○"),
            "width {width}: timeline glyphs do not show 1 of 3 done\n{out}"
        );
        // README section 10.1 dock order: TIMELINE, TASKS, ACTIVITY, JOBS, POLL.
        let at = |needle: &str| {
            out.find(needle)
                .unwrap_or_else(|| panic!("width {width}: missing {needle}\n{out}"))
        };
        assert!(at("TIMELINE") < at("TASKS"), "width {width}\n{out}");
        assert!(at("TASKS") < at("ACTIVITY"), "width {width}\n{out}");
        assert!(at("ACTIVITY") < at("JOBS"), "width {width}\n{out}");
        assert!(at("JOBS") < at("POLL"), "width {width}\n{out}");
    }
}

#[test]
fn main_screen_header_shows_cwd_and_branch_on_a_wide_terminal() {
    let app = mock::main_app();
    let out = render_to_string(&app, 100, 40);
    assert!(out.contains("~/proj"), "missing cwd\n{out}");
    assert!(out.contains("main"), "missing branch\n{out}");
}

#[test]
fn statusline_lists_every_mode_with_the_active_one_chipped() {
    let app = mock::main_app();
    let out = render_to_string(&app, 100, 40);
    let line = out
        .lines()
        .find(|l| l.contains("▸") && l.contains("auto"))
        .expect("mode segments missing");
    assert!(line.contains("plan"), "{line}");
    assert!(line.contains("edit"), "{line}");
    assert!(line.contains("ctx"), "{line}");
    assert!(line.contains('$'), "{line}");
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
fn approval_modal_ticks_safe_rows_and_leaves_the_network_one() {
    let app = mock::approval_app();
    let out = render_to_string(&app, 100, 40);
    assert!(out.contains("[✓]"), "missing ticked row\n{out}");
    assert!(out.contains("[ ]"), "missing unticked row\n{out}");
    assert!(out.contains("space"), "missing tick hint\n{out}");
    assert!(out.contains("approve selected"), "missing approve hint\n{out}");
}

#[test]
fn model_picker_marks_the_current_model() {
    let app = mock::model_picker_app();
    let out = render_to_string(&app, 100, 40);
    assert_eq!(out.matches('◉').count(), 1, "exactly one current model\n{out}");
    assert!(out.contains('○'), "other rows need the empty mark\n{out}");
    assert!(out.contains("set key"), "missing key hint\n{out}");
}

#[test]
fn diff_view_counts_its_own_hunks_instead_of_the_mock_numbers() {
    let app = mock::diff_app();
    let out = render_to_string(&app, 100, 40);
    assert!(out.contains("src/auth.rs"), "missing file\n{out}");
    assert!(out.contains("+2"), "missing added count\n{out}");
    assert!(out.contains("−1"), "missing removed count\n{out}");
    assert!(out.contains("1 hunk"), "missing hunk count\n{out}");
}

#[test]
fn job_monitor_shows_the_output_tail() {
    let app = mock::jobs_app();
    let out = render_to_string(&app, 100, 40);
    assert!(out.contains("output of"), "missing output heading\n{out}");
    assert!(out.contains("3846"), "missing pid\n{out}");
    assert!(
        out.contains("parser::tests::empty"),
        "missing job output\n{out}"
    );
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

/// Asserts the frame is exactly the requested size and nothing overflows it.
fn assert_frame_size(out: &str, width: u16, height: u16) {
    // `lines()` drops a trailing blank row, so split on the separator instead.
    assert_eq!(out.split('\n').count(), height as usize, "wrong height\n{out}");
    for line in out.lines() {
        assert!(
            line.chars().count() <= width as usize,
            "line is {} cols wide, over {width}: {line:?}",
            line.chars().count()
        );
    }
}

#[test]
fn main_screen_fits_80x24() {
    let out = render_to_string(&mock::main_app(), 80, 24);
    assert_frame_size(&out, 80, 24);
    for needle in ["kaval", "TASKS", "JOBS", "cargo test", "input", "1 job"] {
        assert!(out.contains(needle), "80x24: missing {needle}\n{out}");
    }
    // The dock is short here (6 body rows), so it drops whole sections rather
    // than ending on a header with its rows cut off.
    let lines: Vec<&str> = out.lines().collect();
    let top = lines.iter().position(|l| l.contains("monitor")).expect("dock");
    let bottom = lines
        .iter()
        .rposition(|l| l.starts_with('╰'))
        .expect("dock bottom");
    let body: Vec<&&str> = lines[top + 1..bottom].iter().collect();
    let last = body.last().expect("dock body");
    assert!(!last.trim_end_matches('│').trim().is_empty(), "dock ends blank\n{out}");
    for (i, line) in body.iter().enumerate() {
        let is_header = line.contains("TASKS") || line.contains("JOBS") || line.contains("ACTIVITY");
        if is_header {
            let has_row = body[i + 1..]
                .iter()
                .any(|l| !l.contains('─') && l.trim_end_matches('│').trim().len() > 2);
            assert!(has_row, "header `{}` has no rows under it\n{out}", line.trim());
        }
    }
}

#[test]
fn context_inspector_reads_a_live_snapshot_at_80x24() {
    use kaval_protocol::{ContextItemInfo, Event};
    use kaval_tui::app::Overlay;
    let mut app = kaval_tui::App::new();
    app.overlay = Overlay::Context;
    app.handle_event(Event::Context {
        items: vec![
            ContextItemInfo { label: "system prompt".into(), count: 1, tokens: 812, pinned: true },
            ContextItemInfo { label: "transcript".into(), count: 24, tokens: 4_210, pinned: false },
            ContextItemInfo { label: "tool output".into(), count: 6, tokens: 9_930, pinned: false },
        ],
        total_tokens: 14_952,
        budget_tokens: 200_000,
    });
    let out = render_to_string(&app, 80, 24);
    assert_frame_size(&out, 80, 24);
    for needle in ["Context", "14k / 200k tokens", "×24", "4.2k", "7% of 200k", "pinned"] {
        assert!(out.contains(needle), "missing {needle}\n{out}");
    }
    let top = out.lines().position(|l| l.contains("Context")).expect("title");
    let rows: Vec<&str> = out.lines().collect();
    let bottom = rows.iter().rposition(|l| l.contains('╰')).expect("bottom");
    assert!(bottom - top < 12, "modal is {} rows tall\n{out}", bottom - top);
}

#[test]
fn session_tree_reads_a_live_snapshot_at_80x24() {
    use kaval_protocol::{BranchInfo, Event, StopReason};
    use kaval_tui::app::Overlay;
    let mut app = kaval_tui::App::new();
    app.overlay = Overlay::SessionTree;
    app.handle_event(Event::SessionTree {
        branches: vec![BranchInfo {
            id: 1,
            parent: None,
            fork_at: None,
            events: 137,
            head: true,
            last_stop: Some(StopReason::EndTurn),
        }],
    });
    let out = render_to_string(&app, 80, 24);
    assert_frame_size(&out, 80, 24);
    for needle in ["Session tree", "main", "137 events", "✓ done", "current"] {
        assert!(out.contains(needle), "missing {needle}\n{out}");
    }
    let top = out.lines().position(|l| l.contains("Session tree")).expect("title");
    let rows: Vec<&str> = out.lines().collect();
    let bottom = rows.iter().rposition(|l| l.contains('╰')).expect("bottom");
    assert!(bottom - top < 8, "modal is {} rows tall\n{out}", bottom - top);
}

#[test]
fn connect_overlay_lists_exa_and_its_key_page() {
    use kaval_tui::app::Overlay;
    let mut app = kaval_tui::App::new();
    app.overlay = Overlay::Connect;
    // The selected row shows where to create its key, so park on Exa.
    app.connect_cursor = kaval_tui::screens::connect::catalogue()
        .iter()
        .position(|entry| entry.id == "exa")
        .expect("Exa is in the catalogue");
    let out = render_to_string(&app, 100, 30);
    assert_frame_size(&out, 100, 30);
    for needle in [
        "Connect",
        "Exa (web search)",
        "not set",
        "create a key at https://dashboard.exa.ai/api-keys",
    ] {
        assert!(out.contains(needle), "missing {needle}\n{out}");
    }
}

#[test]
fn connect_key_entry_is_masked_and_says_where_the_key_goes() {
    use kaval_tui::app::Overlay;
    use kaval_tui::state::ConnectState;
    let mut app = kaval_tui::App::new();
    app.overlay = Overlay::Connect;
    app.connect = ConnectState::EnterKey {
        provider: "exa".to_string(),
        key: "secret-key".to_string(),
    };
    let out = render_to_string(&app, 100, 30);
    assert!(out.contains("api key for Exa (web search)"), "{out}");
    assert!(!out.contains("secret-key"), "the key must stay masked\n{out}");
    assert!(out.contains("**********"), "ten masked characters\n{out}");
}

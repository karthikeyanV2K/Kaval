//! Main screen: app bar, transcript, monitor dock, input box, statusline.
//!
//! The transcript is wrapped up front (see [`crate::wrap`]) so the viewport can
//! follow streaming output, scroll by page, and show a scrollbar — a paragraph
//! with built-in wrapping cannot do any of those.

use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap,
};
use ratatui::Frame;

use crate::layout;
use crate::screens::{self, canvas, fill, hint_bar, panel, rule, section};
use crate::screens::statusline;
use crate::state::{DockState, TodoState, TranscriptLine};
use crate::theme::{self, glyph};
use crate::wrap;
use crate::App;

/// Renders the main (single-agent) screen.
pub fn render(app: &App, frame: &mut Frame, area: Rect) {
    let content_rows = if app.dock == DockState::Expanded {
        // +2 for the panel border.
        dock_lines(app, area.width.saturating_sub(2)).len() as u16 + 2
    } else {
        0
    };
    let bands = layout::main_bands_fit(area, app.dock, content_rows);
    app.set_bands(bands);
    canvas(frame, area);
    render_header(app, frame, bands.header);
    render_transcript(app, frame, bands.transcript);
    if bands.dock.height > 0 {
        render_dock(app, frame, bands.dock);
    }
    render_prompt(app, frame, bands.prompt);
    statusline::render(app, frame, bands.footer);
}

// ---------------------------------------------------------------------------
// App bar
// ---------------------------------------------------------------------------

fn render_header(app: &App, frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    fill(frame, area, theme::bar());
    frame.render_widget(
        Paragraph::new(screens::app_bar(app, area.width)).style(theme::bar()),
        area,
    );
}

// ---------------------------------------------------------------------------
// Transcript
// ---------------------------------------------------------------------------

fn render_transcript(app: &App, frame: &mut Frame, area: Rect) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    if app.transcript.is_empty() {
        render_welcome(frame, area);
        return;
    }

    // One column is reserved for the scrollbar gutter.
    let width = area.width.saturating_sub(1).max(8) as usize;
    let lines = transcript_lines(app, width);
    let total = lines.len();
    let height = area.height as usize;
    let max_start = total.saturating_sub(height);
    let start = max_start.saturating_sub(app.scroll as usize);

    // Remember what each visible row holds, so a click can copy it.
    app.clear_transcript_rows();
    let mut visible: Vec<Line<'static>> = Vec::new();
    for (i, (line, copy)) in lines.iter().skip(start).take(height).enumerate() {
        if let Some(text) = copy {
            app.push_transcript_row(area.y + i as u16, text);
        }
        visible.push(line.clone());
    }
    frame.render_widget(Paragraph::new(visible), area);

    // Scrolled back: say how to get back to the live tail.
    if app.scroll > 0 && total > height {
        let hint = " ↓ End: follow ";
        let w = hint.chars().count() as u16;
        if area.width > w + 2 {
            let r = Rect {
                x: area.x + area.width - w - 2,
                y: area.y + area.height - 1,
                width: w,
                height: 1,
            };
            frame.render_widget(Paragraph::new(Span::styled(hint, theme::chip(theme::accent()))), r);
        }
    }

    if total > height {
        let mut state = ScrollbarState::new(total).position(start);
        let bar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(Some("│"))
            .track_style(theme::fg(theme::border()))
            .thumb_symbol("┃")
            .thumb_style(theme::fg(theme::accent()));
        frame.render_stateful_widget(bar, area, &mut state);
    }
}

fn render_welcome(frame: &mut Frame, area: Rect) {
    let popup = layout::centered(area, 70, 40);
    let lines = vec![
        Line::from(Span::styled(
            format!("{} Kaval", glyph::AGENT),
            theme::bold_fg(theme::accent()),
        )),
        Line::from(Span::styled(
            "Agentic coding in plan, edit, or auto mode.",
            theme::body(),
        )),
        Line::from(""),
        hint_bar(&[
            ("enter", "send"),
            ("tab", "mode"),
            ("alt+t", "dock"),
            ("/", "commands"),
        ]),
    ];
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), popup);
}

/// Flattens the transcript into wrapped, styled visual lines.
///
/// Each line carries the text a click should copy (`None` for headings and
/// blank rows, which have nothing worth copying).
fn transcript_lines(app: &App, width: usize) -> Vec<(Line<'static>, Option<String>)> {
    let mut lines: Vec<(Line<'static>, Option<String>)> = Vec::new();
    for entry in &app.transcript {
        match entry {
            TranscriptLine::User(text) => {
                lines.push((
                    Line::from(vec![
                        Span::styled(
                            format!(" {} you ", glyph::YOU),
                            theme::soft_chip(theme::accent()),
                        ),
                    ]),
                    None,
                ));
                push_body(&mut lines, text, width, theme::body());
                lines.push((Line::from(""), None));
            }
            TranscriptLine::Assistant(text) => {
                lines.push((
                    Line::from(Span::styled(
                        format!("{} kaval", glyph::AGENT),
                        theme::bold_fg(theme::accent()),
                    )),
                    None,
                ));
                push_body(&mut lines, text, width, theme::body());
                lines.push((Line::from(""), None));
            }
            TranscriptLine::Plan(text) => {
                lines.push((
                    Line::from(Span::styled(
                        format!("{} plan", glyph::PLAN),
                        theme::bold_fg(theme::warning()),
                    )),
                    None,
                ));
                push_body(&mut lines, text, width, theme::fg(theme::text()));
                lines.push((Line::from(""), None));
            }
            TranscriptLine::ToolRunning { name, detail, .. } => {
                let head = format!("  {} {name}", theme::spinner(app.tick));
                let used = head.chars().count() + 2;
                lines.push((
                    Line::from(vec![
                        Span::styled(head, theme::fg(theme::accent())),
                        Span::styled(
                            format!("  {}", wrap::one_line(detail, width.saturating_sub(used))),
                            theme::muted(),
                        ),
                    ]),
                    Some(detail.clone()),
                ));
            }
            TranscriptLine::ToolDone { name, detail } => {
                let failed = detail.starts_with("Error:") || detail.contains("\n\nError:");
                let (mark, color) = if failed {
                    (glyph::FAIL, theme::danger())
                } else {
                    (glyph::DONE, theme::success())
                };
                let head = format!("  {mark} {name}");
                let used = head.chars().count() + 2;
                lines.push((
                    Line::from(vec![
                        Span::styled(head, theme::fg(color)),
                        Span::styled(
                            format!("  {}", wrap::one_line(detail, width.saturating_sub(used))),
                            theme::muted(),
                        ),
                    ]),
                    Some(detail.clone()),
                ));
            }
            TranscriptLine::Note(text) => {
                lines.push((
                    Line::from(Span::styled(
                        format!("  {} {text}", glyph::BULLET),
                        theme::muted(),
                    )),
                    Some(text.clone()),
                ));
            }
        }
    }
    lines
}

/// Pushes a message body, wrapped and indented under its heading.
fn push_body(
    lines: &mut Vec<(Line<'static>, Option<String>)>,
    text: &str,
    width: usize,
    style: Style,
) {
    let indent = 2usize;
    let body_width = width.saturating_sub(indent).max(4);
    for chunk in wrap::wrap(text, body_width) {
        lines.push((
            Line::from(vec![
                Span::raw(" ".repeat(indent)),
                Span::styled(chunk.clone(), style),
            ]),
            Some(chunk),
        ));
    }
}

// ---------------------------------------------------------------------------
// Dock
// ---------------------------------------------------------------------------

fn render_dock(app: &App, frame: &mut Frame, area: Rect) {
    match app.dock {
        DockState::Compact => render_compact_dock(app, frame, area),
        _ => render_expanded_dock(app, frame, area),
    }
}

fn render_compact_dock(app: &App, frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    let timeline = if app.todos.is_empty() {
        "no tasks".to_string()
    } else {
        format!(
            "{} {}/{}",
            screens::timeline(app.done_todos(), app.todos.len()),
            app.done_todos(),
            app.todos.len()
        )
    };
    let job = app
        .jobs
        .iter()
        .find(|j| matches!(j.state, kaval_protocol::JobState::Running));
    let job_str = job
        .map(|j| format!("{} {}  pid {}", theme::spinner(app.tick), j.command, j.pid()))
        .unwrap_or_else(|| "no jobs".to_string());
    let poll = match job {
        Some(j) => format!(
            "poll  pid {}  {:02}:{:02}",
            j.pid(),
            j.age_secs / 60,
            j.age_secs % 60
        ),
        None => "polling  idle".to_string(),
    };

    let row1 = screens::bar_line(
        vec![
            Span::styled(timeline, theme::fg(theme::accent())),
            Span::raw("  "),
            Span::styled(job_str, theme::muted()),
        ],
        vec![Span::styled("Alt+T expand ", theme::key())],
        area.width,
    );
    let row2 = screens::bar_line(
        vec![Span::styled(poll, theme::muted())],
        vec![Span::styled("alt+j jobs ", theme::key())],
        area.width,
    );
    frame.render_widget(Paragraph::new(vec![row1, row2]), area);
}

fn render_expanded_dock(app: &App, frame: &mut Frame, area: Rect) {
    let meta = format!(
        "{} · {}",
        screens::count(app.todos.len(), "task"),
        screens::count(app.jobs.len(), "job")
    );
    let block = panel(format!("monitor  {meta}"), false);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 {
        return;
    }
    let lines = dock_lines_fit(app, inner.width, inner.height as usize);
    frame.render_widget(Paragraph::new(lines), inner);
}

/// Body of the expanded dock: tasks, activity (only while a tool runs), jobs, poll.
fn dock_lines(app: &App, body_width: u16) -> Vec<Line<'static>> {
    dock_lines_fit(app, body_width, usize::MAX)
}

/// Dock body limited to `max_rows`.
///
/// Durable state (tasks, jobs) is placed first and the ephemeral activity
/// strip last, so a short terminal drops whole sections instead of clipping a
/// section header in half. At 80x24 the dock gets 8 rows, which is enough for
/// the task list and the job row but not for the activity strip.
fn dock_lines_fit(app: &App, body_width: u16, max_rows: usize) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();

    // The jobs section is durable state (a running pid cannot be recovered
    // from the transcript), so it outranks the timeline summary when the dock
    // is short. At 80x24 the budget is six inner rows and the timeline is the
    // one section that can be summarised elsewhere (the compact dock).
    let tasks_need = if app.todos.is_empty() {
        1
    } else {
        1 + app.todos.len()
    };
    let jobs_need = if app.jobs.is_empty() {
        0
    } else {
        3 + app.jobs.len()
    };
    let timeline_fits = !app.todos.is_empty() && 1 + tasks_need + jobs_need <= max_rows;

    // TIMELINE leads the dock so the whole turn's progress is one glance, the
    // way README section 10.1 draws it.
    if timeline_fits {
        lines.push(Line::from(vec![
            Span::styled("TIMELINE", theme::bold_fg(theme::accent())),
            Span::styled(
                format!(
                    "  {}   {}/{}",
                    screens::timeline(app.done_todos(), app.todos.len()),
                    app.done_todos(),
                    app.todos.len()
                ),
                theme::muted(),
            ),
        ]));
    }

    if app.todos.is_empty() {
        lines.push(section("TASKS", "none yet"));
    } else {
        lines.push(section(
            "TASKS",
            &format!("{}/{}", app.done_todos(), app.todos.len()),
        ));
        for todo in &app.todos {
            let (mark, color) = match todo.state {
                TodoState::Done => (glyph::DONE, theme::success()),
                TodoState::Active => (glyph::POINTER, theme::warning()),
                TodoState::Pending => (glyph::WAIT, theme::dim()),
            };
            let used = 4;
            let text = wrap::truncate(&todo.text, (body_width as usize).saturating_sub(used));
            let note = todo
                .note
                .as_ref()
                .map(|n| format!("   {n}"))
                .unwrap_or_default();
            lines.push(Line::from(vec![
                Span::styled(format!(" {mark} "), theme::fg(color)),
                Span::styled(
                    text,
                    if todo.state == TodoState::Done {
                        theme::muted()
                    } else {
                        theme::body()
                    },
                ),
                Span::styled(note, theme::muted()),
            ]));
        }
    }

    // ACTIVITY comes before JOBS in the README dock order, but it is the only
    // section made of transient rows: it appears only while a tool actually
    // runs, and only when the durable job section still fits below it.
    let tool_running = app
        .transcript
        .iter()
        .any(|l| matches!(l, TranscriptLine::ToolRunning { .. }));
    let recent: Vec<&TranscriptLine> = app.transcript.iter().rev().take(3).rev().collect();
    if tool_running
        && !recent.is_empty()
        && lines.len() + 2 + recent.len() + jobs_need <= max_rows
    {
        if !lines.is_empty() {
            lines.push(rule(body_width));
        }
        lines.push(section("ACTIVITY", "recent"));
        for entry in recent {
            let (mark, color, text) = match entry {
                TranscriptLine::ToolDone { name, detail } => {
                    (glyph::DONE, theme::success(), format!("{name}  {detail}"))
                }
                TranscriptLine::ToolRunning { name, detail, .. } => (
                    theme::spinner(app.tick),
                    theme::accent(),
                    format!("{name}  {detail}"),
                ),
                TranscriptLine::User(t) => (glyph::YOU, theme::accent(), t.clone()),
                TranscriptLine::Assistant(t) => (glyph::AGENT, theme::accent(), t.clone()),
                TranscriptLine::Plan(t) => (glyph::PLAN, theme::warning(), t.clone()),
                TranscriptLine::Note(t) => (glyph::BULLET, theme::dim(), t.clone()),
            };
            lines.push(Line::from(vec![
                Span::styled(format!(" {mark} "), theme::fg(color)),
                Span::styled(
                    wrap::one_line(&text, (body_width as usize).saturating_sub(4)),
                    theme::muted(),
                ),
            ]));
        }
    }

    if !app.jobs.is_empty() {
        // The rule is a separator, not content: give it up before giving up
        // the job row on a short dock.
        let sep = usize::from(!lines.is_empty());
        let with_rule = lines.len() + sep + 1 + app.jobs.len();
        let show = with_rule <= max_rows || lines.len() + 1 + app.jobs.len() <= max_rows;
        if show && with_rule <= max_rows {
            lines.push(rule(body_width));
        }
        if !show {
            lines.truncate(max_rows);
            return lines;
        }
        lines.push(section(
            "JOBS",
            &format!("{} running", screens::count(app.running_jobs(), "job")),
        ));
        for job in &app.jobs {
            let color = match job.state {
                kaval_protocol::JobState::Running => theme::accent(),
                kaval_protocol::JobState::Completed { .. } => theme::success(),
                kaval_protocol::JobState::Failed { .. } => theme::danger(),
            };
            // Only a running job animates; a finished one shows its outcome.
            let mark = match job.state {
                kaval_protocol::JobState::Running => theme::spinner(app.tick),
                // `state_label` already carries the outcome glyph.
                _ => " ",
            };
            lines.push(Line::from(vec![
                Span::styled(format!(" {mark} "), theme::fg(color)),
                Span::styled(format!("{}  ", job.display_id()), theme::fg(color)),
                Span::styled(
                    if job.command == job.id {
                        String::new()
                    } else {
                        wrap::truncate(&job.command, (body_width as usize).saturating_sub(34))
                    },
                    theme::body(),
                ),
                Span::styled(format!("  {}", job.state_label()), theme::fg(color)),
                Span::styled(
                    format!("  {:02}:{:02}", job.age_secs / 60, job.age_secs % 60),
                    theme::muted(),
                ),
            ]));
        }
    }

    // The poll line repeats the running job's id and age, so it is the first
    // thing to give up when the dock is short.
    if let Some(job) = app
        .jobs
        .iter()
        .find(|j| matches!(j.state, kaval_protocol::JobState::Running))
    {
        if lines.len() + 2 <= max_rows {
            if !lines.is_empty() {
                lines.push(rule(body_width));
            }
            lines.push(Line::from(vec![
                Span::styled("POLL", theme::bold_fg(theme::accent())),
                Span::styled(
                    format!(
                        "  polling {}  {:02}:{:02}",
                        job.display_id(),
                        job.age_secs / 60,
                        job.age_secs % 60,
                    ),
                    theme::muted(),
                ),
            ]));
        }
    }

    lines.truncate(max_rows);
    lines
}

// ---------------------------------------------------------------------------
// Input
// ---------------------------------------------------------------------------

pub(crate) fn render_prompt(app: &App, frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    let focused = app.focus == crate::Focus::Prompt;
    let title = if app.busy {
        format!("input  {} working", theme::spinner(app.tick))
    } else {
        "input".to_string()
    };
    let block = panel(title, focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    app.set_prompt_inner(inner);
    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let prefix = format!("{} ", glyph::PROMPT);
    let prefix_w = wrap::width(&prefix);
    let cursor = {
        let mut c = app.prompt_cursor.min(app.prompt.len());
        while !app.prompt.is_char_boundary(c) {
            c -= 1;
        }
        c
    };

    if app.prompt.is_empty() {
        let line = Line::from(vec![
            Span::styled(prefix, theme::bold_fg(theme::accent())),
            Span::styled(
                "Ask kaval to build, fix, or explain — enter to send",
                theme::muted(),
            ),
        ]);
        frame.render_widget(Paragraph::new(line), inner);
        app.set_prompt_scroll(0);
        if focused {
            frame.set_cursor_position(Position::new(inner.x + prefix_w as u16, inner.y));
        }
        return;
    }

    // Keep the cursor on screen by scrolling the text left when it overflows.
    let cursor_col = wrap::width(&app.prompt[..cursor]);
    let avail = inner.width as usize;
    let scroll = (prefix_w + cursor_col + 1).saturating_sub(avail) as u16;
    app.set_prompt_scroll(scroll);

    let full = format!("{prefix}{}", app.prompt);
    let visible = if scroll == 0 {
        full
    } else {
        wrap::skip_width(&full, scroll as usize)
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(visible, theme::body()))),
        inner,
    );

    if focused {
        let x = (inner.x as usize + prefix_w + cursor_col)
            .saturating_sub(scroll as usize)
            .clamp(inner.x as usize, (inner.x + inner.width.saturating_sub(1)) as usize);
        frame.set_cursor_position(Position::new(x as u16, inner.y));
    }
}

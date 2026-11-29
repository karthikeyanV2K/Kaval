//! Main screen: header, transcript, dock, prompt, footer (README section 1, 2).

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Frame;

use crate::layout;
use crate::state::{DockState, TodoState, TranscriptLine};
use crate::screens::statusline;
use crate::theme::{self, glyph};

/// Renders the main (single-agent) screen.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let bands = layout::main_bands_fit(area, app.dock, dock_rows(app));
    render_header(app, frame, bands.header);
    render_transcript(app, frame, bands.transcript);
    if bands.dock.height > 0 {
        render_dock(app, frame, bands.dock);
    }
    render_prompt(app, frame, bands.prompt);
    statusline::render(app, frame, bands.footer);
}

fn render_header(app: &crate::App, frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    let model = if app.model.is_empty() {
        app.models
            .iter()
            .find(|m| !m.stale)
            .map(|m| format!("{} ({})", m.name, m.provider))
            .unwrap_or_else(|| "no model".to_string())
    } else {
        app.model.clone()
    };
    let (dir, branch) = workspace_label();
    let left = format!("{} kaval - {} - {} - {} ", glyph::AGENT, dir, branch, model);
    let right = format!(
        " ctx {}%   {}   {} tok   jobs {} ",
        app.ctx_pct,
        app.budget.money(),
        app.budget.tokens / 1000,
        app.running_jobs(),
    );
    let spans = vec![
        Span::styled(left, theme::bold_fg(theme::accent())),
        Span::styled(right, theme::fg(theme::dim())),
    ];
    let p = Paragraph::new(Line::from(spans));
    frame.render_widget(p, area);
}

/// Workspace directory name and git branch, resolved once per process.
fn workspace_label() -> &'static (String, String) {
    static LABEL: std::sync::OnceLock<(String, String)> = std::sync::OnceLock::new();
    LABEL.get_or_init(|| {
        let cwd = std::env::current_dir().unwrap_or_default();
        let dir = cwd
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "/".to_string());
        let mut branch = "no-git".to_string();
        let mut cur = Some(cwd.as_path());
        while let Some(d) = cur {
            if let Ok(head) = std::fs::read_to_string(d.join(".git").join("HEAD")) {
                let head = head.trim();
                branch = head
                    .strip_prefix("ref: refs/heads/")
                    .map(str::to_string)
                    .unwrap_or_else(|| head.chars().take(7).collect());
                break;
            }
            cur = d.parent();
        }
        (dir, branch)
    })
}

/// First non-empty line of a tool result, truncated, with a "(+N lines)" tail.
fn one_line(text: &str, max: usize) -> String {
    let mut it = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = it.next().unwrap_or("");
    let more = it.count();
    let mut out: String = first.chars().take(max).collect();
    if first.chars().count() > max {
        out.push('…');
    }
    if more > 0 {
        out.push_str(&format!("  (+{more} lines)"));
    }
    out
}

fn render_transcript(app: &crate::App, frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    let tool_w = (area.width as usize).saturating_sub(16).max(20);
    let mut lines: Vec<Line> = Vec::new();
    for entry in &app.transcript {
        match entry {
            TranscriptLine::User(text) => lines.push(Line::from(vec![
                Span::styled(format!("{} you  ", glyph::YOU), theme::bold_fg(theme::accent())),
                Span::raw(text.clone()),
            ])),
            TranscriptLine::Assistant(text) => lines.push(Line::from(vec![
                Span::styled(format!("{} kaval  ", glyph::AGENT), theme::bold_fg(theme::accent())),
                Span::raw(text.clone()),
            ])),
            TranscriptLine::Plan(text) => lines.push(Line::from(vec![
                Span::styled(format!("{} kaval  Plan: ", glyph::PLAN), theme::fg(theme::warning())),
                Span::raw(text.clone()),
            ])),
            TranscriptLine::ToolDone { name, detail } => lines.push(Line::from(vec![
                Span::styled(format!("  {} {}  ", glyph::DONE, name), theme::fg(theme::success())),
                Span::styled(one_line(detail, tool_w), theme::fg(theme::dim())),
            ])),
            TranscriptLine::ToolRunning { name, detail, .. } => lines.push(Line::from(vec![
                Span::styled(format!("  {} {}  ", theme::spinner(app.tick), name), theme::fg(theme::accent())),
                Span::styled(one_line(detail, tool_w), theme::fg(theme::dim())),
            ])),
            TranscriptLine::Note(text) => lines.push(Line::from(Span::styled(
                format!("  {text}"),
                theme::fg(theme::dim()),
            ))),
        }
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            "  (transcript empty)",
            theme::fg(theme::dim()),
        )));
    }
    let p = Paragraph::new(lines).wrap(Wrap { trim: false });
    // Bottom-anchored: always show the newest output unless the user scrolled up.
    let total = p.line_count(area.width).min(u16::MAX as usize) as u16;
    let max_scroll = total.saturating_sub(area.height);
    let back = app.scroll_back.min(max_scroll);
    frame.render_widget(p.scroll((max_scroll - back, 0)), area);
    if back > 0 {
        let hint = format!(" ↑ {back} lines up · End: follow ");
        let w = hint.chars().count() as u16;
        if area.width > w {
            let r = Rect::new(area.x + area.width - w, area.y, w, 1);
            frame.render_widget(
                Paragraph::new(Span::styled(hint, theme::bold_fg(theme::warning()))),
                r,
            );
        }
    }
}

fn render_dock(app: &crate::App, frame: &mut Frame, area: Rect) {
    match app.dock {
        DockState::Compact => render_compact_dock(app, frame, area),
        _ => render_expanded_dock(app, frame, area),
    }
}

fn render_compact_dock(app: &crate::App, frame: &mut Frame, area: Rect) {
    let timeline = timeline_bar(app.done_todos(), app.todos.len());
    let job = app
        .jobs
        .iter()
        .find(|j| matches!(j.state, kaval_protocol::JobState::Running));
    let job_str = job
        .map(|j| format!("{} {}  {}  {:02}:{:02}", theme::spinner(app.tick), j.command, j.display_id(), j.age_secs / 60, j.age_secs % 60))
        .unwrap_or_else(|| "no jobs".to_string());
    let row1 = Line::from(vec![
        Span::styled(timeline, theme::fg(theme::accent())),
        Span::raw("  "),
        Span::styled(job_str, theme::fg(theme::dim())),
    ]);
    let row2_text = match job {
        Some(j) => format!("polling {}  Alt+T", j.display_id()),
        None => "Alt+T dock".to_string(),
    };
    let row2 = Line::from(Span::styled(row2_text, theme::fg(theme::dim())));
    let p = Paragraph::new(vec![row1, row2]);
    frame.render_widget(p, area);
}

/// Heights of the expanded dock sections: tasks, activity, jobs, poll.
fn dock_section_heights(app: &crate::App) -> [u16; 4] {
    let tasks_h = if app.todos.is_empty() { 0 } else { (app.todos.len() as u16 + 1).min(6) };
    // The strip only earns its rows while a tool is actually running; finished
    // calls already appear in the transcript.
    let running = app
        .transcript
        .iter()
        .any(|l| matches!(l, TranscriptLine::ToolRunning { .. }));
    let activity_h = if running { 3 } else { 0 };
    let jobs_h = if app.jobs.is_empty() { 0 } else { (app.jobs.len() as u16 + 1).min(5) };
    let poll_h = if app.running_jobs() > 0 { 1 } else { 0 };
    [tasks_h, activity_h, jobs_h, poll_h]
}

/// Rows the expanded dock needs for its content.
pub(crate) fn dock_rows(app: &crate::App) -> u16 {
    dock_section_heights(app).iter().sum()
}

fn render_expanded_dock(app: &crate::App, frame: &mut Frame, area: Rect) {
    let heights = dock_section_heights(app);
    let [tasks_h, activity_h, jobs_h, poll_h] = heights;
    let rects = layout::dock_sections(area, heights);

    if tasks_h > 0 {
        render_tasks(app, frame, rects[0]);
    }
    if activity_h > 0 {
        render_activity(app, frame, rects[1]);
    }
    if jobs_h > 0 {
        render_jobs_section(app, frame, rects[2]);
    }
    if poll_h > 0 {
        render_poll(app, frame, rects[3]);
    }
}

fn render_tasks(app: &crate::App, frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    let mut lines = vec![Line::from(vec![
        Span::styled("TASKS", theme::bold_fg(theme::accent())),
        Span::raw(format!(" {}/{}", app.done_todos(), app.todos.len())),
    ])];
    for t in &app.todos {
        let style = match t.state {
            TodoState::Done => theme::fg(theme::success()),
            TodoState::Active => theme::fg(theme::warning()),
            TodoState::Pending => theme::fg(theme::dim()),
        };
        lines.push(Line::from(Span::styled(t.render_line(), style)));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

fn render_activity(app: &crate::App, frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    let mut lines = vec![Line::from(Span::styled("ACTIVITY", theme::bold_fg(theme::accent())))];
    for entry in app.transcript.iter().rev().take(2).rev() {
        let text = match entry {
            TranscriptLine::ToolDone { name, detail } => format!("✓ {name}  {}", one_line(detail, 80)),
            TranscriptLine::ToolRunning { name, detail, .. } => format!("{} {name}  {}", theme::spinner(app.tick), one_line(detail, 80)),
            TranscriptLine::User(t) => format!("❯ you  {t}"),
            TranscriptLine::Assistant(t) => format!("◆ kaval  {t}"),
            TranscriptLine::Plan(t) => format!("◇ plan  {t}"),
            TranscriptLine::Note(t) => format!("  {t}"),
        };
        lines.push(Line::from(Span::styled(text, theme::fg(theme::dim()))));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

fn render_jobs_section(app: &crate::App, frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    let mut lines = vec![Line::from(Span::styled("JOBS", theme::bold_fg(theme::accent())))];
    for j in &app.jobs {
        let glyph = if j.is_running() {
            theme::spinner(app.tick)
        } else {
            " "
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{} {} ", glyph, j.display_id()), theme::fg(theme::accent())),
            Span::raw(format!("{}  {}  ", j.command, j.state_label())),
            Span::styled(
                format!("{:02}:{:02}", j.age_secs / 60, j.age_secs % 60),
                theme::fg(theme::dim()),
            ),
        ]));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

fn render_poll(app: &crate::App, frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    let running = app.jobs.iter().find(|j| matches!(j.state, kaval_protocol::JobState::Running));
    let text = running
        .map(|j| format!("POLL  #7  01:12:18 poll {} running", j.display_id()))
        .unwrap_or_else(|| "POLL  idle".to_string());
    frame.render_widget(Paragraph::new(Line::from(Span::styled(text, theme::fg(theme::dim())))), area);
}

fn render_prompt(app: &crate::App, frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    let text = format!("{} {}", glyph::PROMPT, app.prompt);
    let style = if app.focus == crate::Focus::Prompt {
        theme::fg(theme::accent())
    } else {
        theme::fg(theme::dim())
    };
    frame.render_widget(Paragraph::new(Line::from(Span::styled(text, style))), area);
}

fn timeline_bar(done: usize, total: usize) -> String {
    let filled = if total == 0 {
        0
    } else {
        ((done * 5) / total).min(5)
    };
    let mut s = String::from("●─");
    for i in 0..5 {
        s.push_str(if i < filled { "●" } else { "○" });
        if i < 4 {
            s.push('─');
        }
    }
    s.push_str(&format!(" {}/{}", done, total));
    s
}

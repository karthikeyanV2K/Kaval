//! Job monitor: a modal table of background processes.

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::screens::{self, hint_bar, modal};
use crate::theme;
use crate::wrap;

/// Renders the full-screen job monitor.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let inner = modal(frame, area, 92, 70, "Jobs");
    if inner.height == 0 {
        return;
    }

    let heading_area = Rect {
        height: 1,
        ..inner
    };
    screens::fill(frame, heading_area, theme::bar());
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(format!("{:<8}", "job"), theme::bold_fg(theme::dim())),
            Span::styled(format!("{:<26}", "command"), theme::bold_fg(theme::dim())),
            Span::styled(format!("{:<14}", "state"), theme::bold_fg(theme::dim())),
            Span::styled(format!("{:<8}", "age"), theme::bold_fg(theme::dim())),
            Span::styled(format!("{:<10}", "owner"), theme::bold_fg(theme::dim())),
            Span::styled("exit", theme::bold_fg(theme::dim())),
        ])),
        heading_area,
    );

    let mut lines: Vec<Line<'static>> = Vec::new();
    for job in &app.jobs {
        let color = match job.state {
            kaval_protocol::JobState::Running => theme::accent(),
            kaval_protocol::JobState::Completed { .. } => theme::success(),
            kaval_protocol::JobState::Failed { .. } => theme::danger(),
        };
        let exit = job
            .exit_code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "—".to_string());
        lines.push(Line::from(vec![
            Span::styled(format!("{:<8}", job.display_id()), theme::fg(color)),
            Span::styled(
                format!("{:<26}", wrap::truncate(&job.command, 25)),
                theme::body(),
            ),
            Span::styled(
                format!("{:<14}", wrap::truncate(&job.state_label(), 13)),
                theme::fg(color),
            ),
            Span::styled(
                format!(
                    "{:<8}",
                    format!("{:02}:{:02}", job.age_secs / 60, job.age_secs % 60)
                ),
                theme::muted(),
            ),
            Span::styled(format!("{:<10}", job.owner), theme::muted()),
            Span::styled(exit, theme::muted()),
        ]));
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            "no background jobs yet",
            theme::muted(),
        )));
        lines.push(Line::from(Span::styled(
            "ask kaval to run something long (a build, a test suite) in the background",
            theme::muted(),
        )));
    }
    lines.push(Line::from(""));
    // The output tail of the job in focus — the running one first, because
    // that is the job the user opened this screen to watch.
    if let Some(job) = app
        .jobs
        .iter()
        .find(|j| j.is_running())
        .or_else(|| app.jobs.first())
    {
        lines.push(screens::rule(inner.width));
        lines.push(Line::from(vec![
            Span::styled("─ output of ", theme::muted()),
            Span::styled(job.pid().to_string(), theme::bold_fg(theme::accent())),
            Span::styled(" ─", theme::muted()),
        ]));
        if job.output.is_empty() {
            lines.push(Line::from(Span::styled(
                "(no output yet)",
                theme::muted(),
            )));
        }
        for line in job.output.iter().rev().take(4).rev() {
            lines.push(Line::from(Span::styled(
                wrap::truncate(line, inner.width as usize),
                theme::muted(),
            )));
        }
    }
    lines.push(Line::from(""));
    lines.push(hint_bar(&[
        ("k", "kill"),
        ("l", "log"),
        ("w", "wake agent"),
        ("p", "pause polling"),
        ("esc", "close"),
    ]));

    let body = Rect {
        y: inner.y + 1,
        height: inner.height.saturating_sub(1),
        ..inner
    };
    frame.render_widget(Paragraph::new(lines).scroll((app.overlay_scroll, 0)), body);
}

//! Footer statusline with normal / budget / error states (README section 11).

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::theme;

/// Renders the footer statusline, choosing the state from app data.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    let line = if let Some(err) = &app.error {
        error_line(err)
    } else if app.budget.budget_mode {
        budget_line(app)
    } else {
        normal_line(app)
    };
    frame.render_widget(Paragraph::new(line), area);
}

fn normal_line(app: &crate::App) -> Line<'static> {
    let ctx = (app.budget.token_frac() * 100.0).round() as u32;
    let spans = vec![
        Span::styled(format!(" {} ", app.mode.label()), theme::fg(theme::accent())),
        Span::styled("│", theme::fg(theme::dim())),
        Span::styled(format!(" ctx {}% ", ctx), theme::fg(theme::dim())),
        Span::styled("│", theme::fg(theme::dim())),
        Span::styled(format!(" {} ", app.budget.money()), theme::fg(theme::dim())),
        Span::styled("│", theme::fg(theme::dim())),
        Span::styled(
            format!(" {} tok ", app.budget.tokens / 1000),
            theme::fg(theme::dim()),
        ),
        Span::styled("│", theme::fg(theme::dim())),
        Span::styled(format!(" agents {} ", app.panes.len()), theme::fg(theme::dim())),
        Span::styled("│", theme::fg(theme::dim())),
        Span::styled(format!(" jobs {} ", app.running_jobs()), theme::fg(theme::dim())),
        Span::styled("│", theme::fg(theme::dim())),
        Span::styled(" Alt+T dock  Alt+A agents  ? ", theme::fg(theme::dim())),
    ];
    Line::from(spans)
}

fn budget_line(app: &crate::App) -> Line<'static> {
    let frac = app.budget.token_frac();
    let filled = (frac * 10.0) as usize;
    let mut bar = String::new();
    for i in 0..10 {
        bar.push(if i < filled { '▮' } else { '▯' });
    }
    let remain = app.budget.time_cap_secs.saturating_sub(app.budget.elapsed_secs);
    let spans = vec![
        Span::styled(" budget ", theme::fg(theme::warning())),
        Span::styled(
            format!("{} / {} {} ", app.budget.money(), format_cap(app.budget.cap), bar),
            theme::fg(theme::warning()),
        ),
        Span::styled(
            format!("{:01}:{:02} ", remain / 60, remain % 60),
            theme::fg(theme::dim()),
        ),
        Span::styled("│ pause at 85% ", theme::fg(theme::dim())),
    ];
    Line::from(spans)
}

fn error_line(err: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(" ⚠ ", theme::fg(theme::danger())),
        Span::styled(format!("{err}"), theme::fg(theme::danger())),
    ])
}

fn format_cap(cap: f64) -> String {
    if cap <= 0.0 {
        "∞".to_string()
    } else {
        format!("${cap:.2}")
    }
}
//! Footer statusline: measurements on top, key hints below.
//!
//! Three states share the top row: normal, budget mode, and error. The hint
//! row is always present so the keyboard map is discoverable.

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::screens::{self, fill, hint_bar};
use crate::theme;

/// Renders the footer statusline, choosing the state from app data.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    fill(frame, area, theme::bar());

    let top = if let Some(err) = &app.error {
        error_line(err)
    } else if app.budget.budget_mode {
        budget_line(app)
    } else {
        normal_line(app, area.width)
    };
    let top_area = Rect { height: 1, ..area };
    frame.render_widget(Paragraph::new(top), top_area);

    if area.height > 1 {
        // Drop the least important hints first instead of clipping mid-word.
        let hints = if area.width >= 124 {
            hint_bar(&[
                ("enter", "send"),
                ("esc", "cancel"),
                ("tab", "mode"),
                ("alt+t", "dock"),
                ("alt+a", "agents"),
                ("/", "commands"),
                ("ctrl+c", "quit"),
            ])
        } else if area.width >= 92 {
            hint_bar(&[
                ("enter", "send"),
                ("esc", "cancel"),
                ("alt+t", "dock"),
                ("/", "commands"),
            ])
        } else {
            hint_bar(&[("enter", "send"), ("esc", "cancel"), ("alt+t", "dock")])
        };
        let hint_area = Rect {
            y: area.y + 1,
            height: 1,
            ..area
        };
        frame.render_widget(Paragraph::new(hints), hint_area);
    }
}

fn normal_line(app: &crate::App, width: u16) -> Line<'static> {
    let ctx = crate::screens::ctx_percent(app);
    let elapsed = format!(
        "{:02}:{:02}",
        app.budget.elapsed_secs / 60,
        app.budget.elapsed_secs % 60
    );
    // README section 11 order: mode segments, context, spend, tokens, agents,
    // jobs. The elapsed clock is the only extra and stays on the right edge.
    let sep = || Span::styled("  │  ", theme::fg(theme::border()));
    let mut left = vec![Span::raw(" ")];
    left.extend(screens::mode_segments(app.mode));
    left.extend([
        sep(),
        Span::styled("ctx ", theme::muted()),
        Span::styled(theme::meter(ctx as f64 / 100.0, 6), theme::fg(theme::success())),
        Span::styled(format!(" {ctx}%"), theme::muted()),
        sep(),
        Span::styled(app.budget.money(), theme::fg(theme::text())),
        sep(),
        Span::styled(
            format!("{} tok", crate::state::format_tokens(app.budget.tokens)),
            theme::muted(),
        ),
        sep(),
        Span::styled(screens::count(app.panes.len(), "agent"), theme::muted()),
        sep(),
        Span::styled(screens::count(app.running_jobs(), "job"), theme::muted()),
    ]);
    let right = vec![Span::styled(format!("{elapsed} "), theme::muted())];
    screens::bar_line(left, right, width)
}

fn budget_line(app: &crate::App) -> Line<'static> {
    let remain = app.budget.time_cap_secs.saturating_sub(app.budget.elapsed_secs);
    Line::from(vec![
        Span::styled(" budget ", theme::chip(theme::warning())),
        Span::styled(
            format!(
                "  {} / {}  ",
                app.budget.money(),
                format_cap(app.budget.cap)
            ),
            theme::fg(theme::warning()),
        ),
        Span::styled(
            theme::meter(crate::screens::ctx_percent(app) as f64 / 100.0, 8),
            theme::fg(theme::warning()),
        ),
        Span::styled(
            format!("  {:02}:{:02}  ", remain / 60, remain % 60),
            theme::muted(),
        ),
        Span::styled("pauses at 85%", theme::muted()),
    ])
}

fn error_line(err: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(" error ", theme::chip(theme::danger())),
        Span::styled(format!("  {} {err}", theme::glyph::WARN), theme::fg(theme::danger())),
    ])
}

fn format_cap(cap: f64) -> String {
    if cap <= 0.0 {
        "∞".to_string()
    } else {
        format!("${cap:.2}")
    }
}

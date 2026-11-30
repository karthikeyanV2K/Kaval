//! Context inspector: what is in the window and what it costs.

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::screens::{self, hint_bar, modal};
use crate::theme;
use crate::wrap;

/// Renders the context inspector overlay.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let total_kb = app.context_kb();
    let cap_kb = app.budget.token_budget as f32 / 1000.0;
    let title = format!("Context  {total_kb:.0}k / {cap_kb:.0}k");
    let inner = modal(frame, area, 84, 70, title);
    if inner.height == 0 {
        return;
    }
    let width = inner.width as usize;

    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(vec![
        Span::styled("window ", theme::muted()),
        Span::styled(
            theme::meter((total_kb / cap_kb.max(1.0)) as f64, 24),
            theme::fg(theme::accent()),
        ),
        Span::styled(
            format!("  {}", screens::count(app.context.len(), "item")),
            theme::muted(),
        ),
    ]));
    lines.push(screens::rule(inner.width));

    for item in &app.context {
        let frac = if cap_kb <= 0.0 {
            0.0
        } else {
            (item.kb / cap_kb) as f64
        };
        let color = if item.kb > 12.0 {
            theme::warning()
        } else {
            theme::accent()
        };
        // Any non-empty item gets at least one cell, so small entries do not
        // read as absent next to a huge transcript block.
        let cells = 8usize;
        let filled = ((frac * cells as f64).round() as usize)
            .max(if item.kb > 0.0 { 1 } else { 0 });
        let label_w = width.saturating_sub(28).max(10);
        lines.push(Line::from(vec![
            Span::styled(
                format!("{} ", wrap::pad(&item.label, label_w)),
                theme::body(),
            ),
            Span::styled(format!("{:>6.1}k ", item.kb), theme::muted()),
            Span::styled(theme::meter_filled(filled, cells), theme::fg(color)),
            Span::styled(
                if item.pinned { "  pinned" } else { "" },
                theme::fg(theme::warning()),
            ),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(hint_bar(&[
        ("p", "pin"),
        ("e", "evict"),
        ("s", "summarize"),
        ("c", "compact"),
        ("esc", "close"),
    ]));

    frame.render_widget(Paragraph::new(lines), inner);
}

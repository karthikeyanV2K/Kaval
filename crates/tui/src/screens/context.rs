//! Context inspector: what is in the window and what it costs.

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::screens::{hint_bar, modal_fit, rule};
use crate::state::format_tokens;
use crate::theme;
use crate::wrap;

/// Renders the context inspector overlay.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let total = app.context_tokens();
    let cap = app.budget.token_budget;
    let title = format!(
        "Context  {} / {} tokens",
        format_tokens(total),
        format_tokens(cap)
    );
    // Sized to the rows it has: a four-row inspector does not need a modal
    // taller than the terminal's transcript.
    // header + rule + one line per row (or the empty note) + blank + hint.
    let content_rows = 4 + app.context.len().max(1) as u16;
    let inner = modal_fit(frame, area, 84, content_rows, title);
    if inner.height == 0 {
        return;
    }
    let width = inner.width as usize;
    let used_pct = if cap == 0 {
        "—".to_string()
    } else {
        format!("{:.0}%", total as f64 / cap as f64 * 100.0)
    };

    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(vec![
        Span::styled("window ", theme::muted()),
        Span::styled(
            theme::meter(if cap == 0 {
                0.0
            } else {
                total as f64 / cap as f64
            }, 16),
            theme::fg(theme::accent()),
        ),
        Span::styled(
            format!("  {used_pct} of {} · {}", format_tokens(cap), crate::screens::count(app.context.len(), "row")),
            theme::muted(),
        ),
    ]));
    lines.push(rule(inner.width));

    if app.context.is_empty() {
        lines.push(Line::from(Span::styled(
            "(nothing in the window yet)",
            theme::muted(),
        )));
    }
    for item in &app.context {
        // The bar is the row's share of what is in the window (its
        // composition); the header meter is usage against the budget. Bars
        // scaled to the budget collapse to one cell on a 200k model.
        let share = if total == 0 {
            0.0
        } else {
            item.tokens as f64 / total as f64
        };
        // A row worth more than a tenth of the budget is what compaction will
        // reach for first, so call it out.
        let color = if cap > 0 && item.tokens as f64 / cap as f64 > 0.10 {
            theme::warning()
        } else {
            theme::accent()
        };
        // Any non-empty row gets at least one cell, so small entries do not
        // read as absent next to a huge transcript block.
        let cells = 8usize;
        let filled = ((share * cells as f64).round() as usize).max(if item.tokens > 0 { 1 } else { 0 });
        let label_w = width.saturating_sub(36).max(10);
        lines.push(Line::from(vec![
            Span::styled(wrap::pad(&item.label, label_w), theme::body()),
            Span::styled(format!(" {:<3}", format!("×{}", item.count)), theme::muted()),
            Span::styled(format!("{:>8} ", format_tokens(item.tokens)), theme::muted()),
            Span::styled(theme::meter_filled(filled, cells), theme::fg(color)),
            Span::styled(
                if item.pinned { "  pinned" } else { "" },
                theme::fg(theme::warning()),
            ),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(hint_bar(&[("esc", "close")]));

    frame.render_widget(Paragraph::new(lines).scroll((app.overlay_scroll, 0)), inner);
}

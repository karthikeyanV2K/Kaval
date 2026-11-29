//! Context inspector (README section 8).

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::theme;

/// Renders the context inspector overlay.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let total_kb = app.context_kb().max(0.0);
    let cap_kb = (app.budget.token_budget as f32 / 1000.0).max(0.0);
    let title = format!(" Context {:.0}k / {:.0}k ", total_kb, cap_kb);
    let block = crate::screens::titled_block(&title);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line> = Vec::new();
    for c in &app.context {
        let bar = bar(c.kb, cap_kb);
        let pin = if c.pinned { " pin *" } else { "" };
        lines.push(Line::from(vec![
            Span::raw(format!("{:<22}", c.label)),
            Span::styled(format!("{:>6.1}k  ", c.kb), theme::fg(theme::dim())),
            Span::styled(bar, theme::fg(theme::accent())),
            Span::styled(pin.to_string(), theme::fg(theme::warning())),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "p pin  e evict  s summarize  c compact now",
        theme::fg(theme::dim()),
    )));
    frame.render_widget(Paragraph::new(lines), inner);
}

fn bar(kb: f32, cap: f32) -> String {
    let frac = if cap <= 0.0 { 0.0 } else { (kb / cap).clamp(0.0, 1.0) };
    let filled = (frac * 20.0) as usize;
    let mut s = String::new();
    for i in 0..20 {
        s.push(if i < filled { '|' } else { '.' });
    }
    s
}
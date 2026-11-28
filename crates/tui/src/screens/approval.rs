//! Approval modal (README section 4).

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Frame;

use crate::layout;
use crate::theme;

/// Renders the approval modal centered over a dimmed backdrop.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let popup = layout::centered(area, 80, 50);
    let count = app.approvals.len();
    let title = format!(" Approve {count} actions ");
    let block = crate::screens::titled_block(&title);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let mut lines: Vec<Line> = Vec::new();
    for a in &app.approvals {
        let diff = a.diff.map(|(x, y)| format!("+{x} - {y}")).unwrap_or_default();
        lines.push(Line::from(vec![
            Span::styled("[v] ", theme::fg(theme::success())),
            Span::styled(format!("{:<12}", a.tool), theme::fg(theme::accent())),
            Span::raw(format!(" {:<32}", a.summary)),
            Span::styled(diff, theme::fg(theme::dim())),
            Span::styled(format!("  {}", a.risk), theme::fg(theme::warning())),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "y approve selected   a always for this subcommand   n deny   d view diff",
        theme::fg(theme::dim()),
    )));
    let p = Paragraph::new(lines).wrap(Wrap { trim: false });
    frame.render_widget(p, inner);
}
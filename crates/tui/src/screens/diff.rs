//! Side-by-side diff viewer (README section 6).

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::layout;
use crate::theme;

/// Renders the side-by-side diff overlay.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let popup = layout::centered(area, 92, 70);
    let title = format!(" {} - +42 - 7 - 2/5 hunks ", app.diff_file);
    let block = crate::screens::titled_block(&title);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let cols = layout::columns(inner, 2);
    let left: Vec<Line> = app
        .diff_left
        .iter()
        .map(|l| Line::from(Span::styled(l.clone(), theme::fg(theme::danger()))))
        .collect();
    let right: Vec<Line> = app
        .diff_right
        .iter()
        .map(|l| Line::from(Span::styled(l.clone(), theme::fg(theme::success()))))
        .collect();
    if cols.len() == 2 {
        frame.render_widget(Paragraph::new(left), cols[0]);
        frame.render_widget(Paragraph::new(right), cols[1]);
    }
}
//! Job monitor (README section 7).

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::theme;

/// Renders the full-screen job monitor.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let block = crate::screens::titled_block(" Jobs ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line> = vec![Line::from(Span::styled(
        "id       command                 state        age     owner      exit",
        theme::fg(theme::dim()),
    ))];
    for j in &app.jobs {
        let exit = j.exit_code().map(|c| c.to_string()).unwrap_or_else(|| "-".to_string());
        lines.push(Line::from(vec![
            Span::styled(format!("{:<8}", j.display_id()), theme::fg(theme::accent())),
            Span::raw(format!(" {:<22}", j.command)),
            Span::raw(format!(" {:<12}", j.state_label())),
            Span::raw(format!(" {:02}:{:02}   ", j.age_secs / 60, j.age_secs % 60)),
            Span::raw(format!("{:<10}", j.owner)),
            Span::styled(exit, theme::fg(theme::dim())),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "k kill  l full log  w wake agent now  p pause polling",
        theme::fg(theme::dim()),
    )));
    frame.render_widget(Paragraph::new(lines), inner);
}
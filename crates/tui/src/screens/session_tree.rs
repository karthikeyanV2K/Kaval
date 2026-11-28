//! Session tree view (README section 9).

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::state::SessionNode;
use crate::theme;

/// Renders the session tree overlay.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let block = crate::screens::titled_block(" Session tree ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line> = Vec::new();
    for root in &app.sessions {
        push_node(&mut lines, root, "", true);
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::styled("(no sessions)", theme::fg(theme::dim()))));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Enter switch   f fork here   d diff vs other   r rewind files + chat",
        theme::fg(theme::dim()),
    )));
    frame.render_widget(Paragraph::new(lines), inner);
}

fn push_node(lines: &mut Vec<Line<'static>>, node: &SessionNode, prefix: &str, last: bool) {
    let branch = if prefix.is_empty() {
        String::new()
    } else if last {
        format!("{prefix}+- ")
    } else {
        format!("{prefix}+- ")
    };
    let current = if node.current { " <- current" } else { "" };
    let outcome = node.outcome.as_ref().map(|o| format!(" - {o}")).unwrap_or_default();
    let style = if node.current {
        theme::fg(theme::accent())
    } else {
        theme::fg(theme::dim())
    };
    lines.push(Line::from(Span::styled(
        format!("* {branch}{}{}{}", node.label, outcome, current),
        style,
    )));

    let child_prefix = if prefix.is_empty() {
        String::new()
    } else {
        format!("{prefix}{}", if last { "   " } else { "|  " })
    };
    let n = node.children.len();
    for (i, child) in node.children.iter().enumerate() {
        push_node(lines, child, &child_prefix, i + 1 == n);
    }
}
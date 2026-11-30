//! Session tree: branches of the conversation you can rewind to.

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::screens::{hint_bar, modal_fit};
use crate::state::SessionNode;
use crate::theme::{self, glyph};

/// Renders the session tree overlay.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let mut lines: Vec<Line<'static>> = Vec::new();
    for root in &app.sessions {
        push_node(&mut lines, root, "", None);
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::styled("(no sessions yet)", theme::muted())));
    }

    // One root branch is two rows in total, not the whole screen.
    let content_rows = lines.len() as u16 + 2;
    let inner = modal_fit(frame, area, 80, content_rows, "Session tree");
    if inner.height == 0 {
        return;
    }

    lines.push(Line::from(""));
    lines.push(hint_bar(&[("esc", "close")]));
    frame.render_widget(Paragraph::new(lines).scroll((app.overlay_scroll, 0)), inner);
}

/// Appends `node` and its subtree.
///
/// `last` is `None` for a root (no branch glyph), otherwise whether the node is
/// the final child — which decides between `└─` and `├─` and how the guide
/// column continues for its children.
fn push_node(lines: &mut Vec<Line<'static>>, node: &SessionNode, prefix: &str, last: Option<bool>) {
    let branch = match last {
        None => String::new(),
        Some(true) => format!("{prefix}{}", glyph::TREE_LAST),
        Some(false) => format!("{prefix}{}", glyph::TREE_TEE),
    };

    let mut spans = vec![Span::styled(
        format!("{branch}{}", node.label),
        if node.current {
            theme::bold_fg(theme::accent())
        } else {
            theme::body()
        },
    )];
    if let Some(outcome) = &node.outcome {
        let color = if outcome.contains('✗') {
            theme::danger()
        } else if outcome.contains('⊘') {
            theme::warning()
        } else {
            theme::success()
        };
        spans.push(Span::styled(format!(" {outcome} "), theme::fg(color)));
    }
    if node.current {
        spans.push(Span::styled(
            format!(" {} current ", glyph::DONE),
            theme::chip(theme::accent()),
        ));
    }
    lines.push(Line::from(spans));

    let child_prefix = match last {
        None => String::new(),
        Some(true) => format!("{prefix}{}", glyph::TREE_GAP),
        Some(false) => format!("{prefix}{}", theme::glyph::TREE_PIPE),
    };
    let count = node.children.len();
    for (i, child) in node.children.iter().enumerate() {
        push_node(lines, child, &child_prefix, Some(i + 1 == count));
    }
}

//! Side-by-side diff viewer.

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::layout;
use crate::screens::{hint_bar, modal, panel};
use crate::theme;

/// Renders the side-by-side diff overlay.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    // The title counts what the two sides actually hold instead of repeating
    // the mock-up's numbers: a diff view that lies about its size is worse
    // than one with no header at all.
    let added = app
        .diff_right
        .iter()
        .filter(|line| line.starts_with('+'))
        .count();
    let removed = app
        .diff_left
        .iter()
        .filter(|line| line.starts_with('-'))
        .count();
    // Both panes carry the same `@@` markers, so count each side and take the
    // larger: chaining them would report every hunk twice.
    let hunk_count = |side: &[String]| side.iter().filter(|line| line.starts_with("@@")).count();
    let hunks = hunk_count(&app.diff_left).max(hunk_count(&app.diff_right));
    let hunk_label = if hunks == 1 {
        "1 hunk".to_string()
    } else {
        format!("{hunks} hunks")
    };
    let title = format!("{}  +{added} −{removed}  {hunk_label}", app.diff_file);
    let inner = modal(frame, area, 92, 74, title);
    if inner.height == 0 {
        return;
    }

    // Keep the last row free for the hint bar so it cannot sit on a border.
    let content = Rect {
        height: inner.height.saturating_sub(2),
        ..inner
    };
    let cols = layout::columns(content, 2);
    if cols.len() < 2 {
        return;
    }
    render_side(
        frame,
        cols[0],
        "before",
        &app.diff_left,
        theme::danger(),
        '\u{2212}',
        app.overlay_scroll,
    );
    render_side(
        frame,
        cols[1],
        "after",
        &app.diff_right,
        theme::success(),
        '+',
        app.overlay_scroll,
    );

    let hints = hint_bar(&[
        ("n", "next hunk"),
        ("p", "prev hunk"),
        ("a", "approve"),
        ("r", "reject"),
        ("esc", "close"),
    ]);
    let hint_area = Rect {
        y: inner.y + inner.height - 1,
        height: 1,
        ..inner
    };
    frame.render_widget(Paragraph::new(hints), hint_area);
}

fn render_side(
    frame: &mut Frame,
    area: Rect,
    label: &str,
    lines: &[String],
    color: theme::Color,
    marker: char,
    scroll: u16,
) {
    let block = panel(label, false);
    let body = block.inner(area);
    frame.render_widget(block, area);
    if body.height == 0 {
        return;
    }

    let mut rendered: Vec<Line<'static>> = Vec::new();
    for (i, text) in lines.iter().enumerate() {
        if i >= body.height as usize {
            break;
        }
        let changed = text.starts_with(marker) || text.starts_with('+') || text.starts_with('-');
        rendered.push(Line::from(vec![
            Span::styled(format!("{:>4} ", i + 1), theme::fg(theme::border())),
            Span::styled(
                text.clone(),
                if changed {
                    theme::fg(color)
                } else {
                    theme::body()
                },
            ),
        ]));
    }
    if rendered.is_empty() {
        rendered.push(Line::from(Span::styled("(no changes)", theme::muted())));
    }
    frame.render_widget(Paragraph::new(rendered).scroll((scroll, 0)), body);
}

//! Approval modal: one row per pending action, with risk and diff size.

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Frame;

use crate::screens::{hint_bar, modal_fit};
use crate::theme;
use crate::wrap;

/// Renders the approval modal centered over a dimmed backdrop.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let count = app.approvals.len();
    let title = format!("Approve {count} actions");
    // blurb + gap + one row per action + gap + hint bar
    let rows = app.approvals.len().min(20) as u16 + 4;
    let inner = modal_fit(frame, area, 84, rows, title);
    if inner.height == 0 {
        return;
    }
    let width = inner.width as usize;

    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(Span::styled(
        "review each action before it touches your files",
        theme::muted(),
    )));
    lines.push(Line::from(""));

    for (i, action) in app.approvals.iter().enumerate() {
        let risk_color = if action.risk.contains('!') {
            theme::danger()
        } else if action.risk.contains("network") {
            theme::warning()
        } else {
            theme::dim()
        };
        let mut spans = vec![
            Span::styled(
                if i == 0 { " ☑ " } else { " ☐ " },
                theme::fg(if i == 0 {
                    theme::success()
                } else {
                    theme::dim()
                }),
            ),
            Span::styled(
                wrap::pad(&action.tool, 12),
                theme::bold_fg(theme::text()),
            ),
            Span::raw(" "),
            Span::styled(
                wrap::truncate(&action.summary, width.saturating_sub(34)),
                theme::body(),
            ),
        ];
        if let Some((added, removed)) = action.diff {
            spans.push(Span::styled(
                format!("  +{added} -{removed}"),
                theme::muted(),
            ));
        }
        spans.push(Span::styled(
            format!("  {} ", action.risk),
            theme::soft_chip(risk_color),
        ));
        lines.push(Line::from(spans));
    }

    lines.push(Line::from(""));
    lines.push(hint_bar(&[
        ("y", "approve"),
        ("a", "always"),
        ("n", "deny"),
        ("d", "diff"),
    ]));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

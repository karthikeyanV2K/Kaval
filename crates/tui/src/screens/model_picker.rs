//! Model picker: provider filter, capability columns, staleness marks.

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::screens::{self, hint_bar, modal};
use crate::state::ModelEntry;
use crate::theme;
use crate::wrap;

/// Renders the model picker overlay.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let title = if app.models_stale {
        "Models  ·  stale cache"
    } else {
        "Models"
    };
    let inner = modal(frame, area, 90, 74, title);
    if inner.height == 0 {
        return;
    }

    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(providers_line(app));
    lines.push(screens::rule(inner.width));

    let filter = app.model_filter.to_lowercase();
    let mut shown = 0usize;
    for (i, model) in app.models.iter().enumerate() {
        if !filter.is_empty()
            && !model.name.to_lowercase().contains(&filter)
            && !model.provider.to_lowercase().contains(&filter)
        {
            continue;
        }
        shown += 1;
        lines.push(model_row(model, i == 0));
    }
    if shown == 0 {
        lines.push(Line::from(Span::styled(
            "no models match the filter",
            theme::muted(),
        )));
    }

    lines.push(Line::from(""));
    lines.push(hint_bar(&[
        ("enter", "select"),
        ("r", "refresh"),
        ("p", "probe"),
        ("k", "key"),
        ("f", "favorite"),
        ("esc", "close"),
    ]));
    frame.render_widget(Paragraph::new(lines), inner);
}

fn providers_line(app: &crate::App) -> Line<'static> {
    let mut seen: Vec<&str> = Vec::new();
    for model in &app.models {
        if !seen.contains(&model.provider.as_str()) {
            seen.push(&model.provider);
        }
    }
    let mut spans = vec![
        Span::styled(" all ", theme::chip(theme::accent())),
        Span::raw(" "),
    ];
    for provider in seen {
        spans.push(Span::styled(
            format!(" {provider} "),
            theme::soft_chip(theme::dim()),
        ));
        spans.push(Span::raw(" "));
    }
    Line::from(spans)
}

fn model_row(model: &ModelEntry, selected: bool) -> Line<'static> {
    let pointer = if selected {
        Span::styled(
            format!("{} ", theme::glyph::POINTER),
            theme::bold_fg(theme::accent()),
        )
    } else {
        Span::raw("  ")
    };
    let dot = |on: bool| if on { "●" } else { "○" };
    let caps = format!(
        "tools {}  par {}  vis {}  think {}",
        dot(model.tools),
        dot(model.parallel),
        dot(model.vision),
        dot(model.think)
    );
    Line::from(vec![
        pointer,
        Span::styled(
            wrap::pad(&model.name, 20),
            if selected {
                theme::bold_fg(theme::text())
            } else {
                theme::body()
            },
        ),
        Span::styled(format!(" {:<12}", model.provider), theme::muted()),
        Span::styled(format!(" {:>5}  ", model.context), theme::muted()),
        Span::styled(caps, theme::muted()),
        Span::styled(
            format!("  {}", model.cost),
            theme::fg(if model.cost == "free" {
                theme::success()
            } else {
                theme::warning()
            }),
        ),
        Span::styled(
            if model.stale { "  stale" } else { "" },
            theme::fg(theme::danger()),
        ),
    ])
}

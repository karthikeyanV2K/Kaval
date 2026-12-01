//! Model picker: provider filter, capability columns, staleness marks.

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::screens::{self, hint_bar, modal};
use crate::state::ModelEntry;
use crate::theme;
use crate::wrap;

/// Distinct provider ids in the order they first appear in the model list,
/// prefixed with `all` for the unfiltered chip.
pub fn provider_chips(app: &crate::App) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for model in &app.models {
        if !seen.iter().any(|p| p == &model.provider) {
            seen.push(model.provider.clone());
        }
    }
    let mut chips = vec!["all".to_string()];
    chips.extend(seen);
    chips
}

/// Indices into `app.models` that pass the provider-chip and name filter.
pub fn visible_indices(app: &crate::App) -> Vec<usize> {
    let filter = app.model_filter.to_lowercase();
    let chips = provider_chips(app);
    let chip_provider = if app.model_provider_chip == 0 {
        None
    } else {
        chips.get(app.model_provider_chip).cloned()
    };
    app.models
        .iter()
        .enumerate()
        .filter(|(_, model)| {
            if let Some(provider) = &chip_provider {
                if model.provider != *provider {
                    return false;
                }
            }
            filter.is_empty()
                || model.name.to_lowercase().contains(&filter)
                || model.provider.to_lowercase().contains(&filter)
        })
        .map(|(i, _)| i)
        .collect()
}

/// Renders the model picker overlay.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let title = if app.models_stale {
        match app.models_age_secs {
            Some(age) => format!("Models  ·  stale cache  ·  {}s ago", age),
            None => "Models  ·  stale cache".to_string(),
        }
    } else {
        "Models".to_string()
    };
    let inner = modal(frame, area, 90, 74, title);
    if inner.height == 0 {
        return;
    }

    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(providers_line(app));
    lines.push(screens::rule(inner.width));

    let visible = visible_indices(app);
    let selected = app.model_cursor.min(visible.len().saturating_sub(1));
    let list_y = inner.y + 2;
    let mut rows_shown = 0u16;
    for (row, &i) in visible.iter().enumerate() {
        if row as u16 >= inner.height.saturating_sub(2) {
            break;
        }
        rows_shown += 1;
        lines.push(model_row(
            &app.models[i],
            row == selected,
            !app.model.is_empty() && app.models[i].name == app.model,
        ));
    }
    if visible.is_empty() {
        rows_shown = 1;
        lines.push(Line::from(Span::styled(
            "no models match the filter",
            theme::muted(),
        )));
    }

    lines.push(Line::from(""));
    lines.push(hint_bar(&[
        ("↑↓", "move"),
        ("enter", "select"),
        ("r", "refresh"),
        ("p", "probe"),
        ("k", "set key"),
        ("esc", "close"),
    ]));
    frame.render_widget(Paragraph::new(lines), inner);
    app.set_overlay_hit(
        inner,
        Rect {
            y: list_y,
            height: rows_shown,
            ..inner
        },
    );
}

fn providers_line(app: &crate::App) -> Line<'static> {
    let chips = provider_chips(app);
    let mut spans = Vec::new();
    for (idx, chip) in chips.iter().enumerate() {
        let selected = idx == app.model_provider_chip;
        let style = if selected {
            theme::chip(theme::accent())
        } else {
            theme::soft_chip(theme::dim())
        };
        spans.push(Span::styled(format!(" {chip} "), style));
        spans.push(Span::raw(" "));
    }
    Line::from(spans)
}

fn model_row(model: &ModelEntry, selected: bool, current: bool) -> Line<'static> {
    let pointer = if selected {
        Span::styled(
            format!("{} ", theme::glyph::POINTER),
            theme::bold_fg(theme::accent()),
        )
    } else {
        Span::raw("  ")
    };
    // ◉ marks the model the session is using, ○ every other row; the pointer
    // is the keyboard cursor and can sit on a row that is not current.
    let marker = Span::styled(
        format!("{} ", if current { "◉" } else { "○" }),
        theme::fg(if current {
            theme::accent()
        } else {
            theme::dim()
        }),
    );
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
        marker,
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

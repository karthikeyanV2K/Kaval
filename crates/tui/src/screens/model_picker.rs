//! Model picker with provider filter and capability columns (README section 5).

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::layout;
use crate::state::ModelEntry;
use crate::theme;

/// Renders the model picker overlay.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let popup = layout::centered(area, 90, 70);
    let stale = if app.models_stale { " stale" } else { "" };
    let title = format!(" Models - fetched{} - type to filter ", stale);
    let block = crate::screens::titled_block(&title);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let providers = provider_line(app);
    let mut lines: Vec<Line> = vec![Line::from(Span::styled(providers, theme::fg(theme::dim())))];

    let filter = app.model_filter.to_lowercase();
    for m in &app.models {
        if !filter.is_empty()
            && !m.name.to_lowercase().contains(&filter)
            && !m.provider.to_lowercase().contains(&filter)
        {
            continue;
        }
        lines.push(model_row(m));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Enter select  r refresh  p probe capabilities  k set key  f favorite",
        theme::fg(theme::dim()),
    )));
    frame.render_widget(Paragraph::new(lines), inner);
}

fn provider_line(app: &crate::App) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for m in &app.models {
        if !seen.contains(&m.provider.as_str()) {
            seen.push(&m.provider);
        }
    }
    let mut s = String::from("provider - all");
    for p in seen {
        s.push_str(&format!("  {p}"));
    }
    s
}

fn model_row(m: &ModelEntry) -> Line<'static> {
    let mark = |b: bool| if b { "Y" } else { "n" };
    let stale = if m.stale { " stale" } else { "" };
    Line::from(vec![
        Span::styled(format!("* {:<20}", m.name), theme::fg(theme::accent())),
        Span::raw(format!(" {:<12}", m.provider)),
        Span::raw(format!(" {:<5}", m.context)),
        Span::raw(format!(
            " tools{} par{} vis{} think{} ",
            mark(m.tools),
            mark(m.parallel),
            mark(m.vision),
            mark(m.think)
        )),
        Span::styled(format!(" {:<6}{}", m.cost, stale), theme::fg(theme::dim())),
    ])
}
//! Screen renderers, one submodule per screen from the README spec.
//!
//! Every screen composes the same primitives so modals, panels and section
//! headings look alike: [`panel`], [`modal`], [`bar_line`] and [`hint_bar`].

pub mod approval;
pub mod connect;
pub mod context;
pub mod diff;
pub mod jobs;
pub mod main;
pub mod model_picker;
pub mod palette;
pub mod session_tree;
pub mod statusline;
pub mod swarm;

use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding};
use ratatui::Frame;

use crate::state::Mode;
use crate::theme;

/// A rounded, padded panel with a title.
pub fn panel(title: impl Into<String>, focused: bool) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme::panel_border(focused))
        .padding(Padding::horizontal(1))
        .title(Span::styled(
            format!(" {} ", title.into()),
            theme::panel_title(focused),
        ))
}

/// A section heading with optional right-hand metadata, e.g. `TASKS  1/3`.
pub fn section(label: &str, meta: &str) -> Line<'static> {
    let mut spans = vec![Span::styled(label.to_string(), theme::bold_fg(theme::accent()))];
    if !meta.is_empty() {
        spans.push(Span::styled(format!("  {meta}"), theme::muted()));
    }
    Line::from(spans)
}

/// A dim horizontal rule spanning `width` columns.
///
/// One column is left spare so the rule never touches a panel border, which
/// reads as a rendering artifact.
pub fn rule(width: u16) -> Line<'static> {
    Line::from(Span::styled(
        theme::rule(width.saturating_sub(1) as usize),
        theme::fg(theme::border()),
    ))
}

/// A row of key hints, each key bright and each label dim.
pub fn hint_bar(hints: &[(&str, &str)]) -> Line<'static> {
    let mut spans = Vec::with_capacity(hints.len() * 2);
    for (i, (key, label)) in hints.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled("  ·  ", theme::fg(theme::border())));
        }
        spans.push(Span::styled((*key).to_string(), theme::key()));
        spans.push(Span::styled(format!(" {label}"), theme::muted()));
    }
    Line::from(spans)
}

/// `1 task` / `3 tasks`.
pub fn count(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// Timeline glyphs for task progress: `●──●──◐──○──○` for 2 of 5 done.
///
/// The half-filled mark is the task in flight, so a dock reads at a glance
/// without counting cells. More than seven tasks are compressed to seven
/// marks: past that the bar is wider than the dock line it sits on.
pub fn timeline(done: usize, total: usize) -> String {
    if total == 0 {
        return String::new();
    }
    let shown = total.min(7);
    let done = done.min(shown);
    let mut out = String::new();
    for i in 0..shown {
        if i > 0 {
            out.push_str("──");
        }
        out.push(if i < done {
            '●'
        } else if i == done {
            '◐'
        } else {
            '○'
        });
    }
    out
}

/// The three interaction modes with the active one highlighted, so the
/// statusline shows what Tab cycles through instead of only the current mode.
pub fn mode_segments(mode: Mode) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    for (i, candidate) in [Mode::Plan, Mode::Edit, Mode::Auto].into_iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" ▸ ", theme::fg(theme::border())));
        }
        if candidate == mode {
            spans.push(Span::styled(
                format!(" {} ", candidate.label()),
                theme::soft_chip(mode_color(candidate)),
            ));
        } else {
            spans.push(Span::styled(
                format!(" {} ", candidate.label()),
                theme::fg(theme::dim()),
            ));
        }
    }
    spans
}

/// Chip color for an interaction mode.
pub fn mode_color(mode: Mode) -> theme::Color {
    match mode {
        Mode::Plan => theme::accent(),
        Mode::Edit => theme::warning(),
        Mode::Auto => theme::success(),
    }
}

/// The app bar shared by the main and swarm views: brand, mode chip and model
/// on the left; context meter and spend on the right.
/// Context-window usage in percent.
///
/// The engine's own figure wins; the budget fraction is the fallback before
/// the first `Stats` event arrives. Header and status line share this so they
/// can never disagree.
pub fn ctx_percent(app: &crate::App) -> u32 {
    if app.ctx_pct > 0 {
        u32::from(app.ctx_pct)
    } else {
        (app.budget.token_frac() * 100.0).round() as u32
    }
}

pub fn app_bar(app: &crate::App, width: u16) -> Line<'static> {
    // The live model the host is talking to wins; the cached catalogue is only
    // a fallback for the picker's stale/absent data.
    let model = if app.model.is_empty() {
        app.models
            .iter()
            .find(|m| !m.stale)
            .map(|m| m.name.clone())
            .unwrap_or_else(|| "no model".to_string())
    } else {
        app.model.clone()
    };
    let provider = if app.provider.is_empty() {
        app.models
            .iter()
            .find(|m| !m.stale)
            .map(|m| m.provider.clone())
            .unwrap_or_else(|| "—".to_string())
    } else {
        app.provider.clone()
    };

    let mut left = vec![Span::styled(
        format!(" {} kaval ", theme::glyph::AGENT),
        theme::chip(theme::accent()),
    )];
    // The working directory and branch are the first thing you check before
    // running a tool, but they only fit on the 100-column layout the README
    // draws. Below that the header drops them rather than clipping the meter.
    if width >= 100 {
        if !app.cwd.is_empty() {
            // A deep checkout would push the meter off the 100-column bar; show
            // the tail of the path instead, which is the part you recognise.
            let mut cwd = app.cwd.clone();
            if cwd.chars().count() > 24 {
                let tail: String = cwd
                    .chars()
                    .rev()
                    .take(20)
                    .collect::<Vec<char>>()
                    .into_iter()
                    .rev()
                    .collect();
                cwd = format!("…{tail}");
            }
            left.push(Span::styled(" ─ ", theme::fg(theme::border())));
            left.push(Span::styled(cwd, theme::muted()));
        }
        if !app.branch.is_empty() {
            left.push(Span::styled(" ─ ", theme::fg(theme::border())));
            left.push(Span::styled(app.branch.clone(), theme::fg(theme::text())));
        }
    }
    left.push(Span::styled("  ", theme::fg(theme::border())));
    left.push(Span::styled(model, theme::bold_fg(theme::text())));
    left.push(Span::styled(format!(" ({provider})"), theme::muted()));
    if app.busy {
        left.push(Span::styled(
            format!("  {} working", theme::spinner(app.tick)),
            theme::fg(theme::warning()),
        ));
    }

    let ctx_pct = ctx_percent(app);
    let ctx_frac = (ctx_pct as f64 / 100.0).clamp(0.0, 1.0);
    let ctx_color = if ctx_pct >= 90 {
        theme::danger()
    } else if ctx_pct >= 70 {
        theme::warning()
    } else {
        theme::success()
    };
    let right = vec![
        Span::styled(
            theme::meter(ctx_frac, 6),
            theme::fg(ctx_color),
        ),
        Span::styled(format!(" ctx {}%  ", ctx_pct), theme::muted()),
        Span::styled(
            format!("{} tok  ", crate::state::format_tokens(app.budget.tokens)),
            theme::muted(),
        ),
        Span::styled(app.budget.money(), theme::fg(theme::text())),
        Span::raw(" "),
    ];

    bar_line(left, right, width)
}

/// Joins a left and a right group of spans, padding the gap so the right
/// group hugs the edge. Overflowing content is clipped by the widget.
pub fn bar_line(left: Vec<Span<'static>>, right: Vec<Span<'static>>, width: u16) -> Line<'static> {
    let left_w: usize = left.iter().map(|s| s.width()).sum();
    let right_w: usize = right.iter().map(|s| s.width()).sum();
    let mut spans = left;
    let gap = (width as usize).saturating_sub(left_w + right_w);
    if gap > 0 {
        spans.push(Span::raw(" ".repeat(gap)));
    }
    spans.extend(right);
    Line::from(spans)
}

/// Dims the page and draws a titled modal, returning its content area.
pub fn modal(
    frame: &mut Frame,
    area: Rect,
    percent_x: u16,
    percent_y: u16,
    title: impl Into<String>,
) -> Rect {
    // Wash the screen behind the dialog so it recedes without disappearing.
    canvas(frame, area);
    let popup = crate::layout::centered(area, percent_x, percent_y);
    frame.render_widget(Clear, popup);
    let block = panel(title, true);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    inner
}

/// Like [`modal`], but as tall as `content_rows` needs (plus the border),
/// capped at 90% of the screen, so a short dialog is not a screen-sized box.
pub fn modal_fit(
    frame: &mut Frame,
    area: Rect,
    percent_x: u16,
    content_rows: u16,
    title: impl Into<String>,
) -> Rect {
    let h = area.height.max(1) as u32;
    let percent_y = (((content_rows as u32 + 2) * 100).div_ceil(h)).clamp(10, 90) as u16;
    modal(frame, area, percent_x, percent_y, title)
}

/// Paints the page background across `area`.
pub fn canvas(frame: &mut Frame, area: Rect) {
    fill(frame, area, theme::canvas());
}

/// Fills `area` with `style` (used for header/table bars).
pub fn fill(frame: &mut Frame, area: Rect, style: Style) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    frame.render_widget(Block::default().style(style), area);
}

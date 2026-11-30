//! Swarm split view: a grid of agent panes with shared input and statusline.

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use ratatui::Frame;

use crate::grid::GridMode;
use crate::layout;
use crate::screens::{self, canvas, fill, hint_bar, main::render_prompt};
use crate::state::{AgentState, Pane};
use crate::theme;
use crate::wrap;
use crate::App;

/// Renders the swarm view: grid of agent panes + shared prompt + status footer.
pub fn render(app: &App, frame: &mut Frame, area: Rect) {
    let bands = layout::main_bands(area, app.dock);
    app.set_bands(bands);
    canvas(frame, area);
    fill(frame, bands.header, theme::bar());
    frame.render_widget(
        Paragraph::new(screens::app_bar(app, bands.header.width)).style(theme::bar()),
        bands.header,
    );

    let panes = app.visible_panes();
    let indices = app.visible_pane_indices();
    let grid = crate::grid::compute(
        bands.transcript,
        panes.len(),
        app.preset,
        area.width,
        area.height,
    );

    match grid.mode {
        GridMode::Tabs => render_tabs(app, frame, bands.transcript, &panes, &indices),
        GridMode::Grid => {
            for (i, rect) in grid.panes.iter().enumerate() {
                if let Some(pane) = panes.get(i) {
                    let index = indices.get(i).copied().unwrap_or(i);
                    app.push_pane_hit(index, *rect);
                    let focused = app.focus == crate::Focus::Pane(index);
                    render_pane(app, frame, *rect, pane, focused);
                }
            }
        }
    }

    render_prompt(app, frame, bands.prompt);
    render_grid_footer(app, frame, bands.footer);
}

fn render_pane(app: &App, frame: &mut Frame, area: Rect, pane: &Pane, focused: bool) {
    if area.width < 4 || area.height < 3 {
        return;
    }
    let color = state_color(pane.state);
    let spinner = if pane.state == AgentState::Running && !pane.paused {
        theme::spinner(app.tick.wrapping_add(pane.spin_offset))
    } else {
        pane.state.glyph()
    };
    let block = Block::default()
        .borders(ratatui::widgets::Borders::ALL)
        .border_type(theme::border_type())
        .border_style(theme::panel_border(focused))
        .title(Line::from(vec![
            Span::styled(format!(" {spinner} "), theme::fg(color)),
            Span::styled(
                pane.name.clone(),
                theme::bold_fg(if focused { theme::accent() } else { theme::text() }),
            ),
            Span::styled(format!("  {} ", pane.state.label()), theme::muted()),
        ]));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 || inner.width == 0 {
        return;
    }

    // Reserve the bottom two rows for the progress meter and metrics.
    let reserved = if inner.height >= 5 { 2 } else { 0 };
    let stream_h = inner.height.saturating_sub(reserved) as usize;
    let width = inner.width as usize;

    let mut lines: Vec<Line<'static>> = Vec::new();
    for line in pane.stream.iter().rev().take(stream_h).rev() {
        lines.push(Line::from(Span::styled(
            wrap::truncate(line, width),
            theme::muted(),
        )));
    }
    let stream_area = Rect {
        height: stream_h as u16,
        ..inner
    };
    frame.render_widget(Paragraph::new(lines), stream_area);

    if reserved > 0 {
        let frac = pane.progress as f64 / 100.0;
        let meter = Rect {
            y: inner.y + stream_h as u16,
            height: 1,
            ..inner
        };
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(theme::meter(frac, 10), theme::fg(color)),
                Span::styled(format!(" {}%", pane.progress), theme::muted()),
            ])),
            meter,
        );

        let metrics = Rect {
            y: inner.y + stream_h as u16 + 1,
            height: 1,
            ..inner
        };
        let text = format!(
            "tok {}  iter {}/{}  ${:.2}  {}",
            pane.token_label(),
            pane.iter,
            pane.max_iter,
            pane.cost,
            pane.worktree
        );
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                wrap::truncate(&text, width),
                theme::muted(),
            ))),
            metrics,
        );
    }
}

fn state_color(state: AgentState) -> theme::Color {
    match state {
        AgentState::Running => theme::accent(),
        AgentState::Waiting => theme::dim(),
        AgentState::NeedsApproval => theme::warning(),
        AgentState::Done => theme::success(),
        AgentState::Failed => theme::danger(),
    }
}

fn render_tabs(app: &App, frame: &mut Frame, area: Rect, panes: &[&Pane], indices: &[usize]) {
    let focused_index = match app.focus {
        crate::Focus::Pane(i) => Some(i),
        _ => None,
    };
    let focused = indices
        .iter()
        .position(|i| Some(*i) == focused_index)
        .unwrap_or(0);
    let rows = layout::rows(area, 2);
    if rows.len() < 2 {
        return;
    }

    let mut spans: Vec<Span<'static>> = Vec::new();
    for (i, pane) in panes.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw(" "));
        }
        let label = format!(" {}{} ", pane.state.glyph(), pane.name);
        spans.push(if i == focused {
            Span::styled(label, theme::chip(theme::accent()))
        } else {
            Span::styled(label, theme::soft_chip(theme::dim()))
        });
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), rows[0]);

    if let Some(pane) = panes.get(focused) {
        if let Some(index) = indices.get(focused) {
            app.push_pane_hit(*index, rows[1]);
        }
        render_pane(app, frame, rows[1], pane, true);
    }
}

fn render_grid_footer(app: &App, frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    fill(frame, area, theme::bar());
    let left = vec![
        Span::styled(
            format!(" {} ", screens::count(app.panes.len(), "agent")),
            theme::soft_chip(theme::violet()),
        ),
        Span::styled("  │  ", theme::fg(theme::border())),
        Span::styled(
            screens::count(app.running_jobs(), "job"),
            theme::muted(),
        ),
        Span::styled("  │  ", theme::fg(theme::border())),
        Span::styled(
            format!("ctx {}%", crate::screens::ctx_percent(app)),
            theme::muted(),
        ),
    ];
    let right = vec![
        Span::styled("Tab focus", theme::key()),
        Span::styled("  z zoom  x kill  Alt+A close ", theme::muted()),
    ];
    frame.render_widget(
        Paragraph::new(screens::bar_line(left, right, area.width)),
        Rect { height: 1, ..area },
    );
    if area.height > 1 {
        let hints = hint_bar(&[
            ("1-4", "pane"),
            ("]", "layout"),
            ("p", "pause"),
            ("enter", "send"),
            ("esc", "cancel"),
        ]);
        frame.render_widget(
            Paragraph::new(hints),
            Rect {
                y: area.y + 1,
                height: 1,
                ..area
            },
        );
    }
}

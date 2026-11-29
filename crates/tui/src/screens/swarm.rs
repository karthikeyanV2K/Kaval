//! Swarm split view with multi-agent grid (README section 3, 14).

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;

use crate::grid::GridMode;
use crate::layout;
use crate::state::{AgentState, Pane};
use crate::theme::{self, glyph};

/// Renders the swarm view: grid of agent panes + shared prompt + status footer.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let bands = layout::main_bands_fit(area, app.dock, crate::screens::main::dock_rows(app));
    let panes = app.visible_panes();
    let grid = crate::grid::compute(bands.transcript, panes.len(), app.preset, area.width, area.height);

    match grid.mode {
        GridMode::Tabs => render_tabs(app, frame, bands.transcript, &panes),
        GridMode::Grid => {
            for (i, rect) in grid.panes.iter().enumerate() {
                if let Some(pane) = panes.get(i) {
                    let focused = app.focus == crate::Focus::Pane(i);
                    render_pane(app, frame, *rect, pane, focused);
                }
            }
        }
    }

    render_shared_prompt(app, frame, bands.prompt);
    render_grid_footer(app, frame, bands.footer);
}

fn render_pane(app: &crate::App, frame: &mut Frame, area: Rect, pane: &Pane, focused: bool) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let border_style = if focused {
        theme::fg(theme::accent())
    } else {
        theme::fg(theme::dim())
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(border_style)
        .title(Span::styled(pane_header(app, pane), theme::bold_fg(state_color(pane.state))));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 {
        return;
    }
    let mut lines: Vec<Line> = Vec::new();
    for s in pane.stream.iter().rev().take(inner.height as usize).rev() {
        lines.push(Line::from(Span::styled(s.clone(), theme::fg(theme::dim()))));
    }
    let body_h = inner.height.saturating_sub(1);
    let body = Paragraph::new(lines).block(Block::default());
    let body_area = Rect { height: body_h, ..inner };
    frame.render_widget(body, body_area);

    let footer = Line::from(vec![
        Span::styled(format!("tok {}", pane.token_label()), theme::fg(theme::dim())),
        Span::raw("   "),
        Span::styled(format!("iter {}/{}", pane.iter, pane.max_iter), theme::fg(theme::dim())),
        Span::raw("   "),
        Span::styled(format!("${:.2}", pane.cost), theme::fg(theme::dim())),
        Span::raw("   "),
        Span::styled(pane.worktree.clone(), theme::fg(theme::dim())),
    ]);
    let footer_area = Rect { y: inner.y + body_h, height: 1, ..inner };
    frame.render_widget(Paragraph::new(footer), footer_area);
}

fn pane_header(app: &crate::App, pane: &Pane) -> String {
    let spin = if pane.state == AgentState::Running && !pane.paused {
        theme::spinner(app.tick.wrapping_add(pane.spin_offset))
    } else {
        pane.state.glyph()
    };
    format!("{} {} - {} {}% ", spin, pane.name, pane.state.label(), pane.progress)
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

fn render_tabs(app: &crate::App, frame: &mut Frame, area: Rect, panes: &[&Pane]) {
    let focused = match app.focus {
        crate::Focus::Pane(i) => i,
        _ => 0,
    };
    let mut header = String::new();
    for (i, p) in panes.iter().enumerate() {
        if i > 0 {
            header.push(' ');
        }
        header.push_str(&format!("{}{}", p.state.glyph(), p.name));
    }
    let rows = layout::rows(area, 2);
    if rows.len() < 2 {
        return;
    }
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(header, theme::fg(theme::accent())))),
        rows[0],
    );
    if let Some(p) = panes.get(focused) {
        render_pane(app, frame, rows[1], p, true);
    }
}

fn render_shared_prompt(app: &crate::App, frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    let text = format!("{} {}", glyph::PROMPT, app.prompt);
    frame.render_widget(Paragraph::new(Line::from(Span::styled(text, theme::fg(theme::accent())))), area);
}

fn render_grid_footer(app: &crate::App, frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    let text = format!(
        "agents {} | jobs {} | ctx {}% | {} | Tab focus  z zoom  x kill  Alt+A close",
        app.panes.len(),
        app.running_jobs(),
        app.ctx_pct,
        app.budget.money()
    );
    frame.render_widget(Paragraph::new(Line::from(Span::styled(text, theme::fg(theme::dim())))), area);
}
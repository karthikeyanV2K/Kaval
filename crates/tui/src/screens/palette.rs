//! Command palette (README section 10).

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::layout;
use crate::theme;

/// A palette command entry.
struct Cmd {
    /// Command token.
    name: &'static str,
    /// Description.
    desc: &'static str,
}

const COMMANDS: &[Cmd] = &[
    Cmd { name: "/model", desc: "switch model" },
    Cmd { name: "/models", desc: "refresh model list" },
    Cmd { name: "/mode", desc: "plan / edit / auto" },
    Cmd { name: "/monitor", desc: "dock cycle" },
    Cmd { name: "/jobs", desc: "job monitor" },
    Cmd { name: "/agents", desc: "swarm view" },
    Cmd { name: "/context", desc: "context inspector" },
    Cmd { name: "/branch", desc: "session tree" },
    Cmd { name: "/rewind", desc: "rewind files + chat" },
    Cmd { name: "/budget", desc: "budget status" },
    Cmd { name: "/spec", desc: "tool spec" },
    Cmd { name: "/connect", desc: "add provider API key" },
];

/// Commands matching `query` (name or description, case-insensitive).
fn matches(query: &str) -> Vec<&'static Cmd> {
    let q = query.trim().to_lowercase();
    let q = q.trim_start_matches('/');
    COMMANDS
        .iter()
        .filter(|c| q.is_empty() || c.name.trim_start_matches('/').contains(q) || c.desc.contains(q))
        .collect()
}

/// The action for the best match of `query` (exact command name wins).
pub fn resolve(query: &str) -> Option<crate::keymap::Action> {
    use crate::keymap::Action;
    let q = query.trim().to_lowercase();
    let list = matches(&q);
    let exact = list.iter().find(|c| c.name == q || c.name.trim_start_matches('/') == q.trim_start_matches('/'));
    let cmd = exact.copied().or_else(|| list.first().copied())?;
    Some(match cmd.name {
        "/model" | "/models" => Action::OpenModelPicker,
        "/monitor" => Action::CycleDock,
        "/jobs" => Action::OpenJobs,
        "/agents" => Action::ToggleSwarm,
        "/context" | "/budget" => Action::OpenContext,
        "/branch" | "/rewind" => Action::OpenSessionTree,
        "/connect" => Action::OpenConnect,
        _ => Action::None,
    })
}

/// Renders the command palette overlay.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let popup = layout::centered(area, 70, 60);
    let title = format!(" > {} ", app.palette_query);
    let block = crate::screens::titled_block(&title);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let q = app.palette_query.to_lowercase();
    let mut lines: Vec<Line> = Vec::new();
    for c in COMMANDS {
        if !q.is_empty() && !c.name.contains(&q) && !c.desc.contains(&q) {
            continue;
        }
        lines.push(Line::from(vec![
            Span::styled(format!("{:<10}", c.name), theme::fg(theme::accent())),
            Span::styled(c.desc, theme::fg(theme::dim())),
        ]));
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::styled("(no matches)", theme::fg(theme::dim()))));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}
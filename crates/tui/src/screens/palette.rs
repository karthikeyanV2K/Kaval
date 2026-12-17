//! Command palette: type to filter, enter to run.

use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::screens::{hint_bar, modal};
use crate::theme::{self, glyph};
use crate::wrap;

/// A palette command entry.
pub struct Cmd {
    /// Command token.
    pub name: &'static str,
    /// Description.
    pub desc: &'static str,
}

const COMMANDS: &[Cmd] = &[
    Cmd { name: "/model", desc: "switch model" },
    Cmd { name: "/models", desc: "refresh model list" },
    Cmd { name: "/mode", desc: "plan / edit / auto" },
    Cmd { name: "/monitor", desc: "dock cycle" },
    Cmd { name: "/jobs", desc: "job monitor" },
    Cmd { name: "/agents", desc: "swarm view" },
    Cmd { name: "/focus", desc: "toggle focus split pane" },
    Cmd { name: "/theme", desc: "cycle color theme" },
    Cmd { name: "/context", desc: "context inspector" },
    Cmd { name: "/branch", desc: "session tree" },
    Cmd { name: "/rewind", desc: "rewind files + chat" },
    Cmd { name: "/budget", desc: "budget status" },
    Cmd { name: "/spec", desc: "tool spec" },
    Cmd { name: "/connect", desc: "add provider API key" },
    Cmd { name: "/login", desc: "login / connect provider" },
    Cmd { name: "/copy", desc: "copy the last reply" },
    Cmd { name: "/paste", desc: "paste the clipboard" },
];

/// Commands matching `query` (name or description, case-insensitive).
pub fn filtered(query: &str) -> Vec<&'static Cmd> {
    let q = query.trim().to_lowercase();
    let q = q.trim_start_matches('/');
    COMMANDS
        .iter()
        .filter(|c| q.is_empty() || c.name.trim_start_matches('/').contains(q) || c.desc.contains(q))
        .collect()
}

/// The action for a command.
pub fn action_for(cmd: &Cmd) -> crate::keymap::Action {
    use crate::keymap::Action;
    match cmd.name {
        "/model" | "/models" => Action::OpenModelPicker,
        "/mode" => Action::CycleMode,
        "/monitor" => Action::CycleDock,
        "/jobs" => Action::OpenJobs,
        "/agents" => Action::ToggleSwarm,
        "/focus" => Action::ToggleFocusSplit,
        "/theme" => Action::CycleTheme,
        "/context" | "/budget" => Action::OpenContext,
        "/branch" | "/rewind" => Action::OpenSessionTree,
        "/connect" | "/login" => Action::OpenConnect,
        "/copy" => Action::CopyLastReply,
        "/paste" => Action::Paste,
        _ => Action::None,
    }
}

/// The action for an exact command name (e.g. `/jobs`).
///
/// Returns `None` when `query` is not a command, so a message that merely
/// starts with `/` (a path, say) is still sent to the model.
pub fn exact(query: &str) -> Option<crate::keymap::Action> {
    let q = query.trim().to_lowercase();
    let q = q.strip_prefix('/').unwrap_or(&q);
    if q.is_empty() {
        return None;
    }
    COMMANDS
        .iter()
        .find(|c| c.name.trim_start_matches('/') == q)
        .map(action_for)
}

/// The action for the best match of `query` (exact command name wins).
pub fn resolve(query: &str) -> Option<crate::keymap::Action> {
    let q = query.trim().to_lowercase();
    let list = filtered(&q);
    let exact = list.iter().find(|c| c.name == q || c.name.trim_start_matches('/') == q.trim_start_matches('/'));
    let cmd = exact.copied().or_else(|| list.first().copied())?;
    Some(action_for(cmd))
}

/// The action at the highlighted row of the filtered list.
pub fn action_at(query: &str, cursor: usize) -> Option<crate::keymap::Action> {
    let list = filtered(query);
    list.get(cursor.min(list.len().saturating_sub(1)))
        .map(|cmd| action_for(cmd))
}

/// Renders the command palette overlay.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let inner = modal(frame, area, 70, 60, "Commands");
    if inner.height == 0 {
        return;
    }

    // The palette is entered with `/`, so the query line keeps that prefix
    // visible: it reads like the opencode command popup.
    let prefix_text = "/ ";
    let prefix_w = wrap::width(prefix_text);
    let query = Line::from(vec![
        Span::styled(prefix_text, theme::bold_fg(theme::accent())),
        Span::styled(
            if app.palette_query.is_empty() {
                "type a command".to_string()
            } else {
                app.palette_query.clone()
            },
            if app.palette_query.is_empty() {
                theme::muted()
            } else {
                theme::body()
            },
        ),
    ]);
    frame.render_widget(
        Paragraph::new(query),
        Rect {
            height: 1,
            ..inner
        },
    );
    // Put the real terminal cursor after the query so typing is visible.
    let x = inner
        .x
        .saturating_add((prefix_w + wrap::width(&app.palette_query)) as u16)
        .min(inner.x + inner.width.saturating_sub(1));
    frame.set_cursor_position(Position::new(x, inner.y));

    let list = filtered(&app.palette_query);
    let selected = app.palette_cursor.min(list.len().saturating_sub(1));
    let mut lines: Vec<Line<'static>> = Vec::new();
    // Query row + gap are already spent; leave one gap and one hint row below.
    let max_rows = (inner.height as usize).saturating_sub(4);
    let mut rows_shown = 0usize;
    for (row, cmd) in list.iter().enumerate() {
        if lines.len() >= max_rows {
            break;
        }
        rows_shown += 1;
        let pointer = if row == selected {
            Span::styled(
                format!("{} ", glyph::POINTER),
                theme::bold_fg(theme::accent()),
            )
        } else {
            Span::raw("  ")
        };
        lines.push(Line::from(vec![
            pointer,
            Span::styled(wrap::pad(cmd.name, 12), theme::fg(theme::accent())),
            Span::styled(cmd.desc, theme::muted()),
        ]));
    }
    if lines.is_empty() {
        rows_shown = 1;
        lines.push(Line::from(Span::styled(
            "no matching commands",
            theme::muted(),
        )));
    }
    lines.push(Line::from(""));
    lines.push(hint_bar(&[
        ("↑↓", "move"),
        ("enter", "run"),
        ("esc", "close"),
    ]));

    let body = Rect {
        y: inner.y + 2,
        height: inner.height.saturating_sub(2),
        ..inner
    };
    frame.render_widget(Paragraph::new(lines), body);
    app.set_overlay_hit(
        inner,
        Rect {
            y: body.y,
            height: (rows_shown as u16).min(body.height),
            ..body
        },
    );
}

//! Provider-connection (API key) overlay.
//!
//! Two stages driven by [`crate::state::ConnectState`]: a catalogue list with a
//! cursor (`SelectProvider`) and a masked secret entry (`EnterKey`). Submitting
//! the key emits [`kaval_protocol::Op::SetApiKey`] via the app key handler.

use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::layout;
use crate::state::ConnectState;
use crate::theme;

/// One static entry in the provider catalogue.
pub struct CatalogueEntry {
    /// Provider id forwarded to the engine in `Op::SetApiKey`.
    pub id: &'static str,
    /// Human-readable label shown in the list.
    pub label: &'static str,
}

/// The static catalogue of known providers, in display order.
pub fn catalogue() -> &'static [CatalogueEntry] {
    &[
        CatalogueEntry { id: "groq", label: "Groq" },
        CatalogueEntry { id: "openai", label: "OpenAI" },
        CatalogueEntry { id: "anthropic", label: "Anthropic" },
        CatalogueEntry { id: "gemini", label: "Gemini" },
        CatalogueEntry { id: "openai_compatible", label: "OpenAI-compatible" },
        CatalogueEntry { id: "ollama", label: "Ollama (local)" },
        CatalogueEntry { id: "custom", label: "Custom" },
    ]
}

/// Renders the provider-connection overlay for the current stage.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let popup = layout::centered(area, 60, 60);
    let block = crate::screens::panel(" Connect ", true);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    match &app.connect {
        ConnectState::SelectProvider => render_select(app, frame, inner),
        ConnectState::EnterKey { provider, key } => render_enter(frame, inner, provider, key),
    }
    app.set_overlay_hit(
        inner,
        Rect {
            height: catalogue().len() as u16,
            ..inner
        },
    );
}

/// Renders the provider catalogue with a cursor and per-provider key markers.
fn render_select(app: &crate::App, frame: &mut Frame, area: Rect) {
    let mut lines: Vec<Line> = Vec::new();
    for (i, entry) in catalogue().iter().enumerate() {
        let has_key = app
            .providers
            .iter()
            .find(|p| p.id == entry.id)
            .map(|p| p.has_key)
            .unwrap_or(false);
        let marker = if has_key { "\u{2713} set" } else { "\u{00b7} not set" };
        let selected = i == app.connect_cursor;
        let cursor = if selected { "\u{276f}" } else { " " };
        let style = if selected {
            theme::bold_fg(theme::accent())
        } else {
            theme::fg(theme::dim())
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{cursor} "), style),
            Span::styled(format!("{:<18}", entry.label), style),
            Span::styled(marker, style),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "enter select  esc back",
        theme::fg(theme::dim()),
    )));
    frame.render_widget(Paragraph::new(lines), area);
}
/// Renders the masked API-key entry for `provider`.
fn render_enter(frame: &mut Frame, area: Rect, provider: &str, key: &str) {
    let masked_len = key.chars().count();
    let masked = "*".repeat(masked_len);
    let lines = vec![
        Line::from(Span::styled(
            format!("api key for {provider}:"),
            theme::fg(theme::accent()),
        )),
        Line::from(""),
        Line::from(Span::styled(masked, theme::fg(theme::warning()))),
        Line::from(""),
        Line::from(Span::styled(
            "enter store  esc back",
            theme::fg(theme::dim()),
        )),
    ];
    frame.render_widget(Paragraph::new(lines), area);
    let x = area
        .x
        .saturating_add(masked_len as u16)
        .min(area.x + area.width.saturating_sub(1));
    frame.set_cursor_position(Position::new(x, area.y + 2));
}

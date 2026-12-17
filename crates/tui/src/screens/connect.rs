//! Provider-connection (API key) overlay.
//!
//! Stages driven by [`crate::state::ConnectState`]: a catalogue list with a
//! cursor (`SelectProvider`), masked secret entry (`EnterKey`), and the
//! browser login wait screen (`BrowserLogin`) for OpenCode. Submitting the key
//! emits [`kaval_protocol::Op::SetApiKey`] via the app key handler; the browser
//! flow emits [`kaval_protocol::Op::StartBrowserLogin`].

use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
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
        CatalogueEntry { id: "opencode", label: "OpenCode (Console)" },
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
    let popup = layout::centered(area, 74, 60);
    let block = crate::screens::panel(" Connect ", true);
    let inner = block.inner(popup);
    // Clear the area first, so hint text under the popup does not show through.
    frame.render_widget(Clear, popup);
    frame.render_widget(block, popup);

    match &app.connect {
        ConnectState::SelectProvider => render_select(app, frame, inner),
        ConnectState::EnterKey { provider, key } => render_enter(frame, inner, provider, key),
        ConnectState::BrowserLogin {
            provider,
            url,
            code,
            message,
        } => render_browser_login(
            frame,
            inner,
            provider,
            url.as_deref(),
            code.as_deref(),
            message,
        ),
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
    let mut lines = vec![
        Line::from(Span::styled(
            format!("api key for {provider}:"),
            theme::fg(theme::accent()),
        )),
        Line::from(""),
        Line::from(Span::styled(masked, theme::fg(theme::warning()))),
    ];
    if provider == "opencode" {
        lines.push(Line::from(Span::styled(
            "get a key at https://opencode.ai/console",
            theme::fg(theme::dim()),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "enter store  esc back",
        theme::fg(theme::dim()),
    )));
    frame.render_widget(Paragraph::new(lines), area);
    let x = area
        .x
        .saturating_add(masked_len as u16)
        .min(area.x + area.width.saturating_sub(1));
    frame.set_cursor_position(Position::new(x, area.y + 2));
}

/// Renders the browser-login wait screen: the link, the short code, and status.
fn render_browser_login(
    frame: &mut Frame,
    area: Rect,
    provider: &str,
    url: Option<&str>,
    code: Option<&str>,
    message: &str,
) {
    let mut lines = vec![
        Line::from(Span::styled(
            format!("Sign in to {provider} in your browser:"),
            theme::fg(theme::accent()),
        )),
        Line::from(""),
    ];
    match (url, code) {
        (Some(url), Some(code)) => {
            lines.push(Line::from(Span::styled(
                url.to_string(),
                theme::bold_fg(theme::accent()),
            )));
            lines.push(Line::from(Span::styled(
                format!("code: {code}"),
                theme::fg(theme::warning()),
            )));
        }
        _ => lines.push(Line::from(Span::styled(
            url.unwrap_or("requesting a browser login link...").to_string(),
            theme::fg(theme::warning()),
        ))),
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        message.to_string(),
        theme::fg(theme::dim()),
    )));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "the TUI connects by itself when you finish",
        theme::fg(theme::dim()),
    )));
    lines.push(Line::from(Span::styled(
        "u copy link  k enter an API key instead  esc back",
        theme::fg(theme::dim()),
    )));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

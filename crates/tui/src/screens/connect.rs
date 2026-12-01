//! Provider-connection (API key) overlay.
//!
//! Two stages driven by [`crate::state::ConnectState`]: a catalogue list with a
//! cursor (`SelectProvider`) and a masked secret entry (`EnterKey`). Submitting
//! the key emits [`kaval_protocol::Op::SetApiKey`] via the app key handler.
//!
//! The catalogue is the same list the engine reports in `Event::Providers`, so
//! the `✓ set` / `· not set` markers come from the vault rather than from
//! guesses. Chat providers and the Exa web-search key share the flow: the
//! engine stores every key and only switches the chat provider for the ones
//! that are providers.

use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::screens::{hint_bar, modal};
use crate::state::ConnectState;
use crate::theme;

/// One static entry in the provider catalogue.
pub struct CatalogueEntry {
    /// Provider id forwarded to the engine in `Op::SetApiKey`.
    pub id: &'static str,
    /// Human-readable label shown in the list.
    pub label: &'static str,
    /// What the overlay says about getting this key: usually a page URL, but
    /// a short note for endpoints that need no real secret.
    pub hint: &'static str,
}

/// The static catalogue of known providers, in display order.
pub fn catalogue() -> &'static [CatalogueEntry] {
    &[
        CatalogueEntry {
            id: "groq",
            label: "Groq",
            hint: "create a key at https://console.groq.com/keys",
        },
        CatalogueEntry {
            id: "openai",
            label: "OpenAI",
            hint: "create a key at https://platform.openai.com/api-keys",
        },
        CatalogueEntry {
            id: "anthropic",
            label: "Anthropic",
            hint: "create a key at https://console.anthropic.com/settings/keys",
        },
        CatalogueEntry {
            id: "gemini",
            label: "Gemini",
            hint: "create a key at https://aistudio.google.com/apikey",
        },
        CatalogueEntry {
            id: "openai_compatible",
            label: "OpenAI-compatible",
            hint: "the key printed by your endpoint",
        },
        CatalogueEntry {
            id: "ollama",
            label: "Ollama (local)",
            hint: "any value works — the local server ignores it",
        },
        CatalogueEntry {
            id: "exa",
            label: "Exa (web search)",
            hint: "create a key at https://dashboard.exa.ai/api-keys",
        },
        CatalogueEntry {
            id: "custom",
            label: "Custom",
            hint: "the key your endpoint expects",
        },
    ]
}

/// The catalogue entry for `id`, if it is a known provider.
pub fn entry(id: &str) -> Option<&'static CatalogueEntry> {
    catalogue().iter().find(|e| e.id == id)
}

/// Renders the provider-connection overlay for the current stage.
pub fn render(app: &crate::App, frame: &mut Frame, area: Rect) {
    let inner = modal(frame, area, 72, 60, "Connect");
    if inner.height == 0 {
        return;
    }

    match &app.connect {
        ConnectState::SelectProvider => {
            render_select(app, frame, inner);
            // Only the catalogue rows are clickable.
            app.set_overlay_hit(
                inner,
                Rect {
                    height: (catalogue().len() as u16).min(inner.height),
                    ..inner
                },
            );
        }
        ConnectState::EnterKey { provider, key } => {
            render_enter(frame, inner, provider, key);
            // Only the masked key row takes a click.
            app.set_overlay_hit(
                inner,
                Rect {
                    y: inner.y + 3,
                    height: 1,
                    ..inner
                },
            );
        }
    }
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
        let marker = if has_key { "✓ set" } else { "· not set" };
        let selected = i == app.connect_cursor;
        let cursor = if selected { "\u{276f}" } else { " " };
        let style = if selected {
            theme::bold_fg(theme::accent())
        } else {
            theme::fg(theme::dim())
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{cursor} "), style),
            Span::styled(format!("{:<20}", entry.label), style),
            Span::styled(marker, style),
        ]));
    }
    let selected = catalogue().get(app.connect_cursor);
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        match selected {
            Some(entry) => entry.hint.to_string(),
            None => "choose the provider whose key you want to store".to_string(),
        },
        theme::muted(),
    )));
    lines.push(Line::from(""));
    lines.push(hint_bar(&[("↑↓", "move"), ("enter", "select"), ("esc", "close")]));
    frame.render_widget(Paragraph::new(lines), area);
}

/// Renders the masked API-key entry for `provider`.
fn render_enter(frame: &mut Frame, area: Rect, provider: &str, key: &str) {
    let label = entry(provider).map(|e| e.label).unwrap_or(provider);
    let hint = entry(provider)
        .map(|e| e.hint)
        .unwrap_or("ask your provider for the key");
    let masked = "*".repeat(key.chars().count());
    let lines = vec![
        Line::from(Span::styled(
            format!("api key for {label}"),
            theme::fg(theme::accent()),
        )),
        Line::from(Span::styled(hint, theme::muted())),
        Line::from(""),
        Line::from(if masked.is_empty() {
            Span::styled("type or paste the key", theme::muted())
        } else {
            Span::styled(masked.clone(), theme::fg(theme::warning()))
        }),
        Line::from(""),
        Line::from(Span::styled(
            "never logged · stored in the OS keyring / encrypted vault",
            theme::muted(),
        )),
        Line::from(""),
        hint_bar(&[
            ("enter", "store"),
            ("esc", "back"),
            ("ctrl+v", "paste"),
        ]),
    ];
    frame.render_widget(Paragraph::new(lines), area);
    let x = area
        .x
        .saturating_add(masked.chars().count() as u16)
        .min(area.x + area.width.saturating_sub(1));
    frame.set_cursor_position(Position::new(x, area.y + 3));
}

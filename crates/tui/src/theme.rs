//! Visual theme: colors, glyphs, and spinner frames.
//!
//! Honors the `NO_COLOR` environment variable by disabling all color styling.

use std::env;
use std::sync::OnceLock;

use ratatui::style::{Modifier, Style};

pub use ratatui::style::Color;

/// Cached result of the `NO_COLOR` environment check.
static NO_COLOR: OnceLock<bool> = OnceLock::new();

/// Returns `true` when color output should be suppressed.
///
/// The check is memoized and driven by the presence of the `NO_COLOR` env var.
pub fn no_color() -> bool {
    *NO_COLOR.get_or_init(|| env::var_os("NO_COLOR").is_some())
}

/// Spinner animation frames (braille dots).
pub const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Selects a spinner frame for the given tick.
pub fn spinner(tick: u64) -> &'static str {
    SPINNER[(tick as usize) % SPINNER.len()]
}

/// Glyph set used across the UI.
pub mod glyph {
    /// Prompt caret.
    pub const PROMPT: &str = "❯";
    /// User turn marker.
    pub const YOU: &str = "❯";
    /// Agent turn marker.
    pub const AGENT: &str = "◆";
    /// Plan marker.
    pub const PLAN: &str = "◇";
    /// Done / check.
    pub const DONE: &str = "✓";
    /// Waiting / hollow circle.
    pub const WAIT: &str = "○";
    /// Failed / cross.
    pub const FAIL: &str = "✗";
    /// Needs approval.
    pub const APPROVAL: &str = "?";
    /// Warning.
    pub const WARN: &str = "⚠";
    /// Bullet.
    pub const BULLET: &str = "•";
}

/// Builds a [`Style`] applying color unless [`no_color`] is set.
pub fn fg(color: Color) -> Style {
    if no_color() {
        Style::default()
    } else {
        Style::default().fg(color)
    }
}

/// Builds a bold [`Style`] applying color unless [`no_color`] is set.
pub fn bold_fg(color: Color) -> Style {
    if no_color() {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(color).add_modifier(Modifier::BOLD)
    }
}

/// Accent color for the primary agent / highlights.
pub fn accent() -> Color {
    Color::Cyan
}

/// Color for success states.
pub fn success() -> Color {
    Color::Green
}

/// Color for failure states.
pub fn danger() -> Color {
    Color::Red
}

/// Color for pending / waiting states.
pub fn warning() -> Color {
    Color::Yellow
}

/// Dim color for secondary text.
pub fn dim() -> Color {
    Color::DarkGray
}
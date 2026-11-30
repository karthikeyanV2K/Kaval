//! Visual theme: palette, semantic styles, glyphs, and spinner frames.
//!
//! One restrained dark scheme with a single accent hue: every widget pulls its
//! colors and styles from here so the UI reads as one surface rather than a
//! patchwork. `NO_COLOR` disables color while keeping the bold/dim modifiers
//! that carry the visual hierarchy.

use std::env;
use std::sync::OnceLock;

use ratatui::style::{Modifier, Style};
use ratatui::widgets::BorderType;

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
    /// Horizontal rule segment.
    pub const RULE: &str = "─";
    /// Selection caret used by lists.
    pub const POINTER: &str = "▸";
    /// Filled / empty meter cells.
    pub const METER_FULL: &str = "▰";
    pub const METER_EMPTY: &str = "▱";
    /// Tree branches; each is three columns so subtrees line up under labels.
    pub const TREE_TEE: &str = "├─ ";
    pub const TREE_LAST: &str = "└─ ";
    pub const TREE_PIPE: &str = "│  ";
    pub const TREE_GAP: &str = "   ";
}

// ---------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------

/// Page background, the darkest surface.
pub fn bg() -> Color {
    Color::Rgb(9, 11, 16)
}

/// Raised surface used for bars and panels.
pub fn surface() -> Color {
    Color::Rgb(20, 24, 33)
}

/// One step brighter than [`surface`], for selected rows and chips.
pub fn surface_alt() -> Color {
    Color::Rgb(30, 35, 47)
}

/// Resting border color.
pub fn border() -> Color {
    Color::Rgb(50, 58, 74)
}

/// Primary text.
pub fn text() -> Color {
    Color::Rgb(208, 214, 226)
}

/// Secondary text.
pub fn dim() -> Color {
    Color::Rgb(124, 133, 152)
}

/// Accent used for the agent, focus, and highlights.
pub fn accent() -> Color {
    Color::Rgb(96, 198, 255)
}

/// Secondary accent for swarm/agent identity.
pub fn violet() -> Color {
    Color::Rgb(172, 152, 255)
}

/// Success states.
pub fn success() -> Color {
    Color::Rgb(120, 210, 150)
}

/// Pending / caution states.
pub fn warning() -> Color {
    Color::Rgb(240, 196, 110)
}

/// Failure states.
pub fn danger() -> Color {
    Color::Rgb(240, 122, 122)
}

// ---------------------------------------------------------------------------
// Styles
// ---------------------------------------------------------------------------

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
    let base = fg(color);
    base.add_modifier(Modifier::BOLD)
}

/// Body copy.
pub fn body() -> Style {
    fg(text())
}

/// Secondary copy.
pub fn muted() -> Style {
    fg(dim())
}

/// Full-page background fill.
pub fn canvas() -> Style {
    if no_color() {
        Style::default()
    } else {
        Style::default().bg(bg())
    }
}

/// A raised bar: app header, dock header, table headings.
pub fn bar() -> Style {
    if no_color() {
        Style::default()
    } else {
        Style::default().bg(surface())
    }
}

/// A filled chip: bright background, dark text.
pub fn chip(color: Color) -> Style {
    if no_color() {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .bg(color)
            .fg(bg())
            .add_modifier(Modifier::BOLD)
    }
}

/// A subtle chip on the raised surface.
pub fn soft_chip(color: Color) -> Style {
    if no_color() {
        Style::default()
    } else {
        Style::default().bg(surface_alt()).fg(color)
    }
}

/// Border style for panels; focused panels pick up the accent.
pub fn panel_border(focused: bool) -> Style {
    fg(if focused { accent() } else { border() })
}

/// Title style for panels.
pub fn panel_title(focused: bool) -> Style {
    bold_fg(if focused { accent() } else { text() })
}

/// Keys and commands in hints.
pub fn key() -> Style {
    bold_fg(text())
}

/// The character set used for every panel border.
pub fn border_type() -> BorderType {
    BorderType::Rounded
}

/// An 8-cell meter such as `▰▰▰▱▱▱▱▱` for a 0.0-1.0 fraction.
pub fn meter(frac: f64, cells: usize) -> String {
    let frac = frac.clamp(0.0, 1.0);
    meter_filled((frac * cells as f64).round() as usize, cells)
}

/// A meter with an explicit number of filled cells.
pub fn meter_filled(filled: usize, cells: usize) -> String {
    let filled = filled.min(cells);
    let mut out = String::with_capacity(cells * 3);
    for i in 0..cells {
        out.push_str(if i < filled {
            glyph::METER_FULL
        } else {
            glyph::METER_EMPTY
        });
    }
    out
}

/// A horizontal rule of `width` cells.
pub fn rule(width: usize) -> String {
    glyph::RULE.repeat(width)
}

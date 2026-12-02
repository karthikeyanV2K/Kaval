//! Visual theme: palette, semantic styles, glyphs, and spinner frames.
//!
//! One restrained dark scheme with a single accent hue: every widget pulls its
//! colors and styles from here so the UI reads as one surface rather than a
//! patchwork. `NO_COLOR` disables color while keeping the bold/dim modifiers
//! that carry the visual hierarchy.

use std::env;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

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
// Palette & QuantumTheme presets (ported from AFOT_IDE QuantumTerm)
// ---------------------------------------------------------------------------

/// Named color theme presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ThemePreset {
    Kaval = 0,
    SakuraBloom = 1,
    SunsetBlaze = 2,
    MidnightBlue = 3,
}

impl ThemePreset {
    pub const ALL: [ThemePreset; 4] = [
        ThemePreset::Kaval,
        ThemePreset::SakuraBloom,
        ThemePreset::SunsetBlaze,
        ThemePreset::MidnightBlue,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Kaval => "kaval",
            Self::SakuraBloom => "sakura_bloom",
            Self::SunsetBlaze => "sunset_blaze",
            Self::MidnightBlue => "midnight_blue",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Kaval => Self::SakuraBloom,
            Self::SakuraBloom => Self::SunsetBlaze,
            Self::SunsetBlaze => Self::MidnightBlue,
            Self::MidnightBlue => Self::Kaval,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::SakuraBloom,
            2 => Self::SunsetBlaze,
            3 => Self::MidnightBlue,
            _ => Self::Kaval,
        }
    }
}

static ACTIVE_THEME: AtomicU8 = AtomicU8::new(ThemePreset::Kaval as u8);

/// Returns the active [`ThemePreset`].
pub fn current_theme() -> ThemePreset {
    ThemePreset::from_u8(ACTIVE_THEME.load(Ordering::Relaxed))
}

/// Switches the active [`ThemePreset`].
pub fn set_theme(preset: ThemePreset) {
    ACTIVE_THEME.store(preset as u8, Ordering::Relaxed);
}

/// Cycles to the next [`ThemePreset`] and returns it.
pub fn cycle_theme() -> ThemePreset {
    let next = current_theme().next();
    set_theme(next);
    next
}

/// Cubic ease-in-out curve for smooth 30-60 fps UI transitions.
pub fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// Timed transition state (default 300ms) using [`ease_in_out_cubic`].
#[derive(Debug, Clone)]
pub struct Transition {
    pub active: bool,
    pub progress: f32,
    pub duration_ms: u64,
    start: Option<Instant>,
}

impl Default for Transition {
    fn default() -> Self {
        Self::new(300)
    }
}

impl Transition {
    pub fn new(duration_ms: u64) -> Self {
        Self {
            active: false,
            progress: 1.0,
            duration_ms: duration_ms.max(1),
            start: None,
        }
    }

    /// Starts a fresh transition from `0.0` toward `1.0`.
    pub fn trigger(&mut self) {
        self.active = true;
        self.progress = 0.0;
        self.start = Some(Instant::now());
    }

    /// Advances the transition; returns the eased `[0.0, 1.0]` factor.
    pub fn advance(&mut self) -> f32 {
        if !self.active {
            return 1.0;
        }
        let elapsed = self
            .start
            .map(|s| s.elapsed().as_millis() as u64)
            .unwrap_or(self.duration_ms);
        let raw = (elapsed as f32 / self.duration_ms as f32).min(1.0);
        self.progress = ease_in_out_cubic(raw);
        if raw >= 1.0 {
            self.active = false;
            self.progress = 1.0;
        }
        self.progress
    }
}

/// Page background, the darkest surface.
pub fn bg() -> Color {
    match current_theme() {
        ThemePreset::Kaval => Color::Rgb(9, 11, 16),
        ThemePreset::SakuraBloom => Color::Rgb(20, 15, 20),
        ThemePreset::SunsetBlaze => Color::Rgb(18, 10, 10),
        ThemePreset::MidnightBlue => Color::Rgb(6, 10, 20),
    }
}

/// Raised surface used for bars and panels.
pub fn surface() -> Color {
    match current_theme() {
        ThemePreset::Kaval => Color::Rgb(20, 24, 33),
        ThemePreset::SakuraBloom => Color::Rgb(30, 20, 30),
        ThemePreset::SunsetBlaze => Color::Rgb(28, 16, 20),
        ThemePreset::MidnightBlue => Color::Rgb(10, 18, 34),
    }
}

/// One step brighter than [`surface`], for selected rows and chips.
pub fn surface_alt() -> Color {
    match current_theme() {
        ThemePreset::Kaval => Color::Rgb(30, 35, 47),
        ThemePreset::SakuraBloom => Color::Rgb(46, 30, 46),
        ThemePreset::SunsetBlaze => Color::Rgb(44, 24, 28),
        ThemePreset::MidnightBlue => Color::Rgb(18, 30, 54),
    }
}

/// Resting border color.
pub fn border() -> Color {
    match current_theme() {
        ThemePreset::Kaval => Color::Rgb(84, 96, 120),
        ThemePreset::SakuraBloom => Color::Rgb(140, 80, 115),
        ThemePreset::SunsetBlaze => Color::Rgb(145, 72, 58),
        ThemePreset::MidnightBlue => Color::Rgb(58, 96, 145),
    }
}

/// Primary text.
pub fn text() -> Color {
    match current_theme() {
        ThemePreset::Kaval => Color::Rgb(208, 214, 226),
        ThemePreset::SakuraBloom => Color::Rgb(255, 240, 245),
        ThemePreset::SunsetBlaze => Color::Rgb(255, 240, 224),
        ThemePreset::MidnightBlue => Color::Rgb(210, 220, 235),
    }
}

/// Secondary text.
pub fn dim() -> Color {
    match current_theme() {
        ThemePreset::Kaval => Color::Rgb(124, 133, 152),
        ThemePreset::SakuraBloom => Color::Rgb(200, 165, 180),
        ThemePreset::SunsetBlaze => Color::Rgb(205, 170, 150),
        ThemePreset::MidnightBlue => Color::Rgb(150, 165, 185),
    }
}

/// Accent used for the agent, focus, and highlights.
pub fn accent() -> Color {
    match current_theme() {
        ThemePreset::Kaval => Color::Rgb(96, 198, 255),
        ThemePreset::SakuraBloom => Color::Rgb(255, 105, 180),
        ThemePreset::SunsetBlaze => Color::Rgb(255, 99, 71),
        ThemePreset::MidnightBlue => Color::Rgb(72, 209, 204),
    }
}

/// Secondary accent for swarm/agent identity.
pub fn violet() -> Color {
    match current_theme() {
        ThemePreset::Kaval => Color::Rgb(172, 152, 255),
        ThemePreset::SakuraBloom => Color::Rgb(255, 182, 193),
        ThemePreset::SunsetBlaze => Color::Rgb(255, 140, 0),
        ThemePreset::MidnightBlue => Color::Rgb(123, 104, 238),
    }
}

/// Success states.
pub fn success() -> Color {
    match current_theme() {
        ThemePreset::Kaval => Color::Rgb(120, 210, 150),
        ThemePreset::SakuraBloom => Color::Rgb(144, 238, 144),
        ThemePreset::SunsetBlaze => Color::Rgb(50, 205, 50),
        ThemePreset::MidnightBlue => Color::Rgb(0, 250, 154),
    }
}

/// Pending / caution states.
pub fn warning() -> Color {
    match current_theme() {
        ThemePreset::Kaval => Color::Rgb(240, 196, 110),
        ThemePreset::SakuraBloom => Color::Rgb(255, 165, 0),
        ThemePreset::SunsetBlaze => Color::Rgb(255, 215, 0),
        ThemePreset::MidnightBlue => Color::Rgb(255, 215, 0),
    }
}

/// Failure states.
pub fn danger() -> Color {
    match current_theme() {
        ThemePreset::Kaval => Color::Rgb(240, 122, 122),
        ThemePreset::SakuraBloom => Color::Rgb(220, 20, 60),
        ThemePreset::SunsetBlaze => Color::Rgb(255, 69, 0),
        ThemePreset::MidnightBlue => Color::Rgb(255, 99, 71),
    }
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

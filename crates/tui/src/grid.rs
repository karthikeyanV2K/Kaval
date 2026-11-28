//! Multi-agent grid layout (README section 14).
//!
//! Chooses a pane arrangement from agent count and terminal size:
//! - 2 agents -> side by side,
//! - 3 agents -> 1 tall + 2 stacked,
//! - 4 agents -> 2x2,
//! - `< 80` cols or `< 20` rows -> tabs fallback (single visible pane).

use ratatui::layout::Rect;

use crate::layout;

/// Grid preset selectable with `[` / `]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridPreset {
    /// Single pane.
    Single,
    /// Two columns (1|1).
    TwoCol,
    /// One tall left, two stacked right (1|2) for three agents.
    OneTallTwoStacked,
    /// Two-by-two grid.
    TwoByTwo,
}

impl GridPreset {
    /// All presets in cycle order.
    pub const ALL: [GridPreset; 4] = [
        GridPreset::Single,
        GridPreset::TwoCol,
        GridPreset::OneTallTwoStacked,
        GridPreset::TwoByTwo,
    ];

    /// Next preset in the cycle.
    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|p| *p == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }
}

/// Why the grid fell back to tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridMode {
    /// Full grid layout.
    Grid,
    /// Tabs fallback (one pane visible).
    Tabs,
}

/// The computed pane rectangles plus the active mode.
#[derive(Debug, Clone)]
pub struct GridLayout {
    /// Active mode.
    pub mode: GridMode,
    /// Rect per pane (index-aligned with the visible pane list).
    pub panes: Vec<Rect>,
}

/// Returns `true` when the terminal is too small for a grid and tabs should be used.
pub fn should_use_tabs(width: u16, height: u16) -> bool {
    width < 80 || height < 20
}

/// Computes the grid layout for `count` panes within `area`.
///
/// Honors the preset when it is compatible with the agent count; otherwise
/// picks the best preset for the count. Falls back to tabs below the size
/// thresholds.
pub fn compute(area: Rect, count: usize, preset: GridPreset, width: u16, height: u16) -> GridLayout {
    if count == 0 {
        return GridLayout { mode: GridMode::Grid, panes: Vec::new() };
    }
    if count == 1 || should_use_tabs(width, height) {
        return GridLayout { mode: GridMode::Tabs, panes: vec![area] };
    }

    let effective = reconcile(preset, count);
    let panes = match effective {
        GridPreset::Single => vec![area],
        GridPreset::TwoCol => layout::columns(area, 2),
        GridPreset::OneTallTwoStacked => one_tall_two_stacked(area),
        GridPreset::TwoByTwo => two_by_two(area),
    };
    GridLayout { mode: GridMode::Grid, panes }
}

fn reconcile(preset: GridPreset, count: usize) -> GridPreset {
    match count {
        2 => match preset {
            GridPreset::TwoCol | GridPreset::Single => GridPreset::TwoCol,
            _ => GridPreset::TwoCol,
        },
        3 => GridPreset::OneTallTwoStacked,
        _ => match preset {
            GridPreset::TwoByTwo | GridPreset::Single => GridPreset::TwoByTwo,
            _ => GridPreset::TwoByTwo,
        },
    }
}

fn one_tall_two_stacked(area: Rect) -> Vec<Rect> {
    let cols = layout::columns(area, 2);
    if cols.len() < 2 {
        return vec![area];
    }
    let stacked = layout::rows(cols[1], 2);
    let mut out = vec![cols[0]];
    out.extend(stacked);
    out
}

fn two_by_two(area: Rect) -> Vec<Rect> {
    let rows = layout::rows(area, 2);
    let mut out = Vec::with_capacity(4);
    for r in rows {
        out.extend(layout::columns(r, 2));
    }
    out
}
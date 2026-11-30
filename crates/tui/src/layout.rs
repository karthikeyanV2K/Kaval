//! Layout engine honoring the README row budget.
//!
//! Row budget rules (README section 10.0):
//! - prompt + footer together take 5 rows,
//! - the dock takes at most `min(18, H-16)` rows,
//! - the transcript gets the rest,
//! - if the dock does not fit it drops to 2 rows (compact) or hides.

use ratatui::layout::{Constraint, Direction, Layout, Rect};

use crate::state::DockState;

/// Number of rows reserved for the prompt + footer combined.
pub const PROMPT_FOOTER_ROWS: u16 = 5;

/// Rows the bordered input box takes when the terminal allows it.
pub const PROMPT_ROWS: u16 = 3;

/// Maximum dock height in rows.
pub const DOCK_MAX_ROWS: u16 = 18;

/// Vertical split of the main screen into header / body / dock / prompt+footer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MainBands {
    /// Top status/header line.
    pub header: Rect,
    /// Transcript (or swarm) region.
    pub transcript: Rect,
    /// Dock region (may be zero-height when hidden).
    pub dock: Rect,
    /// Prompt line.
    pub prompt: Rect,
    /// Footer/statusline.
    pub footer: Rect,
}

/// Computes the vertical band layout for the main screen.
///
/// Returns bands whose heights sum to `area.height`. The dock height follows
/// the budget: `min(18, H-16)` when expanded and it fits, else 2 rows when
/// compact and it fits, else 0 (hidden).
pub fn main_bands(area: Rect, dock: DockState) -> MainBands {
    main_bands_fit(area, dock, u16::MAX)
}

/// Like [`main_bands`] but an expanded dock never takes more rows than its
/// content needs (`content_rows`), so short content does not waste the screen.
pub fn main_bands_fit(area: Rect, dock: DockState, content_rows: u16) -> MainBands {
    let h = area.height;
    let header_h = if h >= 1 { 1 } else { 0 };
    let pf_h = PROMPT_FOOTER_ROWS.min(h.saturating_sub(header_h));
    // The input is a bordered box when there is room; on very short terminals
    // it collapses to a single line and the footer takes what is left.
    let prompt_h = PROMPT_ROWS.min(pf_h);
    let footer_h = pf_h.saturating_sub(prompt_h);

    let body_and_dock = h.saturating_sub(header_h + pf_h);
    let mut dock_h = dock_height(dock, h);
    if dock == DockState::Expanded {
        dock_h = dock_h.min(content_rows);
    }
    let transcript_h = body_and_dock.saturating_sub(dock_h);

    let y = area.y;
    let header = Rect { y, height: header_h, ..area };
    let transcript = Rect { y: y + header_h, height: transcript_h, ..area };
    let dock = Rect {
        y: y + header_h + transcript_h,
        height: dock_h,
        ..area
    };
    let prompt = Rect {
        y: y + header_h + transcript_h + dock_h,
        height: prompt_h,
        ..area
    };
    let footer = Rect {
        y: y + header_h + transcript_h + dock_h + prompt_h,
        height: footer_h,
        ..area
    };

    MainBands {
        header,
        transcript,
        dock,
        prompt,
        footer,
    }
}

/// Computes the dock height for a given terminal height and dock state.
///
/// Expanded: `min(18, H-16)` if that is >= 3, else falls back to compact (2)
/// if it fits, else hidden (0). Compact: 2 if it fits, else 0.
pub fn dock_height(dock: DockState, terminal_h: u16) -> u16 {
    match dock {
        DockState::Off => 0,
        DockState::Compact => {
            if terminal_h >= PROMPT_FOOTER_ROWS + 1 + 2 {
                2
            } else {
                0
            }
        }
        DockState::Expanded => {
            let budget = terminal_h.saturating_sub(16);
            let want = DOCK_MAX_ROWS.min(budget);
            if want >= 3 {
                want
            } else if terminal_h >= PROMPT_FOOTER_ROWS + 1 + 2 {
                2
            } else {
                0
            }
        }
    }
}

/// Splits a dock rect vertically into four sections: TASKS, ACTIVITY, JOBS, POLL.
///
/// Sections with no content receive zero height. Returns four rects in that
/// order.
pub fn dock_sections(area: Rect, heights: [u16; 4]) -> [Rect; 4] {
    let constraints = heights.map(Constraint::Length);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);
    let mut out = [Rect::default(); 4];
    for (i, c) in chunks.iter().enumerate() {
        out[i] = *c;
    }
    out
}

/// Splits a rect into `n` equal vertical columns.
pub fn columns(area: Rect, n: usize) -> Vec<Rect> {
    if n == 0 {
        return Vec::new();
    }
    let constraints = vec![Constraint::Ratio(1, n as u32); n];
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints(constraints)
        .split(area)
        .to_vec()
}

/// Splits a rect into `n` equal horizontal rows.
pub fn rows(area: Rect, n: usize) -> Vec<Rect> {
    if n == 0 {
        return Vec::new();
    }
    let constraints = vec![Constraint::Ratio(1, n as u32); n];
    Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area)
        .to_vec()
}

/// A centered popup rect occupying the given percents, used for modals.
pub fn centered(area: Rect, percent_x: u16, percent_y: u16) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1])[1]
}

//! Keymap: maps key events to [`Action`]s (README section 12 and 14).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// A high-level UI action produced from a key press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Cycle the dock off -> compact -> expanded (Alt+T).
    CycleDock,
    /// Toggle the swarm/multi-agent view (Alt+A).
    ToggleSwarm,
    /// Open the job monitor (Alt+J).
    OpenJobs,
    /// Open the context inspector (Alt+C).
    OpenContext,
    /// Open the session tree (Alt+B).
    OpenSessionTree,
    /// Open the command palette (Ctrl+K).
    OpenPalette,
    /// Open the model picker (Ctrl+M).
    OpenModelPicker,
    /// Open the provider-connection (API key) overlay (`/connect`).
    OpenConnect,
    /// Focus next pane (Tab).
    FocusNext,
    /// Focus previous pane (Shift+Tab) when not changing mode.
    FocusPrev,
    /// Cycle mode plan -> edit -> auto (Shift+Tab in main).
    CycleMode,
    /// Cancel the turn (Esc).
    Cancel,
    /// Jump to pane `n` (1-4).
    JumpPane(usize),
    /// Zoom the focused pane (z).
    Zoom,
    /// Next grid layout preset (`]`).
    LayoutNext,
    /// Previous grid layout preset (`[`).
    LayoutPrev,
    /// Kill focused agent (x).
    Kill,
    /// Pause/resume focused agent (p).
    Pause,
    /// Insert a character into the prompt.
    Char(char),
    /// Submit the prompt (Enter).
    Submit,
    /// Backspace in the prompt.
    Backspace,
    /// Close the top overlay (Esc when an overlay is open).
    CloseOverlay,
    /// Scroll the transcript back (PageUp).
    ScrollUp,
    /// Scroll the transcript forward (PageDown).
    ScrollDown,
    /// Jump to the oldest line (Home).
    ScrollTop,
    /// Return to following new output (End).
    ScrollEnd,
    /// No binding.
    None,
}

/// Translates a [`KeyEvent`] into an [`Action`].
///
/// `overlay_open` changes Esc/Tab/Shift+Tab handling so overlays capture input.
pub fn map(key: KeyEvent, overlay_open: bool) -> Action {
    let mods = key.modifiers;
    let alt = mods.contains(KeyModifiers::ALT);
    let ctrl = mods.contains(KeyModifiers::CONTROL);
    let shift = mods.contains(KeyModifiers::SHIFT);

    if alt {
        return match key.code {
            KeyCode::Char('t') => Action::CycleDock,
            KeyCode::Char('a') => Action::ToggleSwarm,
            KeyCode::Char('j') => Action::OpenJobs,
            KeyCode::Char('c') => Action::OpenContext,
            KeyCode::Char('b') => Action::OpenSessionTree,
            // Ctrl+M is Enter on most terminals, so the picker also has Alt+M.
            KeyCode::Char('m') => Action::OpenModelPicker,
            _ => Action::None,
        };
    }
    if ctrl {
        return match key.code {
            KeyCode::Char('k') => Action::OpenPalette,
            KeyCode::Char('m') => Action::OpenModelPicker,
            _ => Action::None,
        };
    }

    match key.code {
        KeyCode::PageUp => Action::ScrollUp,
        KeyCode::PageDown => Action::ScrollDown,
        KeyCode::Home => Action::ScrollTop,
        KeyCode::End => Action::ScrollEnd,
        KeyCode::Esc => {
            if overlay_open {
                Action::CloseOverlay
            } else {
                Action::Cancel
            }
        }
        KeyCode::Tab => {
            if shift {
                if overlay_open {
                    Action::FocusPrev
                } else {
                    Action::CycleMode
                }
            } else {
                Action::FocusNext
            }
        }
        KeyCode::Enter => Action::Submit,
        KeyCode::Backspace => Action::Backspace,
        KeyCode::Char(c) => {
            if let Some(n) = c.to_digit(10) {
                if (1..=4).contains(&n) {
                    return Action::JumpPane(n as usize);
                }
            }
            match c {
                'z' => Action::Zoom,
                '[' => Action::LayoutPrev,
                ']' => Action::LayoutNext,
                'x' => Action::Kill,
                'p' => Action::Pause,
                _ => Action::Char(c),
            }
        }
        _ => Action::None,
    }
}

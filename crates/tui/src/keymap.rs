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
    /// Open the command palette (the `/` key on an empty prompt).
    OpenPalette,
    /// Open the model picker (Ctrl+M).
    OpenModelPicker,
    /// Open the provider-connection (API key) overlay (`/connect`).
    OpenConnect,
    /// Focus next pane (Tab in the swarm view).
    FocusNext,
    /// Focus previous pane (Shift+Tab in the swarm view).
    FocusPrev,
    /// Cycle mode plan -> edit -> auto (Tab in the main view).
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
    /// Delete the character under the cursor.
    Delete,
    /// Move the prompt cursor one character left.
    CursorLeft,
    /// Move the prompt cursor one character right.
    CursorRight,
    /// Move the prompt cursor one word left (Ctrl+Left).
    CursorWordLeft,
    /// Move the prompt cursor one word right (Ctrl+Right).
    CursorWordRight,
    /// Delete the word before the cursor (Ctrl+Backspace, Ctrl+W).
    DeleteWordBack,
    /// Delete from the start of the prompt to the cursor (Ctrl+U).
    DeleteToStart,
    /// Delete from the cursor to the end of the prompt (Ctrl+K).
    DeleteToEnd,
    /// Move up: prompt history, a list selection, or scrollback.
    Up,
    /// Move down: prompt history, a list selection, or scrollback.
    Down,
    /// Jump to the start (prompt cursor, list top, scrollback top).
    Home,
    /// Jump to the end (prompt cursor, list bottom, live tail).
    End,
    /// Close the top overlay (Esc when an overlay is open).
    CloseOverlay,
    /// Scroll the transcript back (PageUp).
    ScrollUp,
    /// Scroll the transcript forward (PageDown).
    ScrollDown,
    /// Jump to the oldest line (Ctrl+Home).
    ScrollTop,
    /// Return to following new output (Ctrl+End).
    ScrollEnd,
    /// Put the system clipboard into the prompt (Ctrl+V).
    Paste,
    /// Copy the last reply to the system clipboard (Ctrl+Y).
    CopyLastReply,
    /// No binding.
    None,
}

/// Translates a [`KeyEvent`] into an [`Action`].
///
/// `overlay_open` changes Esc/Tab/Shift+Tab handling so overlays capture input.
/// The app resolves the remaining context-sensitive cases (Tab changes the
/// agent mode in the main view but moves pane focus in the swarm view).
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
            KeyCode::Char('m') => Action::OpenModelPicker,
            // Clipboard: paste into the prompt, copy the last reply out.
            KeyCode::Char('v') => Action::Paste,
            KeyCode::Char('y') => Action::CopyLastReply,
            // Readline-style prompt editing.
            KeyCode::Char('a') => Action::Home,
            KeyCode::Char('e') => Action::End,
            KeyCode::Left => Action::CursorWordLeft,
            KeyCode::Right => Action::CursorWordRight,
            KeyCode::Backspace => Action::DeleteWordBack,
            KeyCode::Char('w') => Action::DeleteWordBack,
            KeyCode::Char('u') => Action::DeleteToStart,
            KeyCode::Char('k') => Action::DeleteToEnd,
            // Keep a direct way to jump the transcript without Home/End.
            KeyCode::Home => Action::ScrollTop,
            KeyCode::End => Action::ScrollEnd,
            _ => Action::None,
        };
    }

    match key.code {
        KeyCode::PageUp => Action::ScrollUp,
        KeyCode::PageDown => Action::ScrollDown,
        KeyCode::Left => Action::CursorLeft,
        KeyCode::Right => Action::CursorRight,
        KeyCode::Up => Action::Up,
        KeyCode::Down => Action::Down,
        KeyCode::Delete => Action::Delete,
        KeyCode::Home => Action::Home,
        KeyCode::End => Action::End,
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

//! Clipboard access for the TUI.
//!
//! The TUI crate is a pure state machine, so it cannot touch the system
//! clipboard itself: it asks the host (this crate) to copy or paste, and the
//! host uses whatever the platform provides.
//!
//! No extra dependency is needed:
//! - Windows: `clip.exe` to copy, PowerShell's `Get-Clipboard` to paste.
//! - macOS: `pbcopy` / `pbpaste`.
//! - Linux: `wl-clipboard` (Wayland) or `xclip`/`xsel` (X11), whichever is
//!   installed.

use std::io::Write;
use std::process::{Command, Stdio};

/// Copies `text` to the system clipboard.
pub fn copy(text: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        let mut child = Command::new("clip.exe")
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not start clip.exe: {e}"))?;
        if let Some(stdin) = child.stdin.as_mut() {
            stdin
                .write_all(text.as_bytes())
                .map_err(|e| format!("could not write to the clipboard: {e}"))?;
        }
        child
            .wait()
            .map_err(|e| format!("could not write to the clipboard: {e}"))?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        let mut child = Command::new("pbcopy")
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not start pbcopy: {e}"))?;
        if let Some(stdin) = child.stdin.as_mut() {
            stdin
                .write_all(text.as_bytes())
                .map_err(|e| format!("could not write to the clipboard: {e}"))?;
        }
        child
            .wait()
            .map_err(|e| format!("could not write to the clipboard: {e}"))?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for tool in [
            vec!["wl-copy", "--type", "text/plain"],
            vec!["xclip", "-selection", "clipboard"],
            vec!["xsel", "--clipboard", "--input"],
        ] {
            let mut child = match Command::new(tool[0]).args(&tool[1..]).stdin(Stdio::piped()).spawn()
            {
                Ok(child) => child,
                Err(_) => continue,
            };
            if let Some(stdin) = child.stdin.as_mut() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
            return Ok(());
        }
        Err("no clipboard tool found (install wl-clipboard or xclip)".to_string())
    }
}

/// Reads the system clipboard.
pub fn paste() -> Result<String, String> {
    #[cfg(windows)]
    {
        let out = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-Clipboard -Raw",
            ])
            .output()
            .map_err(|e| format!("could not read the clipboard: {e}"))?;
        if !out.status.success() {
            return Err("could not read the clipboard".to_string());
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim_end_matches(['\r', '\n']).to_string())
    }

    #[cfg(target_os = "macos")]
    {
        let out = Command::new("pbpaste")
            .output()
            .map_err(|e| format!("could not read the clipboard: {e}"))?;
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for tool in [
            vec!["wl-paste", "--no-newline"],
            vec!["xclip", "-selection", "clipboard", "-o"],
            vec!["xsel", "--clipboard", "--output"],
        ] {
            let out = match Command::new(tool[0]).args(&tool[1..]).output() {
                Ok(out) => out,
                Err(_) => continue,
            };
            if out.status.success() {
                return Ok(String::from_utf8_lossy(&out.stdout).to_string());
            }
        }
        Err("no clipboard tool found (install wl-clipboard or xclip)".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_and_paste_round_trip() {
        // The clipboard may not be available in a headless test run, so only
        // assert that the calls report a sensible answer.
        let text = "kaval clipboard test";
        match copy(text) {
            Ok(()) => {
                if let Ok(read) = paste() {
                    assert!(read.contains("kaval"), "unexpected clipboard: {read}");
                }
            }
            Err(e) => assert!(!e.is_empty(), "the error must explain itself"),
        }
    }
}

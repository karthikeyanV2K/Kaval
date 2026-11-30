//! Width-aware text helpers.
//!
//! The TUI never relies on [`ratatui::widgets::Paragraph`]'s wrapping for
//! scrollback: it wraps up front so it can count visual lines, keep the tail
//! in view while the agent streams, and scroll by whole screens.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Display width of `text` in terminal cells.
pub fn width(text: &str) -> usize {
    text.width()
}

/// Drops the first `skip` display columns of `text`.
///
/// A wide character is dropped whole when the skip point lands inside it, so
/// the result never starts with half a glyph.
pub fn skip_width(text: &str, skip: usize) -> String {
    if skip == 0 {
        return text.to_string();
    }
    let mut used = 0usize;
    for (i, ch) in text.char_indices() {
        if used >= skip {
            return text[i..].to_string();
        }
        let w = ch.width().unwrap_or(0);
        if used + w > skip {
            // The skip point lands inside a wide glyph: drop it whole.
            return text[i + ch.len_utf8()..].to_string();
        }
        used += w;
    }
    String::new()
}

/// Wraps `text` to `width` columns, honouring explicit newlines.
///
/// Words are kept intact where they fit; a word longer than `width` is split
/// on character boundaries so nothing is silently dropped.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![String::new()];
    }
    let mut out: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        if raw.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut line = String::new();
        let mut line_w = 0usize;
        for word in raw.split_inclusive(' ') {
            let word_w = word.width();
            if line_w + word_w <= width {
                line.push_str(word);
                line_w += word_w;
                continue;
            }
            if !line.trim_end().is_empty() {
                out.push(line.trim_end().to_string());
                line.clear();
                line_w = 0;
            }
            let word = word.trim_start();
            let word_w = word.width();
            if word_w <= width {
                line.push_str(word);
                line_w = word_w;
                continue;
            }
            for ch in word.chars() {
                let ch_w = ch.width().unwrap_or(0);
                if line_w + ch_w > width && !line.is_empty() {
                    out.push(std::mem::take(&mut line));
                    line_w = 0;
                }
                line.push(ch);
                line_w += ch_w;
            }
        }
        let trimmed = line.trim_end().to_string();
        if !trimmed.is_empty() {
            out.push(trimmed);
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// Collapses `text` onto a single line no wider than `width`, ellipsizing.
pub fn one_line(text: &str, width: usize) -> String {
    let flat: String = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    truncate(&flat, width)
}

/// Truncates `text` to `width` columns, adding `…` when it was cut.
pub fn truncate(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if text.width() <= width {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let ch_w = ch.width().unwrap_or(0);
        if used + ch_w > width.saturating_sub(1) {
            break;
        }
        out.push(ch);
        used += ch_w;
    }
    out.push('…');
    out
}

/// Pads `text` on the right to exactly `width` columns (clipping if longer).
pub fn pad(text: &str, width: usize) -> String {
    let mut out = truncate(text, width);
    let used = out.width();
    for _ in used..width {
        out.push(' ');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_on_word_boundaries() {
        let lines = wrap("alpha beta gamma delta", 11);
        assert_eq!(lines, vec!["alpha beta", "gamma delta"]);
    }

    #[test]
    fn keeps_newlines_and_empty_lines() {
        assert_eq!(wrap("a\n\nb", 10), vec!["a", "", "b"]);
    }

    #[test]
    fn hard_splits_long_words() {
        let lines = wrap("abcdefghij", 4);
        assert_eq!(lines.concat(), "abcdefghij");
        assert!(lines.iter().all(|l| l.width() <= 4));
    }

    #[test]
    fn truncates_with_ellipsis() {
        assert_eq!(truncate("abcdef", 4), "abc…");
        assert_eq!(truncate("abc", 4), "abc");
    }

    #[test]
    fn one_line_flattens_and_truncates() {
        assert_eq!(one_line("a\nb\nc", 20), "a · b · c");
        assert_eq!(one_line("hello world", 6), "hello…");
    }

    #[test]
    fn skips_display_columns_without_splitting_glyphs() {
        assert_eq!(skip_width("abc", 0), "abc");
        assert_eq!(skip_width("abc", 1), "bc");
        assert_eq!(skip_width("abc", 3), "");
        assert_eq!(skip_width("abc", 9), "");
        // "界" is two columns wide; a skip point inside it drops it whole.
        assert_eq!(skip_width("a界b", 2), "b");
        assert_eq!(skip_width("a界b", 3), "b");
    }
}

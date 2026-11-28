//! Headless rendering helper for tests.
//!
//! [`render_to_string`] draws an [`App`] into a [`TestBackend`]-backed terminal
//! and returns the visible screen as a `String`, one line per row.

use std::io;

use ratatui::backend::{Backend, ClearType, TestBackend, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Size};
use ratatui::Terminal;

use crate::App;

/// A backend that wraps [`TestBackend`] and mirrors draws into an owned buffer.
///
/// [`TestBackend`]'s buffer is private, so we keep a parallel [`Buffer`] we can
/// read back after rendering.
struct CaptureBackend {
    inner: TestBackend,
    buf: ratatui::buffer::Buffer,
}

impl CaptureBackend {
    fn new(width: u16, height: u16) -> Self {
        CaptureBackend {
            inner: TestBackend::new(width, height),
            buf: ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, width, height)),
        }
    }
}

impl Backend for CaptureBackend {
    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        for (x, y, cell) in content {
            if let Some(slot) = self.buf.cell_mut(Position::new(x, y)) {
                *slot = cell.clone();
            }
        }
        Ok(())
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        self.inner.hide_cursor()
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        self.inner.show_cursor()
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        self.inner.get_cursor_position()
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        self.inner.set_cursor_position(position)
    }

    fn clear(&mut self) -> io::Result<()> {
        self.inner.clear()?;
        self.buf.reset();
        Ok(())
    }

    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        self.inner.clear_region(clear_type)?;
        if clear_type == ClearType::All {
            self.buf.reset();
        }
        Ok(())
    }

    fn size(&self) -> io::Result<Size> {
        self.inner.size()
    }

    fn window_size(&mut self) -> io::Result<WindowSize> {
        self.inner.window_size()
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Renders `app` at the given size and returns the visible text.
///
/// Each terminal row becomes one line in the returned string (trailing blanks
/// trimmed), rows separated by `\n`.
pub fn render_to_string(app: &App, width: u16, height: u16) -> String {
    let backend = CaptureBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| app.render(frame))
        .expect("draw to test backend");

    let buf = &terminal.backend().buf;
    let area = buf.area;
    let mut out = String::new();
    for y in 0..area.height {
        let mut line = String::new();
        for x in 0..area.width {
            if let Some(cell) = buf.cell(Position::new(x, y)) {
                line.push_str(cell.symbol());
            }
        }
        while line.ends_with(' ') {
            line.pop();
        }
        out.push_str(&line);
        if y + 1 < area.height {
            out.push('\n');
        }
    }
    out
}
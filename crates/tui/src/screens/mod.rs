//! Screen renderers, one submodule per screen from the README spec.

pub mod approval;
pub mod connect;
pub mod context;
pub mod diff;
pub mod jobs;
pub mod main;
pub mod model_picker;
pub mod palette;
pub mod session_tree;
pub mod statusline;
pub mod swarm;

use ratatui::text::Span;
use ratatui::widgets::{Block, Borders};

use crate::theme;

/// Builds a bordered block with a title.
pub(crate) fn titled_block(title: &str) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(title.to_string(), theme::bold_fg(theme::accent())))
}
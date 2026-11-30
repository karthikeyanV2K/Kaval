//! AFOT-RS Ratatui TUI frontend (Phase 3).
//!
//! This crate provides a pure, deterministic [`App`] state machine and a
//! headless [`render_to_string`] helper for tests. It depends only on the
//! `kaval-protocol` crate and never imports the engine.

pub mod app;
pub mod grid;
pub mod keymap;
pub mod layout;
pub mod mock;
pub mod render;
pub mod screens;
pub mod state;
pub mod theme;
pub mod wrap;

pub use app::{App, Focus, Overlay};
pub use render::render_to_string;
pub use state::{Mode, DockState, Pane, RosterEntry};

//! AFOT core: agent loop, tool scheduler, sessions, providers.
//! Frontends never import this crate.

pub mod scheduler;

pub use scheduler::{LockTable, Tool, ToolCx, ToolOut, SchedulerError, SEM_GLOBAL};
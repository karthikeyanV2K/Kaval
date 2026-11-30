//! AFOT core: agent loop, tool scheduler, sessions, providers.
//! Frontends never import this crate.

pub mod approval;
pub mod scheduler;

pub use approval::{
    ApprovalGate, ApprovalNotify, ApprovalPolicy, ApprovalRegistry, SandboxApprovalPolicy,
};
pub use scheduler::{
    run_turn, run_turn_streaming, run_turn_streaming_gated, Call, Completion, LockTable, Tool,
    ToolCx, ToolOut, SchedulerError, SEM_GLOBAL,
};

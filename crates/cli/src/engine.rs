//! The engine task: owns the `AgentLoop` and talks to frontends only through
//! channels (`Op` in, `Event` out). The TUI never awaits a turn.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use kaval_jobs::{CompletionEvent, JobManager};
use kaval_protocol::{Event, JobState, Op, StopReason};
use tokio::sync::{broadcast, mpsc};

use crate::agent_loop::AgentLoop;
use crate::format_job_completion;

/// Frontend-side handle to a running engine.
pub struct Engine {
    pub ops: mpsc::Sender<Op>,
    pub events: broadcast::Sender<Event>,
}

impl Engine {
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
}

/// Spawn the engine task. Returns the channels plus the join handle.
pub fn spawn(
    mut agent: AgentLoop,
    jobs: Arc<JobManager>,
    mut job_rx: broadcast::Receiver<CompletionEvent>,
) -> (Engine, tokio::task::JoinHandle<()>) {
    let (ops_tx, mut ops_rx) = mpsc::channel::<Op>(64);
    let (ev_tx, _) = broadcast::channel::<Event>(1024);
    agent.set_sink(ev_tx.clone());
    let engine = Engine { ops: ops_tx, events: ev_tx.clone() };

    let handle = tokio::spawn(async move {
        let mut queue: VecDeque<String> = VecDeque::new();
        let mut pending_jobs: VecDeque<CompletionEvent> = VecDeque::new();

        'outer: loop {
            // ---- idle: pick the next piece of work ----
            let text = if let Some(t) = queue.pop_front() {
                t
            } else if let Some(ev) = pending_jobs.front().cloned() {
                // A finished job is waiting; resume unless rate-limited.
                if jobs.try_resume(ev.job_id) {
                    pending_jobs.pop_front();
                    announce_job(&ev_tx, &ev);
                    format_job_completion(&ev)
                } else {
                    tokio::select! {
                        op = ops_rx.recv() => match op {
                            None => break 'outer,
                            Some(Op::SendUserMessage { text }) => text,
                            _ => continue,
                        },
                        got = job_rx.recv() => { if let Ok(e) = got { pending_jobs.push_back(e); } continue }
                        _ = tokio::time::sleep(Duration::from_secs(5)) => continue,
                    }
                }
            } else {
                tokio::select! {
                    op = ops_rx.recv() => match op {
                        None => break 'outer,
                        Some(Op::SendUserMessage { text }) => text,
                        Some(Op::Cancel) => { agent.cancel_turn(); continue }
                        Some(Op::Approve { .. }) => continue,
                    },
                    got = job_rx.recv() => { if let Ok(e) = got { pending_jobs.push_back(e); } continue }
                }
            };

            // ---- run one turn while still listening for Cancel / new input ----
            let cancel = agent.begin_turn();
            let fut = agent.turn_inner(text);
            tokio::pin!(fut);
            loop {
                tokio::select! {
                    res = &mut fut => {
                        if let Err(e) = res {
                            let _ = ev_tx.send(Event::TurnComplete { stop: StopReason::Error(e.to_string()) });
                        }
                        break;
                    }
                    op = ops_rx.recv() => match op {
                        None => { cancel.cancel(); }
                        Some(Op::Cancel) => cancel.cancel(),
                        Some(Op::SendUserMessage { text }) => queue.push_back(text),
                        Some(Op::Approve { .. }) => {}
                    },
                    got = job_rx.recv() => { if let Ok(e) = got { pending_jobs.push_back(e); } }
                }
            }
        }
        let _ = agent.shutdown().await;
    });
    (engine, handle)
}

fn announce_job(tx: &broadcast::Sender<Event>, ev: &CompletionEvent) {
    let state = match &ev.state {
        JobState::Completed { exit_code } => JobState::Completed { exit_code: *exit_code },
        JobState::Failed { exit_code } => JobState::Failed { exit_code: *exit_code },
        JobState::Running => JobState::Running,
    };
    let _ = tx.send(Event::JobUpdated { id: format!("job-{}", ev.job_id.0), state });
}

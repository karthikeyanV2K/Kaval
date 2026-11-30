//! The engine task: owns the `AgentLoop` and talks to frontends only through
//! channels (`Op` in, `Event` out). The TUI never awaits a turn.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use kaval_jobs::{CompletionEvent, JobManager};
use kaval_vault::Vault;
use kaval_protocol::{Event, JobState, Op, ProviderInfo, StopReason};
use tokio::sync::{broadcast, mpsc};
use tracing::info;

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
        // Sub-agent events arrive on an mpsc channel (the swarm tasks take an
        // `mpsc::Sender<Event>`); forward them onto the broadcast bus so the
        // frontend sees tagged `Event::Agent` values like any other event.
        let (swarm_tx, mut swarm_rx) = mpsc::channel::<Event>(256);
        let swarm_ev_tx = ev_tx.clone();
        tokio::spawn(async move {
            while let Some(ev) = swarm_rx.recv().await {
                let _ = swarm_ev_tx.send(ev);
            }
        });
        // Clone of the shared approval registry so `Op::Approve` can be routed
        // to the parked call without borrowing the agent loop.
        let approvals = agent.approval_registry();

        let mut queue: VecDeque<String> = VecDeque::new();
        let mut pending_jobs: VecDeque<CompletionEvent> = VecDeque::new();

        let mut stats_tick = tokio::time::interval(Duration::from_secs(1));
        // Jobs the frontend has already been told about.
        let mut announced: std::collections::HashSet<u64> = std::collections::HashSet::new();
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
                            Some(Op::SetApiKey { provider, api_key }) => {
                                store_api_key(&ev_tx, &provider, &api_key);
                                continue;
                            }
                            _ => continue,
                        },
                        got = job_rx.recv() => { if let Ok(e) = got { announce_job(&ev_tx, &e); pending_jobs.push_back(e); } continue }
                        _ = tokio::time::sleep(Duration::from_secs(5)) => continue,
                    }
                }
            } else {
                tokio::select! {
                    op = ops_rx.recv() => match op {
                        None => break 'outer,
                        Some(Op::SendUserMessage { text }) => text,
                        Some(Op::Cancel) => { agent.cancel_turn(); continue }
                        Some(Op::Approve { id, allow }) => {
                            let _ = approvals.resolve(&id, allow).await;
                            continue;
                        }
                        Some(Op::SetApiKey { provider, api_key }) => {
                            store_api_key(&ev_tx, &provider, &api_key);
                            continue;
                        }
                    },
                    got = job_rx.recv() => { if let Ok(e) = got { announce_job(&ev_tx, &e); pending_jobs.push_back(e); } continue }
                    _ = stats_tick.tick() => {
                        announce_new_jobs(&jobs, &mut announced, &ev_tx);
                        agent.emit_stats();
                        // The inspector and the session tree change as the
                        // agent works, so both overlays are refreshed on the
                        // same once-a-second beat as the header.
                        agent.emit_context();
                        agent.emit_session_tree();
                        continue
                    }
                }
            };

            // ---- run one turn while still listening for Cancel / new input ----
            // Kick off the swarm's builders first: this clones the provider
            // handles and returns immediately, so it does not hold the loop
            // while the lead turn runs. Their events are tagged with the
            // producing agent id and forwarded on the broadcast bus.
            let swarm_handle = agent.spawn_swarm_tasks(swarm_tx.clone(), text.clone());
            let cancel = agent.begin_turn();
            let mut turn_error: Option<String> = None;
            {
                // The turn future holds `agent` mutably; the scope ends the
                // borrow so the snapshots below can read the finished state.
                let fut = agent.turn_inner(text);
                tokio::pin!(fut);
                loop {
                    tokio::select! {
                        res = &mut fut => {
                            // Reported below, through the session log, so the
                            // tree's branch outcome reflects a failed turn.
                            if let Err(e) = res {
                                turn_error = Some(e.to_string());
                            }
                            break;
                        }
                        op = ops_rx.recv() => match op {
                            None => { cancel.cancel(); }
                            Some(Op::Cancel) => cancel.cancel(),
                            Some(Op::SendUserMessage { text }) => queue.push_back(text),
                            Some(Op::Approve { id, allow }) => {
                                let _ = approvals.resolve(&id, allow).await;
                            }
                            Some(Op::SetApiKey { provider, api_key }) => {
                                store_api_key(&ev_tx, &provider, &api_key);
                            }
                        },
                        got = job_rx.recv() => { if let Ok(e) = got { announce_job(&ev_tx, &e); pending_jobs.push_back(e); } }
                        // A job started by this turn's shell call shows up at once.
                        _ = stats_tick.tick() => announce_new_jobs(&jobs, &mut announced, &ev_tx),
                    }
                }
            }
            if let Some(err) = turn_error {
                let ev = Event::TurnComplete {
                    stop: StopReason::Error(err),
                };
                agent.log_event(ev.clone());
                let _ = ev_tx.send(ev);
            }

            // Refresh the inspector and tree snapshots now that the turn is
            // over, so an overlay opened at this point already shows it.
            agent.emit_stats();
            agent.emit_context();
            agent.emit_session_tree();

            // Let the sub-agent turns finish before picking up the next message.
            if let Err(e) = swarm_handle.await {
                info!("swarm task error: {e}");
            }
        }
        let _ = agent.shutdown().await;
    });
    (engine, handle)
}

/// The known provider catalogue with per-provider key status.
///
/// `has_key` reflects whether the vault currently holds a secret for each
/// provider id, so the TUI's connect overlay can mark entries as configured.
pub(crate) fn provider_catalogue(vault: &Vault) -> Vec<ProviderInfo> {
    const CATALOGUE: &[(&str, &str)] = &[
        ("groq", "Groq"),
        ("openai", "OpenAI"),
        ("anthropic", "Anthropic"),
        ("gemini", "Gemini"),
        ("openai_compatible", "OpenAI-compatible"),
        ("ollama", "Ollama (local)"),
        ("custom", "Custom"),
    ];
    CATALOGUE
        .iter()
        .map(|&(id, label)| {
            let has_key = matches!(vault.get(id), Ok(Some(_)));
            ProviderInfo {
                id: id.to_string(),
                label: label.to_string(),
                has_key,
            }
        })
        .collect()
}

/// Store `api_key` for `provider` in the vault, then refresh the provider list
/// and post a transcript note. The key itself is never logged or echoed.
///
/// On success a fresh [`Event::Providers`] snapshot and a
/// [`Event::TextDelta`] confirmation are emitted; on failure an error note is
/// emitted instead.
pub(crate) fn store_api_key(ev_tx: &broadcast::Sender<Event>, provider: &str, api_key: &str) {
    match Vault::open() {
        Ok(vault) => match vault.set(provider, api_key) {
            Ok(()) => {
                let _ = ev_tx.send(Event::Providers {
                    providers: provider_catalogue(&vault),
                });
                let _ = ev_tx.send(Event::TextDelta {
                    text: format!("\nstored key for {provider}\n"),
                });
            }
            Err(e) => {
                let _ = ev_tx.send(Event::TextDelta {
                    text: format!("\nfailed to store key for {provider}: {e}\n"),
                });
            }
        },
        Err(e) => {
            let _ = ev_tx.send(Event::TextDelta {
                text: format!("\nfailed to open vault: {e}\n"),
            });
        }
    }
}
/// Announces jobs the frontend has not seen yet, with their command lines.
fn announce_new_jobs(
    jobs: &JobManager,
    seen: &mut std::collections::HashSet<u64>,
    tx: &broadcast::Sender<Event>,
) {
    for info in jobs.list() {
        if seen.insert(info.id.0) {
            let id = format!("job-{}", info.id.0);
            let _ = tx.send(Event::JobStarted { id: id.clone(), command: info.command });
            // A job that already finished before the first scan still needs its outcome.
            if !matches!(info.state, JobState::Running) {
                let _ = tx.send(Event::JobUpdated { id, state: info.state });
            }
        }
    }
}

fn announce_job(tx: &broadcast::Sender<Event>, ev: &CompletionEvent) {
    let state = match &ev.state {
        JobState::Completed { exit_code } => JobState::Completed { exit_code: *exit_code },
        JobState::Failed { exit_code } => JobState::Failed { exit_code: *exit_code },
        JobState::Running => JobState::Running,
    };
    let _ = tx.send(Event::JobUpdated { id: format!("job-{}", ev.job_id.0), state });
}

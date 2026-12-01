//! The engine task: owns the `AgentLoop` and talks to frontends only through
//! channels (`Op` in, `Event` out). The TUI never awaits a turn.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use kaval_jobs::{CompletionEvent, JobManager};
use kaval_providers::provider::Provider;
use kaval_vault::Vault;
use kaval_protocol::{Event, JobState, Op, ProviderInfo, StopReason};
use tokio::sync::{broadcast, mpsc};
use tracing::info;

use crate::agent_loop::AgentLoop;
use crate::config::ProviderConfig;
use crate::format_job_completion;

/// Build the provider chain for `provider`.
///
/// `base_url`, when set, overrides the adapter's default endpoint. Every entry
/// is a real provider: there is no built-in stand-in, so a failed request is
/// reported as a failure rather than answered by a fake one.
pub(crate) fn provider_chain(
    provider: &ProviderConfig,
    api_key: &str,
    base_url: Option<&str>,
) -> anyhow::Result<Vec<Arc<dyn Provider>>> {
    use kaval_providers::adapters::{Anthropic, Gemini, OpenAiChat};

    let mut providers: Vec<Arc<dyn Provider>> = Vec::new();

    match provider {
        ProviderConfig::OpenAiChat => {
            let url = base_url
                .map(str::to_string)
                .or_else(|| std::env::var("OPENAI_BASE_URL").ok())
                .unwrap_or_else(|| "https://api.openai.com/v1".to_string());
            providers.push(Arc::new(OpenAiChat::new(api_key).with_base_url(url)));
        }
        ProviderConfig::Anthropic => {
            let url = base_url
                .map(str::to_string)
                .or_else(|| std::env::var("ANTHROPIC_BASE_URL").ok())
                .unwrap_or_else(|| "https://api.anthropic.com/v1".to_string());
            providers.push(Arc::new(
                Anthropic::new(api_key).with_base_url(url).with_max_tokens(4096),
            ));
        }
        ProviderConfig::Gemini => {
            let url = base_url
                .map(str::to_string)
                .or_else(|| std::env::var("GEMINI_BASE_URL").ok())
                .unwrap_or_else(|| {
                    "https://generativelanguage.googleapis.com/v1beta".to_string()
                });
            providers.push(Arc::new(Gemini::new(api_key).with_base_url(url)));
        }
        ProviderConfig::Groq | ProviderConfig::OpenAiCompatible => {
            let url = base_url
                .map(str::to_string)
                .unwrap_or_else(|| "https://api.groq.com/openai/v1".to_string());
            providers.push(Arc::new(OpenAiChat::new(api_key).with_base_url(url)));
        }
    }

    Ok(providers)
}

/// Everything the engine needs to rebuild a provider chain while running.
#[derive(Debug, Clone, Default)]
pub struct ProviderContext {
    /// Base URL override for the provider endpoint.
    pub base_url: Option<String>,
}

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
    ctx: ProviderContext,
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
                                apply_api_key(&mut agent, &ev_tx, &provider, &api_key, &ctx);
                                continue;
                            }
                            Some(Op::SetModel { model }) => {
                                agent.set_model(model);
                                agent.emit_stats();
                                continue;
                            }
                            Some(Op::RefreshModels) => {
                                continue;
                            }
                            Some(Op::ProbeModel { .. }) => {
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
                            apply_api_key(&mut agent, &ev_tx, &provider, &api_key, &ctx);
                            continue;
                        }
                        Some(Op::SetModel { model }) => {
                            agent.set_model(model);
                            agent.emit_stats();
                            continue;
                        }
                        Some(Op::RefreshModels) => {
                            continue;
                        }
                        Some(Op::ProbeModel { .. }) => {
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
            // A provider or model change is applied after the turn: the turn
            // holds the agent loop mutably, and swapping the provider in the
            // middle of a stream would break it.
            let mut pending_key: Option<(String, String)> = None;
            let mut pending_model: Option<String> = None;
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
                                pending_key = Some((provider, api_key));
                            }
                            Some(Op::SetModel { model }) => {
                                pending_model = Some(model);
                            }
                            Some(Op::RefreshModels) => {}
                            Some(Op::ProbeModel { .. }) => {}
                        },
                        got = job_rx.recv() => { if let Ok(e) = got { announce_job(&ev_tx, &e); pending_jobs.push_back(e); } }
                        // A job started by this turn's shell call shows up at once.
                        _ = stats_tick.tick() => announce_new_jobs(&jobs, &mut announced, &ev_tx),
                    }
                }
            }
            if let Some((provider, api_key)) = pending_key {
                apply_api_key(&mut agent, &ev_tx, &provider, &api_key, &ctx);
            }
            if let Some(model) = pending_model {
                agent.set_model(model);
                agent.emit_stats();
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
        ("exa", "Exa (web search)"),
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

/// Write `api_key` for `provider` into the vault and return the refreshed
/// provider catalogue. The key itself is never logged or echoed.
fn save_key(provider: &str, api_key: &str) -> Result<Vec<ProviderInfo>, String> {
    let vault = Vault::open().map_err(|e| format!("could not open the vault: {e}"))?;
    vault
        .set(provider, api_key)
        .map_err(|e| format!("could not store the {provider} key: {e}"))?;
    Ok(provider_catalogue(&vault))
}

/// Store `api_key` for `provider` in the vault, then refresh the provider list
/// and post a transcript note. The key itself is never logged or echoed.
///
/// On success a fresh [`Event::Providers`] snapshot and a
/// [`Event::TextDelta`] confirmation are emitted; on failure an error note is
/// emitted instead.
#[cfg(test)]
pub(crate) fn store_api_key(ev_tx: &broadcast::Sender<Event>, provider: &str, api_key: &str) {
    match save_key(provider, api_key) {
        Ok(providers) => {
            let _ = ev_tx.send(Event::Providers { providers });
            let _ = ev_tx.send(Event::TextDelta {
                text: format!("\nstored key for {provider}\n"),
            });
        }
        Err(e) => {
            let _ = ev_tx.send(Event::TextDelta {
                text: format!("\n{e}\n"),
            });
        }
    }
}

/// Store an API key for `provider` and make that provider the live one.
///
/// Storing the key alone is not enough: the running session keeps talking to
/// the provider it started with. So the key is written to the vault, the
/// provider chain is rebuilt around it, and the agent switches over straight
/// away (with that provider's default model unless the user picked one).
fn apply_api_key(
    agent: &mut AgentLoop,
    ev_tx: &broadcast::Sender<Event>,
    provider: &str,
    api_key: &str,
    ctx: &ProviderContext,
) {
    let key = api_key.trim();
    if key.is_empty() {
        let _ = ev_tx.send(Event::Notice {
            text: format!("no key entered for {provider}; nothing was stored"),
        });
        return;
    }

    // Persist first: the key must survive a restart.
    match save_key(provider, key) {
        Ok(providers) => {
            let _ = ev_tx.send(Event::Providers { providers });
        }
        Err(e) => {
            let _ = ev_tx.send(Event::Notice { text: e });
            return;
        }
    }

    // Search keys are not chat providers: storing the key is the whole job,
    // because `web_search` reads it from the vault on every call.
    if provider == "exa" {
        let _ = ev_tx.send(Event::Notice {
            text: "exa key saved — web_search is ready".to_string(),
        });
        return;
    }

    // Then switch the live session over to it.
    let (config, base_url) = match provider {
        "ollama" => (
            ProviderConfig::OpenAiCompatible,
            Some("http://127.0.0.1:11434/v1".to_string()),
        ),
        "custom" => (
            ProviderConfig::OpenAiCompatible,
            ctx.base_url.clone().or_else(|| Some("http://127.0.0.1:8000/v1".to_string())),
        ),
        other => match ProviderConfig::from_str(other) {
            Ok(cfg) => (cfg, ctx.base_url.clone()),
            Err(_) => {
                let _ = ev_tx.send(Event::Notice {
                    text: format!("{other} is not a known provider; the key was stored but not used"),
                });
                return;
            }
        },
    };

    let chain = match provider_chain(&config, key, base_url.as_deref()) {
        Ok(chain) => chain,
        Err(e) => {
            let _ = ev_tx.send(Event::Notice {
                text: format!("could not build the {provider} client: {e}"),
            });
            return;
        }
    };
    agent.set_providers(chain);

    // Keep a model the user chose; otherwise take the provider's default.
    let model = match agent.model() {
        "" => config.default_model().to_string(),
        current => current.to_string(),
    };
    agent.set_model(model.clone());
    agent.emit_stats();

    let _ = ev_tx.send(Event::ProviderChanged {
        provider: config.label().to_string(),
        model: model.clone(),
    });
    let _ = ev_tx.send(Event::Notice {
        text: format!("{provider} key saved — now using {}", model),
    });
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

#[cfg(test)]
mod tests {
    use super::*;
    use kaval_context::{Budget, Inspector};
    use kaval_hooks::HookEngine;
    use kaval_session::EventLog;
    use kaval_subagents::{Limits, PlanGate, Swarm};
    use kaval_tools::Registry as ToolsRegistry;

    /// The crate-wide lock for tests that move environment variables.
    use crate::ENV_LOCK;

    /// Builds an agent loop with no provider: the state a fresh launch is in
    /// before any key is stored.
    fn agent_without_provider(workspace: &std::path::Path) -> AgentLoop {
        let jobs = Arc::new(JobManager::new(workspace.join("jobs")));
        let log = EventLog::with_jsonl(workspace.join("session.jsonl")).expect("event log");
        let sandbox = kaval_sandbox::create_with(
            kaval_sandbox::SandboxMode::WorkspaceWrite,
            workspace.to_path_buf(),
            Vec::new(),
        );
        AgentLoop::new(
            ToolsRegistry::with_job_manager(jobs.clone()),
            Vec::new(),
            log,
            Inspector::new(),
            Budget::new(10_000),
            (*jobs).clone(),
            sandbox,
            Swarm::new(Limits::default()),
            PlanGate::new(),
            HookEngine::new(),
            workspace.to_path_buf(),
            String::new(),
        )
    }

    #[test]
    fn storing_a_key_switches_the_live_provider() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("kaval-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::env::set_var("KAVAL_VAULT_DIR", &dir);
        std::env::set_var("KAVAL_VAULT_NO_KEYRING", "1");

        let mut agent = agent_without_provider(&dir);
        let (tx, mut rx) = broadcast::channel(16);
        apply_api_key(
            &mut agent,
            &tx,
            "anthropic",
            "sk-test-key",
            &ProviderContext { base_url: None },
        );

        // The key is stored, so it survives a restart.
        let vault = Vault::open().expect("vault");
        assert_eq!(
            vault.get("anthropic").expect("get").as_deref(),
            Some("sk-test-key")
        );

        // The live session now talks to the provider the key belongs to.
        assert_eq!(agent.providers()[0].id(), "anthropic");
        assert_eq!(agent.model(), "claude-3-5-sonnet");

        // And the user is told about it.
        let mut saw_change = false;
        let mut saw_notice = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                Event::ProviderChanged { provider, .. } => {
                    assert_eq!(provider, "anthropic");
                    saw_change = true;
                }
                Event::Notice { text } => {
                    assert!(text.contains("anthropic"), "unexpected notice: {text}");
                    saw_notice = true;
                }
                _ => {}
            }
        }
        assert!(saw_change, "the UI must learn about the new provider");
        assert!(saw_notice, "the UI must show a confirmation");

        std::env::remove_var("KAVAL_VAULT_DIR");
        std::env::remove_var("KAVAL_VAULT_NO_KEYRING");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_key_is_refused() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("kaval-empty-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::env::set_var("KAVAL_VAULT_DIR", &dir);
        std::env::set_var("KAVAL_VAULT_NO_KEYRING", "1");

        let mut agent = agent_without_provider(&dir);
        let (tx, mut rx) = broadcast::channel(16);
        apply_api_key(
            &mut agent,
            &tx,
            "anthropic",
            "   ",
            &ProviderContext { base_url: None },
        );

        // The provider is untouched: no key, no switch.
        assert!(
            agent.providers().is_empty(),
            "a rejected key must not add a provider"
        );
        assert!(agent.model().is_empty());
        assert!(matches!(rx.try_recv(), Ok(Event::Notice { .. })));

        std::env::remove_var("KAVAL_VAULT_DIR");
        std::env::remove_var("KAVAL_VAULT_NO_KEYRING");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn storing_an_exa_key_keeps_the_chat_provider() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("kaval-exa-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::env::set_var("KAVAL_VAULT_DIR", &dir);
        std::env::set_var("KAVAL_VAULT_NO_KEYRING", "1");

        let mut agent = agent_without_provider(&dir);
        let (tx, mut rx) = broadcast::channel(16);
        apply_api_key(
            &mut agent,
            &tx,
            "exa",
            "exa-test-key",
            &ProviderContext { base_url: None },
        );

        // The search key is stored and the chat provider is left alone.
        let vault = Vault::open().expect("vault");
        assert_eq!(
            vault.get("exa").expect("get").as_deref(),
            Some("exa-test-key")
        );
        assert!(
            agent.providers().is_empty(),
            "a search key must not add a chat provider"
        );
        let catalogue = provider_catalogue(&vault);
        assert!(
            catalogue.iter().any(|p| p.id == "exa" && p.has_key),
            "the connect overlay learns the key is set"
        );

        let mut noticed = None;
        while let Ok(ev) = rx.try_recv() {
            if let Event::Notice { text } = ev {
                noticed = Some(text);
            }
        }
        let noticed = noticed.expect("a confirmation notice");
        assert!(
            noticed.contains("web_search"),
            "unexpected notice: {noticed}"
        );

        std::env::remove_var("KAVAL_VAULT_DIR");
        std::env::remove_var("KAVAL_VAULT_NO_KEYRING");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

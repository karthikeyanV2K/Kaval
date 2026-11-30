//! Kaval CLI: wires TUI + core + providers into a runnable agent.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use clap::Parser;
use crossterm::{
    event::{self, DisableMouseCapture, EnableMouseCapture, Event as CrosstermEvent},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use dirs;
use kaval_context::{Budget, ContextKind, Inspector};
use kaval_hooks::HookEngine;
use kaval_jobs::JobManager;
use kaval_protocol::Op;
use kaval_providers::{
    adapters::{Anthropic, Gemini, OpenAiChat},
    provider::Provider,
};
use kaval_sandbox::{create as create_sandbox};
use kaval_session::EventLog;
use kaval_subagents::{AgentSpec, Limits, PlanGate, Role, Swarm};
use kaval_tools::Registry as ToolsRegistry;
use kaval_tui::{App, state::OpOutcome};
use ratatui::{Terminal, backend::CrosstermBackend};
use tracing::info;
use tracing_subscriber::{EnvFilter, FmtSubscriber};

mod agent_loop;
mod config;

use agent_loop::AgentLoop;
use config::{Config, ProviderConfig};

/// Command-line arguments.
#[derive(Parser, Debug)]
#[command(name = "kaval", version, about = "AFOT coding agent")]
struct Args {
    /// Path to config file (default: ~/.config/kaval/config.toml)
    #[arg(long, env = "KAVAL_CONFIG")]
    config: Option<PathBuf>,

    /// Override provider (openai_chat, anthropic, gemini, mock)
    #[arg(long, env = "KAVAL_PROVIDER")]
    provider: Option<String>,

    /// Override model
    #[arg(long, env = "KAVAL_MODEL")]
    model: Option<String>,

    /// Override API key
    #[arg(long, env = "KAVAL_API_KEY")]
    api_key: Option<String>,

    /// Override sandbox mode (read_only, workspace_write, full_access)
    #[arg(long, env = "KAVAL_SANDBOX_MODE")]
    sandbox_mode: Option<String>,

    /// Maximum agents in swarm
    #[arg(long, env = "KAVAL_MAX_AGENTS")]
    max_agents: Option<usize>,

    /// Token budget for context window
    #[arg(long, env = "KAVAL_TOKEN_BUDGET")]
    token_budget: Option<u64>,

    /// Run in headless mode (no TUI)
    #[arg(long)]
    headless: bool,

    /// Initial prompt to send
    #[arg(long)]
    prompt: Option<String>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Initialize tracing
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    FmtSubscriber::builder().with_env_filter(filter).init();

    let args = Args::parse();

    // Load configuration
    let mut config = if let Some(config_path) = &args.config {
        Config::load(config_path)?
    } else {
        Config::load_default()?
    };

    // Apply CLI overrides
    if let Some(p) = args.provider {
        config.provider = Some(ProviderConfig::from_str(&p)?);
    }
    if let Some(m) = args.model {
        config.model = Some(m);
    }
    if let Some(k) = args.api_key {
        config.api_key = Some(k);
    }
    if let Some(s) = args.sandbox_mode {
        config.sandbox_mode = Some(s.parse()?);
    }
    if let Some(a) = args.max_agents {
        config.max_agents = Some(a);
    }
    if let Some(t) = args.token_budget {
        config.token_budget = Some(t);
    }

    // Validate required config
    let provider = config.provider.ok_or_anyhow("provider not configured")?;
    let model = config.model.ok_or_anyhow("model not configured")?;
    let api_key = config
        .api_key
        .or_else(|| std::env::var("OPENAI_API_KEY").ok())
        .or_else(|| std::env::var("ANTHROPIC_API_KEY").ok())
        .or_else(|| std::env::var("GEMINI_API_KEY").ok())
        .ok_or_anyhow("API key not configured")?;
    let sandbox_mode = config.sandbox_mode.unwrap_or(config::SandboxModeConfig::WorkspaceWrite);
    let max_agents = config.max_agents.unwrap_or(4);
    let token_budget = config.token_budget.unwrap_or(200_000);

    info!("Starting kaval with provider={:?}, model={}, sandbox={:?}", provider, model, sandbox_mode);

    // Create provider chain with failover
    let provider_chain = create_provider_chain(&provider, &model, &api_key, token_budget).await?;

    // Create sandbox
    let workspace = std::env::current_dir()?;
    let sandbox = create_sandbox(sandbox_mode.into(), &workspace);

    // Create job manager
    let job_log_dir = dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("kaval")
        .join("jobs");
    let job_manager = Arc::new(JobManager::new(job_log_dir));

    // Create tool registry with built-in tools
    let tool_registry = ToolsRegistry::with_job_manager(job_manager.clone());

    // Create session event log
    let session_dir = dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("kaval");
    std::fs::create_dir_all(&session_dir)?;
    let session_log_path = session_dir.join("session.jsonl");
    let event_log = EventLog::with_jsonl(&session_log_path)?;

    // Create context inspector and budget
    let mut inspector = Inspector::new();
    let mut budget = Budget::new(token_budget);

    // Add system prompt to context
    let system_prompt = build_system_prompt();
    let system_tokens = estimate_tokens(&system_prompt);
    let system_id = inspector.add(ContextKind::System, system_tokens as u64);
    inspector.pin(system_id).ok();
    budget.record(system_tokens as u64);

    // Create swarm with limits
    let limits = Limits::default().with_max_agents(max_agents);
    let swarm = Swarm::new(limits);
    let plan_gate = PlanGate::new();

    // Spawn lead agent
    let lead_spec = AgentSpec::new("lead", Role::Lead, model.clone(), token_budget);
    let _lead_id = swarm.spawn(lead_spec)?;

    // Create hook engine
    let hook_engine = HookEngine::new();

    // Create agent loop
    let agent_loop = AgentLoop::new(
        tool_registry,
        provider_chain,
        model.clone(),
        event_log,
        inspector,
        budget,
        sandbox,
        swarm,
        plan_gate,
        hook_engine,
        workspace.clone(),
    );

    if args.headless {
        run_headless(agent_loop, args.prompt).await?;
    } else {
        run_tui(agent_loop, args.prompt, model, provider.label().to_string()).await?;
    }

    Ok(())
}

/// Create the provider chain with retry policy and failover to mock.
async fn create_provider_chain(
    provider: &ProviderConfig,
    _model: &str,
    api_key: &str,
    _token_budget: u64,
) -> anyhow::Result<Vec<Arc<dyn Provider>>> {
    let mut providers: Vec<Arc<dyn Provider>> = Vec::new();

    // Primary provider
    match provider {
        ProviderConfig::OpenAiChat => {
            let p = OpenAiChat::new(api_key).with_base_url(
                std::env::var("OPENAI_BASE_URL").unwrap_or_else(|_| "https://api.openai.com/v1".to_string()),
            );
            providers.push(Arc::new(p));
        }
        ProviderConfig::Anthropic => {
            let p = Anthropic::new(api_key)
                .with_base_url(
                    std::env::var("ANTHROPIC_BASE_URL").unwrap_or_else(|_| "https://api.anthropic.com/v1".to_string()),
                )
                .with_max_tokens(4096);
            providers.push(Arc::new(p));
        }
        ProviderConfig::Gemini => {
            let p = Gemini::new(api_key).with_base_url(
                std::env::var("GEMINI_BASE_URL").unwrap_or_else(|_| "https://generativelanguage.googleapis.com/v1beta".to_string()),
            );
            providers.push(Arc::new(p));
        }
        ProviderConfig::Mock => {
            let p = OpenAiChat::unauthenticated().with_base_url("http://127.0.0.1:8787/v1");
            providers.push(Arc::new(p));
        }
    }

    // Add mock as last resort failover (if not already mock)
    if !matches!(provider, ProviderConfig::Mock) {
        let mock = OpenAiChat::unauthenticated().with_base_url("http://127.0.0.1:8787/v1");
        providers.push(Arc::new(mock));
    }

    Ok(providers)
}

/// Build the system prompt for the agent.
fn build_system_prompt() -> String {
    r#"You are Kaval, an AI coding agent. You have access to tools for reading, writing, and executing code.

Available tools:
- read_file: Read a file with optional offset/limit
- edit_file: Edit a file using old_string/new_string or unified diff
- shell: Run shell commands (with sandbox confinement)
- grep: Search for patterns in files

Always prefer reading files before editing. Run tests after making changes.
Use the sandbox for all shell commands - it restricts writes to the workspace.

Think step by step. Be concise and precise."#.to_string()
}

/// Estimate token count for a string (rough approximation: 1 token ~= 4 chars).
fn estimate_tokens(text: &str) -> usize {
    (text.len() + 3) / 4
}

/// Run in headless mode (no TUI).
async fn run_headless(mut agent_loop: AgentLoop, initial_prompt: Option<String>) -> anyhow::Result<()> {
    if let Some(prompt) = initial_prompt {
        let events = agent_loop.turn(prompt).await?;
        for event in events {
            println!("Event: {:?}", event);
        }
    }

    // Simple REPL
    use std::io::{self, Write};
    loop {
        print!("> ");
        io::stdout().flush()?;
        let mut input = String::new();
        io::stdin().read_line(&mut input)?;
        let input = input.trim();
        if input.is_empty() {
            continue;
        }
        if input == "exit" || input == "quit" {
            break;
        }
        let events = agent_loop.turn(input.to_string()).await?;
        for event in events {
            println!("Event: {:?}", event);
        }
    }
    Ok(())
}

/// A turn in flight: the loop travels with the future and comes back when the
/// turn ends, so the UI owns the work instead of borrowing the loop.
type TurnOutcome = (AgentLoop, anyhow::Result<Vec<kaval_protocol::Event>>);
type TurnFuture = std::pin::Pin<Box<dyn std::future::Future<Output = TurnOutcome>>>;

/// Hand `text` to the engine as a background turn.
///
/// Nothing is awaited here: the future is stored and advanced by the event
/// loop, which keeps input, animation and `esc` responsive while the agent
/// waits on a provider or a tool.
fn start_turn(
    agent: &mut Option<AgentLoop>,
    turn: &mut Option<TurnFuture>,
    text: String,
    app: &mut App,
) {
    if turn.is_some() {
        app.transcript.push(kaval_tui::state::TranscriptLine::Note(
            "still working — esc cancels the current turn".to_string(),
        ));
        return;
    }
    let Some(agent) = agent.take() else {
        return;
    };
    app.busy = true;
    *turn = Some(Box::pin(agent.into_turn(text)));
}

/// Run with TUI.
async fn run_tui(
    agent_loop: AgentLoop,
    initial_prompt: Option<String>,
    model: String,
    provider: String,
) -> anyhow::Result<()> {
    // Setup terminal
    enable_raw_mode()?;
    let mut stdout = std::io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    // Create TUI app, seeded with the live model/provider for the app bar.
    let mut app = App::new();
    app.model = model;
    app.provider = provider;

    let mut agent = Some(agent_loop);
    // Taken before the loop can be moved into a turn; valid for every turn.
    let cancel = agent
        .as_ref()
        .map(|loop_| loop_.cancel_token())
        .expect("agent loop present");
    let mut turn: Option<TurnFuture> = None;

    if let Some(prompt) = initial_prompt {
        app.transcript
            .push(kaval_tui::state::TranscriptLine::User(prompt.clone()));
        start_turn(&mut agent, &mut turn, prompt, &mut app);
    }

    let mut last_tick = Instant::now();

    loop {
        // Input first: the turn never sits between the key press and the draw.
        if event::poll(std::time::Duration::from_millis(10))? {
            if let CrosstermEvent::Key(key) = event::read()? {
                let quit = key
                    .modifiers
                    .contains(crossterm::event::KeyModifiers::CONTROL)
                    && matches!(
                        key.code,
                        crossterm::event::KeyCode::Char('c') | crossterm::event::KeyCode::Char('q')
                    );
                if quit {
                    cancel.cancel();
                    break;
                }
                if let OpOutcome::Send(op) = app.handle_key(key) {
                    match op {
                        Op::SendUserMessage { text } => {
                            start_turn(&mut agent, &mut turn, text, &mut app)
                        }
                        Op::Cancel => cancel.cancel(),
                        Op::Approve { id, allow } => info!("Approval: {} -> {}", id, allow),
                    }
                }
            }
        }

        // Advance the in-flight turn, yielding to the loop every frame.
        if let Some(fut) = turn.as_mut() {
            tokio::select! {
                (finished, result) = fut => {
                    agent = Some(finished);
                    turn = None;
                    app.busy = false;
                    match result {
                        Ok(events) => {
                            for event in events {
                                app.handle_event(event);
                            }
                        }
                        Err(err) => app.error = Some(err.to_string()),
                    }
                }
                _ = tokio::time::sleep(std::time::Duration::from_millis(16)) => {}
            }
        } else {
            tokio::time::sleep(std::time::Duration::from_millis(16)).await;
        }

        if last_tick.elapsed() >= std::time::Duration::from_millis(33) {
            app.tick();
            last_tick = Instant::now();
        }

        terminal.draw(|f| app.render(f))?;
    }

    if let Some(mut finished) = agent {
        finished.shutdown().await?;
    }

    // Restore terminal
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen, DisableMouseCapture)?;
    terminal.show_cursor()?;

    Ok(())
}

/// Extension trait for anyhow error construction.
trait AnyhowExt<T> {
    fn ok_or_anyhow<E: std::fmt::Display>(self, msg: E) -> anyhow::Result<T>;
}

impl<T> AnyhowExt<T> for Option<T> {
    fn ok_or_anyhow<E: std::fmt::Display>(self, msg: E) -> anyhow::Result<T> {
        self.ok_or_else(|| anyhow::anyhow!(msg.to_string()))
    }
}

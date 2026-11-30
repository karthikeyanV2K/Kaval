# AFOT-RS — Plan

A Rust rewrite of an agentic coding CLI: engine/UI split like Codex, a real
parallel tool-call scheduler, provider-agnostic dynamic model fetch, and a
Ratatui TUI with split panes. Target: the things Claude Code does not give you
(event-driven wakeups, shared task graph, context inspector, branching, replay,
budgets, verifier loops).

Status: engine/UI split implemented over a channel-based Op/Event protocol, with
a parallel scheduler, streaming events, approvals, a swarm grid, an OS sandbox,
the context inspector, a session tree and budgets. Remaining gaps: a
real-provider live test needs a stored key, per-token streaming from real
providers is not wired, and phase 7 (gateway, billing, hosted agents) is not
started. Rows marked (mine) are general knowledge, not verified against sources.

## Running

`kaval` talks to a real provider; there is no mock or stand-in in the binary.
Store a key once, then start the TUI:

```sh
cargo run -p kaval-cli -- auth set anthropic sk-ant-...
cargo run -p kaval-cli
```

A key that is already in the vault is enough on its own: the next `kaval` picks
that provider up by itself. With nothing stored the TUI opens on the **/connect**
screen — pick a provider, paste its key, and the live session switches to it.
A `--headless` run has nobody to ask, so it exits with a hint to store a key.
You can also add a key from inside the TUI with **/connect** — the key is saved
to the vault *and* the running session switches to that provider right away
(the header shows the new provider and model).

Useful flags: `--headless --prompt "..."` for a one-shot run, `--config <path>`,
`--api-key`, `--base-url`, `--sandbox-mode`, `--max-agents`, `--token-budget`.
The config file lives at `%APPDATA%\kaval\config.toml` on Windows and
`~/.config/kaval/config.toml` elsewhere.

### Keyboard and mouse

The input line is a real editor: **←/→** move the cursor, **Ctrl+←/Ctrl+→** move
by word, **Home/End** jump to the start/end, and **Delete** removes the
character under the cursor. **↑/↓** recall submitted prompts (your draft comes
back when you reach the bottom). **Enter** sends, **Esc** cancels the turn.

**Tab** changes the agent mode (plan → edit → auto) in the main view, and moves
the pane focus in the swarm view. **/** on an empty prompt opens the command
palette, the way opencode does: type the command name to filter, **↑/↓** move
the highlight, **Enter** runs it. A command typed straight into the prompt
(`/jobs`) runs the same way. **Ctrl+M** opens the model picker; **Enter** on a
model uses it from then on. In any list, **Esc** closes. Enter never sends a
hidden prompt while a dialog is open.

### Copy and paste

- **Ctrl+V** pastes the clipboard into the prompt, at the cursor. A paste that
  contains newlines becomes one line, so a pasted block is not sent as many
  separate messages.
- **Ctrl+Y** (or **/copy**) copies the agent's last reply to the clipboard.
- **Clicking a line in the transcript** copies that line.
- **/paste** pastes from the command palette, and the API-key field in
  **/connect** accepts a pasted key too.

Mouse input works too: click the input line to focus it (the cursor lands at the
clicked column), click the transcript or dock to focus them, click an agent pane
to focus it, and use the wheel to scroll the transcript or move through an open
list. Clicking outside a dialog closes it (approval prompts still need **y** or
**n**).

---

## 1. Architecture

Engine and UI are separate processes talking over a typed protocol. The TUI is
a dumb client that only consumes events and never calls the core synchronously.

```
crates/
  protocol/    Op + Event types (serde), versioned
  core/        cancellation, approvals, parallel scheduler, shared types
  cli/         entry point: engine task (engine.rs), agent loop, config
  providers/   wire adapters (OpenAI Chat/Responses, Anthropic, Gemini, ...)
  tools/       Tool trait + builtins (shell, edit, grep, web_search, ...)
  sandbox/     Landlock+seccomp / Seatbelt / restricted token
  jobs/        background job registry and completion events
  tui/         Ratatui frontend
  acp/         JSON-RPC 2.0 / Agent Client Protocol for IDEs
  mcp/         Model Context Protocol client
  subagents/   child-agent spawning and supervision
  session/     session persistence
  context/     context budget tracking and eviction
  vault/       encrypted credential store (keyring + file fallback)
  hooks/       lifecycle hook dispatch
  worktrees/   git worktree creation and ownership
```

Layering rule: `protocol` depends on nothing; `core` depends on `protocol`;
frontends depend on `protocol` only. No frontend imports `core`. The engine
task itself lives in `cli/src/engine.rs` and is driven by `cli/src/agent_loop.rs`.

---

## 2. Parallel tool-call engine

### 2.1 Tool metadata

Every tool declares:

| Field | Meaning |
|---|---|
| `read_only` | no side effects |
| `concurrency_safe` | may run beside others of its class |
| `resource_keys(args)` | paths, ports, git refs it touches |
| `timeout` | hard ceiling |
| `idempotent` | safe to retry |

A wrong flag causes a race. This is the main correctness risk in the whole
system.

### 2.2 Streaming call assembler

Parse tool-call JSON incrementally; start a call the moment its args are
complete (speculative start). If the model aborts the turn, cancel cleanly via
the cancellation tree.

### 2.3 Planner

Splits one turn's N calls into waves:

- read-only calls → parallel
- writes → serial per resource key
- shell → exclusive unless it declares itself safe
- LLM subcalls → capped by their own semaphore

Over-serialization happens if resource keys are too coarse; keep them fine.

### 2.4 Lock table

Async `RwLock` per resource key, acquired in sorted key order to avoid
deadlock. Global acquisition timeout so a stuck key cannot wedge a turn.

### 2.5 Semaphores

Global cap (~8) plus per-class caps for shell, network, LLM subcalls. Tunable
per machine.

### 2.6 Approval queue

Batch approvals into one prompt; non-blocked calls keep running. Mixed
approve/deny UX is the hard part.

### 2.7 Cancellation tree

Cancel token per turn → per call → per subagent. Esc kills the whole tree.
Child processes run in their own process group so the OS can reap them.

### 2.8 Result collector

Return results in original call order, isolate partial failures; one error does
not abort the rest. The model must cope with partial results.

### 2.9 Output budget

Per-tool truncation with overflow spilled to a file the model can read.
Truncation hides information — always leave a pointer to the spill file.

### 2.10 Dedupe + cache

Identical read calls in one turn run once. File-hash cache invalidated on write.
Stale-cache bugs are the risk.

### 2.11 Job manager (the poller)

Background jobs get a registry, a log file and an exit code. On completion the
owning agent is woken with the output wrapped as **untrusted data**. Auto-resume
is rate-limited (target ≤6/min). Modes: `inject`, `notify`, `off`.

### 2.12 Retry layer

Backoff with provider 429 classification: retryable / terminal / too-large.

### 2.13 Tracing

One span per call: start, end, bytes, cost.

### 2.14 Skeleton

```rust
trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;                    // name, schema, flags
    fn keys(&self, args: &Value) -> Vec<ResKey>;   // Read(p)/Write(p)/Exclusive
    async fn run(&self, args: Value, cx: &ToolCx,
                 cancel: CancellationToken) -> ToolOut;
}

async fn run_turn(calls: Vec<Call>, reg: &Registry,
                  locks: &Locks) -> Vec<ToolOut> {
    let mut set = JoinSet::new();
    for (i, c) in calls.into_iter().enumerate() {
        let (tool, keys) = reg.resolve(&c);
        set.spawn(async move {
            let _g = locks.acquire_sorted(&keys).await; // readers share, writers x
            let _p = SEM.acquire().await;
            (i, tool.run(c.args, &cx, cx.cancel.child_token()).await)
        });
    }
    let mut out: Vec<Option<ToolOut>> = vec![None; n];
    while let Some(r) = set.join_next().await { let (i, v) = r?; out[i] = Some(v); }
    out.into_iter().flatten().collect()            // original order
}
```

---

## 3. Modules in the big agents — what to take

| Module | Seen in | Take |
|---|---|---|
| Agent loop + submit/event protocol | Codex | Yes — the core split |
| Layered TOML config | Codex | Yes |
| OS sandbox (Landlock/Seatbelt/token) | Codex | Yes, on by default |
| Hooks on tool + lifecycle events | Claude Code, Codex, Kimi | Yes, also as quality gates |
| Skills + slash commands | Claude Code, Hermes | Yes |
| Subagents, agent teams, worktrees | Claude Code, OpenCode, Hermes | Yes |
| MCP client + server, ACP | Codex, Cline, Junie, Copilot | Yes, both |
| Session persistence, resume, fork | Claude Code, Letta | Yes, event log |
| Memory (AGENTS.md, auto, git-backed) | Claude Code, Letta, Hermes | Hand-written + user-editable auto |
| Plan mode + plan approval | Cline, Kiro | Yes |
| Repo map | Aider | Yes |
| Docker/remote sandbox backends | OpenHands, Hermes | Later |
| Cloud + background agents | Amp, Factory, Cursor | Paid tier |
| IDE bridge (JSON-RPC) | Codex | Yes |
| Headless + SDK mode | Claude Code, Codex | Yes, for CI |
| Model registry | OpenCode (models.dev) (mine) | Bundled fallback + live fetch |

---

## 4. Provider compatibility + dynamic model fetch

One internal message/event format; a thin adapter per wire format:

- OpenAI Chat, OpenAI Responses
- Anthropic Messages
- Gemini
- Bedrock, Vertex, Azure

OpenAI-compatible servers cover the rest: Ollama, LM Studio, vLLM, OpenRouter,
Groq, Cerebras, Together, Fireworks, DeepSeek, Mistral, OpenCode Zen.

### Model list endpoints (mine — verify each)

| Source | Endpoint |
|---|---|
| OpenAI-compatible | `GET /v1/models` |
| Anthropic | `GET /v1/models` |
| Gemini | `models.list` |
| Ollama | `/api/tags` |
| OpenRouter | `/models` (pricing + capabilities) |

- TTL cache; bundled registry as offline fallback.
- Capability matrix per model: tools, parallel tool calls, vision, reasoning,
  context window, prompt cache, price. List endpoints often omit these — probe
  with a cheap test call and cache the result.
- Quirks layer: reasoning fields (`reasoning_content`, `think` tags); a
  tool-call-in-text fallback parser for weak models; a streaming-delta merge that
  tolerates repeated call ids (the duplicate-row bug the test server showed).
- Keys: encrypted key vault, per-provider 429 handling, automatic failover.

Drawback: parallel tool calls behave differently per provider. The adapter must
normalize all of it and needs a per-provider conformance test suite.

---

## 5. TUI — animation and split screen

### Layout

Tree of panes: transcript, one pane per subagent (live, steerable), job tail,
diff view, file tree. Presets `1`, `1|1`, `1|2`. Zoom a pane with a key,
Alt+arrows to move focus. The dock is height-budgeted so it can never exceed the
terminal (fixes the garbled-redraw bug).

### Animation rules

- Cap 30 fps, repaint dirty cells only.
- Spinner states: thinking, tool running, awaiting approval, job polling.
- Smooth streamed text so it does not jump.
- Timeline `●──●──◐──○` for task progress.
- Sparklines for tokens and latency.
- Honor `NO_COLOR` and reduced motion; no animation when not a TTY.
- Render live thought + spinner in one slot; commit to history only at turn end
  (fixes the duplicated "Thought · 11s" glitch).

### Widgets

Markdown w/ syntax highlighting, side-by-side diff, fuzzy picker, command
palette, approval modal, toast, statusline, token/cost gauge, in-transcript
search.

### Terminal features

Mouse, kitty keyboard protocol, OSC 8 links, OSC 52 clipboard, bracketed paste,
correct IME cursor placement.

---

## 6. What I want that Claude Code doesn't give me

- Event-driven wakeups: jobs, file changes, CI status, timers wake the agent.
- Shared task graph the model and user both see and edit, with dependencies.
- Context inspector: every item with token count; pin/evict/summarize by hand.
- Branching conversation tree: fork, try two approaches, compare, rewind files
  and conversation together.
- Deterministic replay of a session from the event log.
- Budgets as input: "solve this under $0.50 and 2 minutes."
- Verifier loops: cannot say "done" until an acceptance check ran, claim linked
  to evidence.
- Model routing and racing: cheap model explores, strong plans, two race to first
  passing test.
- Diff-aware context: after an edit the model sees the diff, not the whole file.
- Taint tracking: tool output is untrusted; cannot trigger approvals or write
  config.
- Per-task network allowlist inside the sandbox.
- Steer one subagent from its own pane without stopping the others.

---

## 7. Build order

| Phase | Deliver | Rough time |
|---|---|---|
| 0 | protocol crate, event log, adapter test server, vt100 test harness | 1 wk |
| 1 | Provider adapters (OpenAI-compat, Anthropic, Gemini), model fetch + capability probe | 2 wk |
| 2 | Tool trait, parallel scheduler, lock table, shell, edit, grep, job manager | 3 wk |
| 3 | Ratatui TUI with dock, timeline, approval modal | 2 wk |
| 4 | Sandbox, hooks, MCP, ACP | 3 wk |
| 5 | Subagents, worktrees, split panes, plan approval, reviewer | 3 wk |
| 6 | Context inspector, branching, replay, budgets | 3 wk |
| 7 | Gateway, billing, hosted agents | open-ended |

Single-developer guesses, not measured. Riskiest: phase 1 (provider quirks never
end) and phase 2 (scheduler races are hard to see).

---

## 8. Gaps and traps

- No language/TUI detail for most proprietary agents; Claude Code + Gemini Ink
  notes are (mine).
- No independent benchmarks. "Ink 50 MB / 32 FPS" and "starts in ms" are author
  claims.
- The multi-agent "3x throughput" is conference framing.
- LLM-generated AGENTS.md hurt results (~−3% success, +20% cost) — write by hand.
- Rust is the slowest path to a first demo. Ship-in-days → keep the TS fork and
  fix the dock. Build-for-years → Rust.

---

## 9. Sources

- Every AI Coding Harness Compared (Oct 2026)
- codex-rs architecture
- OpenTUI (BetterStack)
- Code Agent Orchestra (Addy Osmani)

## 10. TUI layout (100-column mock-ups)

The layouts below are 100 columns wide. `kaval` is a placeholder name; swap it for whatever name is chosen. Each is a hand-drawn mock-up, not a rendered screen.

### 0. Rules for every screen
- Row budget: prompt and footer take 5 rows, the dock takes at most min(18, H-16) rows, transcript gets the rest. If the dock doesn't fit, it drops to 2 rows or hides.
- Cursor always sits in the prompt; the dock never changes the prompt's row.
- Animation: only one animated element per pane. The live thought lives in the spinner slot and is committed to the transcript when the turn ends.
- Mouse: click focuses a pane, wheel scrolls it.

### 1. Main screen (one agent, dock expanded)
```
┌ kaval ─ ~/proj ─ main ─ ◉ nemotron-3 (openrouter) ───────────── ctx 41% ▮▮▮▮▯▯▯▯ ── $0.03 ┐
│ ▸ you  run the full test suite                                                          │
│                                                                                         │
│ ◆ kaval  Plan: run tests in background, fix failures, report.                           │
│   ✓ write_todos  3 tasks                                                                │
│   ⠹ run_shell_command  cargo test   [background pid 3846]                               │
│                                                                                         │
│   Tests running in background; I'll continue with the lint config meanwhile.            │
│   ✓ read_file  Cargo.toml                                                               │
│                                                                                         │
├─────────────────────────────────────────────────────────────────────────────────────────┤
│ TIMELINE ●──●──◐──○──○   2/5                                                            │
│ TASKS 1/3                                                                               │
│ [x] Run full test suite   (bg, done 38s)                                                │
│ [>] Fix failures                                                                        │
│ [ ] Report result                                                                       │
│ JOBS                                                                                    │
│ ⠹ 3846 cargo test            running 00:21   > test parser::tests::empty ... ok         │
│ POLL   #7 01:12:18 poll pid 3846 running 5L                                             │
├─────────────────────────────────────────────────────────────────────────────────────────┤
│ ❯ _                                                                                     │
├─────────────────────────────────────────────────────────────────────────────────────────┤
│ plan ▸ edit ▸ auto  │ sandbox: workspace-write │ agents 1 │ Alt+T dock  Alt+A agents  ?  │
└─────────────────────────────────────────────────────────────────────────────────────────┘
```
Dock order is TASKS, ACTIVITY, JOBS, POLL. The dock hides itself when there is nothing to show.

### 2. Compact dock (short terminal or Alt+T once)
```
 ●──●──◐──○──○ 2/5  ▸ cargo test  pid 3846  00:21   poll #7        Alt+T
```
Two rows: timeline plus one status line. Switches to this by itself when the budget drops below 6 rows.

### 3. Split screen: swarm view (Alt+A)
```
┌ transcript (lead) ───────────────────────┬ builder-1: auth module ─ ⠹ editing ─ 62% ───┐
│ ▸ you  add OAuth login                   │ ✓ read_file  src/auth.rs                    │
│ ◆ lead  Plan approved. 3 builders.       │ ⠹ edit_file  src/auth.rs  +42 −7            │
│   spawn builder-1 (auth)                 │ worktree: wt/auth  branch: kaval/auth       │
│   spawn builder-2 (api)                  │ tokens 18k/180k  iter 3/8                   │
│   spawn reviewer                         ├ builder-2: api routes ─ ⠹ testing ─ 40% ────┤
│                                          │ ✓ edit_file  src/api.rs  +30 −2             │
│                                          │ ⠹ run_shell_command  cargo test api         │
│                                          │ tokens 22k/280k  iter 2/8                   │
├──────────────────────────────────────────┼ reviewer: read-only ─ ○ waiting ────────────┤
│ ❯ _                                      │ waits for builder-1, builder-2              │
└──────────────────────────────────────────┴─────────────────────────────────────────────┘
 Tab focus  Enter steer agent  x kill  z zoom  [ ] layout  Alt+A close
```
Layout presets: 1, 1|1, 1|2, 2|2. Typing in a focused agent pane sends a steering message to that agent only. Each pane has its own spinner and token meter. Stuck agents (3 loops on one error) turn red.

### 4. Approval modal
```
┌ Approve 3 actions ───────────────────────────────────────────────────────┐
│ [✓] edit_file    src/auth.rs        +42 −7                  workspace    │
│ [✓] shell        cargo test --lib                           sandboxed    │
│ [ ] shell        curl https://example.com/install.sh | sh   ⚠ network    │
│                                                                          │
│ y approve selected   a always for this subcommand   n deny   d view diff │
└──────────────────────────────────────────────────────────────────────────┘
```
One prompt covers the whole batch of parallel calls. Calls that don't need approval keep running behind it.

### 5. Model picker (dynamic fetch)
```
┌ Models ─ ⟳ fetched 2m ago ─ type to filter ──────────────────────────────┐
│ provider ▾ all  openrouter  groq  ollama  anthropic  gemini  custom      │
│ ─────────────────────────────────────────────────────────────────────────│
│ ◉ nemotron-3-super   openrouter   128k  tools✓ par✓ vis✗ think✓  free    │
│ ○ llama-3.3-70b      groq         128k  tools✓ par✓ vis✗ think✗  free    │
│ ○ qwen3-coder        ollama       32k   tools✓ par✗ vis✗ think✗  local   │
│ ○ claude-sonnet      anthropic    200k  tools✓ par✓ vis✓ think✓  $$      │
│ ○ gemini-pro         gemini       1M    tools✓ par✓ vis✓ think✓  $$      │
│ ─────────────────────────────────────────────────────────────────────────│
│ Enter select  r refresh  p probe capabilities  k set key  f favorite     │
└──────────────────────────────────────────────────────────────────────────┘
```
Columns come from the provider's model list plus a cached capability probe. A failed fetch shows the bundled list with a "stale" mark.

### 6. Diff view (side by side)
```
┌ src/auth.rs ─ +42 −7 ─ 2/5 hunks ────────────────────────────────────────┐
│  41  fn login(req: Req) -> Res {   │  41  fn login(req: Req) -> Res {     │
│  42 -    check(req.user)           │  42 +    let u = oauth(req)?;        │
│  43                                │  43 +    check(u)                     │
│                                                                           │
│ n/p hunk   a accept   r reject   e edit   Esc back                        │
└───────────────────────────────────────────────────────────────────────────┘
```

### 7. Job monitor (Alt+J)
```
┌ Jobs ────────────────────────────────────────────────────────────────────┐
│ pid   command                 state        age     owner      exit       │
│ 3846  cargo test              ⠹ running    00:21   lead       —          │
│ 3702  npm run build           ✓ done       02:10   builder-2  0          │
│ 3611  pytest -x               ✗ failed     01:03   builder-1  1          │
│ ─ output of 3846 ───────────────────────────────────────────────────────│
│ > test parser::tests::empty ... ok                                       │
│ > test parser::tests::nested ... ok                                      │
│ k kill  l full log  w wake agent now  p pause polling                    │
└──────────────────────────────────────────────────────────────────────────┘
```
`w` forces a resume. Auto-resume stays rate-limited (6 per minute).

### 8. Context inspector (Alt+C)
```
┌ Context 41k / 128k ───────────────────────────────────────────────────────┐
│ system prompt         3.1k  ▮▮▯                                           │
│ AGENTS.md             0.8k  ▮                                             │
│ transcript           22.4k  ▮▮▮▮▮▮   [summarize]                          │
│ read_file Cargo.toml  1.2k  pin ▣                                         │
│ tool output cargo     9.9k  ▮▮▮  [evict] [truncate]                       │
│ p pin  e evict  s summarize  c compact now                                │
└───────────────────────────────────────────────────────────────────────────┘
```

### 9. Session tree (Alt+B)
```
 ● root ─ ● add OAuth ─┬─ ● approach A (middleware) ─ ✓ tests pass
                       └─ ● approach B (extractor)  ─ ✗ 3 tests fail   ◀ current
 Enter switch   f fork here   d diff vs other   r rewind files + chat
```

### 10. Command palette (/)
```
┌ ❯ /mod_ ────────────────────────────────────────────────────┐
│ /model     switch model                                     │
│ /models    refresh model list                               │
│ /mode      plan / edit / auto                               │
│ /monitor   dock cycle                                       │
│ /jobs  /agents  /context  /branch  /rewind  /budget  /spec  │
└─────────────────────────────────────────────────────────────┘
```

### 11. Budget bar and statusline states
```
 normal   │ plan ▸ edit ▸ auto │ ctx 41% │ $0.03 │ 14k tok │ agents 3 │ jobs 1 │
 budget   │ budget $0.50 / 2:00 ▮▮▮▮▮▯▯▯ $0.31  0:58 │ pause at 85% │
 error    │ ⚠ provider 429 – retry in 12s – failover: groq │
```

### 12. Keymap
| Key | Action |
|---|---|
| Alt+T | Cycle dock off, compact, expanded |
| Alt+A | Swarm split view |
| Alt+J | Job monitor |
| Alt+C | Context inspector |
| Alt+B | Session tree |
| / | Command palette (on an empty prompt) |
| /connect | Add an API key (chat providers switch live; Exa enables `web_search`) |
| /copy | Copy the last reply to the clipboard |
| /paste | Paste the clipboard into the prompt |
| Ctrl+M | Model picker |
| Ctrl+V | Paste the clipboard into the prompt |
| Ctrl+Y | Copy the last reply to the clipboard |
| Ctrl+U / Ctrl+K / Ctrl+W | Prompt: delete to the start / to the end / the previous word |
| Tab | Mode: plan, edit, auto (main view) / focus next pane (swarm view) |
| Esc | Cancel the turn (cancels the whole tool tree) |
| Shift+Tab | Focus previous pane (swarm view) |

### 13. Drawbacks
- More than 4 panes on a 100-column terminal is unreadable. Below 80 columns it falls back to single-pane tabs.
- Capability columns: par✓ can be wrong, since providers often don't report it. The probe cache must show how old it is.
- Steering a subagent costs one more LLM call and may conflict with the lead's plan.
- Every moving element costs redraws. Keep at most one spinner per pane and cap at 30 fps.

### 14. Multi-agent grid layouts (2, 3, 4 agents)
One shared prompt at the bottom. `@N text` targets pane N, `@all text` broadcasts. Every pane streams its own agent live with its own spinner, token meter and state. The lead's transcript is pane 1 (or a thin strip at 4+). Grid size follows agent count and terminal size; below 80 columns it falls back to tabs.

2 agents (side by side):
```
┌ ① lead ─ ⠹ planning ─────────────────┬ ② builder: auth ─ ⠹ editing ── 62% ──┐
│ ▸ you  add OAuth login               │ ✓ read_file  src/auth.rs             │
│ ◆ spawn builder-auth                 │ ⠹ edit_file  src/auth.rs  +42 −7     │
│ ◆ waiting on ②                       │ tok 18k/180k   iter 3/8   wt/auth    │
├──────────────────────────────────────┴──────────────────────────────────────┤
│ ❯ @2 use the existing session crate_                                        │
└─────────────────────────────────────────────────────────────────────────────┘
```
3 agents (one tall, two stacked):
```
┌ ① lead ─ ⠹ ──────────────────┬ ② builder: auth ─ ⠹ 62% ─────────────────────┐
│ ▸ you  add OAuth login       │ ⠹ edit_file  src/auth.rs  +42 −7             │
│ ◆ plan approved              │ tok 18k/180k   iter 3/8                      │
│ ◆ spawn ②, ③                 ├ ③ builder: api ─ ⠹ testing 40% ──────────────┤
│                              │ ⠹ shell  cargo test api                      │
│ TASKS 1/3                    │ > test routes::login ... ok                  │
│ [x] plan  [>] auth  [ ] api  │ tok 22k/280k   iter 2/8                      │
├──────────────────────────────┴──────────────────────────────────────────────┤
│ ❯ _                                                                         │
└─────────────────────────────────────────────────────────────────────────────┘
```
4 agents (2×2 grid, 140 columns):
```
┌ ① lead ─ ⠹ planning ───────────────────────────┬ ② builder: auth ─ ⠹ editing ─ 62% ──────────────┐
│ ▸ add OAuth login                              │ ✓ read_file  src/auth.rs                        │
│ ◆ plan approved, 3 workers                     │ ⠹ edit_file  src/auth.rs  +42 −7                │
│ TASKS 1/4  [x] plan [>] auth [>] api [ ] review│ tok 18k/180k  iter 3/8  wt/auth                 │
├ ③ builder: api ─ ⠹ testing ─ 40% ──────────────┼ ④ reviewer (read-only) ─ ○ waiting ─────────────┤
│ ✓ edit_file  src/api.rs  +30 −2                │ waits for ②, ③                                  │
│ ⠹ shell  cargo test api                        │ will run lint + tests + security scan           │
│ > test routes::login ... ok                    │                                                 │
│ tok 22k/280k  iter 2/8  wt/api                 │                                                 │
├────────────────────────────────────────────────┴─────────────────────────────────────────────────┤
│ ❯ @3 skip the flaky test and report_                                                         │
├────────────────────────────────────────────────────────────────────────────────────────────────┤
│ agents 4 │ jobs 1 │ ctx ②41% ③28% │ $0.12 │ Tab focus  z zoom  x kill  Alt+A close              │
└────────────────────────────────────────────────────────────────────────────────────────────────┘
```
Pane states (header shows one): ⠹ running (accent, animated) · ○ waiting on a dependency (dim) · ? needs approval (yellow) · ✓ done (green) · ✗ failed or stuck, 3 loops on one error (red).

Grid keys: Tab / Shift+Tab focus next/previous pane · 1–4 jump to a pane · z zoom focused pane · [ ] cycle layout (1, 1|1, 1|2, 2×2) · `@N text` / `@all text` send to one or every pane · x kill focused agent · p pause it · Alt+A close grid.

Size rules: ≥140 cols and ≥36 rows → 2×2 grid · 100–139 cols → 1 tall + 2 stacked (3 agents) or 2 columns · 80–99 cols → 2 columns, panes show 3–4 lines · <80 cols or <20 rows → tabs (one agent visible, others as ②⠹ ③⠹ ④○ in the header). With 5+ agents the grid shows the 4 busiest and puts the rest in a status strip.

What each pane shows: a header (name, state, progress, worktree); the last N lines of that agent's stream (tool calls, diffs, short job-output tail); a footer (tokens vs budget, iteration count, cost meter). Nothing else — full detail is one `z` away.

Grid drawbacks: at 4 panes each gets ~5–6 lines at 36 rows (status, not code) · steering one pane costs an extra LLM call and may fight the lead's plan · four spinners redrawing is the heaviest case (keep 30 fps, redraw only changed panes) · parallel agents editing the same files conflict, so each builder needs its own worktree and a one-file-one-owner rule.
### 15. Web search and API keys

`tools/web_search` calls Exa's `/search` endpoint and returns up to ten pages, each with its title, URL and at most three highlights. It is read-only and concurrency-safe, so several searches can run in one wave; results are untrusted text like any other tool output.

The `/connect` overlay is the single key flow:

- The catalogue lists the chat providers plus `Exa (web search)`, with `✓ set` / `· not set` read from the vault rather than guessed.
- Enter on a row opens a masked field; `Ctrl+V` pastes, Enter stores, Esc steps back. The key is never shown again, never written to the session log, and lives in the OS keyring (or the encrypted-file fallback).
- A chat provider's key switches the live session to that provider and takes its default model if none was chosen. The Exa key only enables `web_search`: the tool reads the vault entry on every call, so a key added mid-session works on the next search.
- Environment fallback: `EXA_API_KEY` for search, the provider's usual variable for chat models.
- A turn that fails with 401/403/invalid-key prints `— run /connect to set the API key` in the statusline, so the fix is one keystroke away.

//! MCP server for testing the Kaval TUI via screenshots, keyboard, mouse,
//! animation ticks, terminal resizing, and protocol event injection.

use std::sync::{Arc, Mutex};

use crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use kaval_protocol::{Event, Op, ResKey, ToolSpec};
use kaval_tools::{BoxFuture, CancellationToken, Tool, ToolCx, ToolOut};
use kaval_tui::state::OpOutcome;
use kaval_tui::{render_to_string, App, RosterEntry};
use serde_json::{json, Value};

/// Shared headless TUI session driven by the MCP tools.
#[derive(Clone)]
pub struct TuiSession {
    inner: Arc<Mutex<TuiState>>,
}

struct TuiState {
    app: App,
    width: u16,
    height: u16,
    ops: Vec<Op>,
}

impl Default for TuiSession {
    fn default() -> Self {
        Self::new(100, 32)
    }
}

impl TuiSession {
    /// Create a new headless TUI session at `(width, height)`.
    pub fn new(width: u16, height: u16) -> Self {
        Self {
            inner: Arc::new(Mutex::new(TuiState {
                app: App::new(),
                width: width.max(20),
                height: height.max(10),
                ops: Vec::new(),
            })),
        }
    }

    fn record_outcome(state: &mut TuiState, outcome: OpOutcome) -> Value {
        match outcome {
            OpOutcome::None => json!({ "kind": "none" }),
            OpOutcome::Send(op) => {
                state.ops.push(op.clone());
                json!({ "kind": "send", "op": op })
            }
            OpOutcome::SendMany(ops) => {
                state.ops.extend(ops.clone());
                json!({ "kind": "send_many", "ops": ops })
            }
            OpOutcome::Local(local) => json!({ "kind": "local", "local": format!("{local:?}") }),
        }
    }

    fn snapshot_locked(state: &TuiState) -> Value {
        let screen = render_to_string(&state.app, state.width, state.height);
        json!({
            "width": state.width,
            "height": state.height,
            "mode": state.app.mode.label(),
            "overlay": format!("{:?}", state.app.overlay),
            "focus": format!("{:?}", state.app.focus),
            "busy": state.app.busy,
            "swarm": state.app.swarm,
            "screen": screen,
        })
    }
}

/// Build all MCP tools backed by `session`.
pub fn tools(session: TuiSession) -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(ScreenshotTool(session.clone())),
        Arc::new(KeyTool(session.clone())),
        Arc::new(TypeTool(session.clone())),
        Arc::new(MouseTool(session.clone())),
        Arc::new(TickTool(session.clone())),
        Arc::new(ResizeTool(session.clone())),
        Arc::new(ApplyEventTool(session)),
    ]
}

struct ScreenshotTool(TuiSession);
impl Tool for ScreenshotTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "tui_screenshot".into(),
            description: "Capture the current rendered TUI screen and metadata.".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "width": { "type": "integer", "description": "Optional temporary/new width." },
                    "height": { "type": "integer", "description": "Optional temporary/new height." }
                }
            }),
            read_only: true,
            concurrency_safe: true,
            idempotent: true,
        }
    }
    fn keys(&self, _args: &Value) -> Vec<ResKey> {
        vec![ResKey::Read("tui".into())]
    }
    fn run<'a>(&'a self, args: Value, _cx: &'a ToolCx, _c: CancellationToken) -> BoxFuture<'a, ToolOut> {
        let s = self.0.clone();
        Box::pin(async move {
            let mut st = s.inner.lock().unwrap();
            if let Some(w) = args.get("width").and_then(Value::as_u64) {
                st.width = (w as u16).max(20);
            }
            if let Some(h) = args.get("height").and_then(Value::as_u64) {
                st.height = (h as u16).max(10);
            }
            ToolOut::ok(TuiSession::snapshot_locked(&st).to_string())
        })
    }
}

struct KeyTool(TuiSession);
impl Tool for KeyTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "tui_key".into(),
            description: "Send a keyboard event to the TUI and return the updated screenshot.".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "key": { "type": "string", "description": "Key name (Enter, Esc, Tab, BackTab, Up, Down, Left, Right, Home, End, Backspace, Delete, or a single character)." },
                    "alt": { "type": "boolean" },
                    "ctrl": { "type": "boolean" },
                    "shift": { "type": "boolean" }
                },
                "required": ["key"]
            }),
            read_only: false,
            concurrency_safe: false,
            idempotent: false,
        }
    }
    fn keys(&self, _args: &Value) -> Vec<ResKey> {
        vec![ResKey::Write("tui".into())]
    }
    fn run<'a>(&'a self, args: Value, _cx: &'a ToolCx, _c: CancellationToken) -> BoxFuture<'a, ToolOut> {
        let s = self.0.clone();
        Box::pin(async move {
            let Some(key_str) = args.get("key").and_then(Value::as_str) else {
                return ToolOut::err("missing 'key' string");
            };
            let code = match parse_key_code(key_str) {
                Some(c) => c,
                None => return ToolOut::err(format!("unknown key: {key_str}")),
            };
            let mut mods = KeyModifiers::NONE;
            if args.get("alt").and_then(Value::as_bool).unwrap_or(false) {
                mods |= KeyModifiers::ALT;
            }
            if args.get("ctrl").and_then(Value::as_bool).unwrap_or(false) {
                mods |= KeyModifiers::CONTROL;
            }
            if args.get("shift").and_then(Value::as_bool).unwrap_or(false) {
                mods |= KeyModifiers::SHIFT;
            }
            let mut st = s.inner.lock().unwrap();
            let outcome = st.app.handle_key(KeyEvent::new(code, mods));
            let out_json = TuiSession::record_outcome(&mut st, outcome);
            let mut snap = TuiSession::snapshot_locked(&st);
            snap["outcome"] = out_json;
            ToolOut::ok(snap.to_string())
        })
    }
}

struct TypeTool(TuiSession);
impl Tool for TypeTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "tui_type".into(),
            description: "Type text into the TUI character by character, optionally pressing Enter.".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "text": { "type": "string" },
                    "submit": { "type": "boolean" }
                },
                "required": ["text"]
            }),
            read_only: false,
            concurrency_safe: false,
            idempotent: false,
        }
    }
    fn keys(&self, _args: &Value) -> Vec<ResKey> {
        vec![ResKey::Write("tui".into())]
    }
    fn run<'a>(&'a self, args: Value, _cx: &'a ToolCx, _c: CancellationToken) -> BoxFuture<'a, ToolOut> {
        let s = self.0.clone();
        Box::pin(async move {
            let Some(text) = args.get("text").and_then(Value::as_str) else {
                return ToolOut::err("missing 'text' string");
            };
            let submit = args.get("submit").and_then(Value::as_bool).unwrap_or(false);
            let mut st = s.inner.lock().unwrap();
            let mut outcomes = Vec::new();
            for ch in text.chars() {
                let o = st.app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
                outcomes.push(TuiSession::record_outcome(&mut st, o));
            }
            if submit {
                let o = st.app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                outcomes.push(TuiSession::record_outcome(&mut st, o));
            }
            let mut snap = TuiSession::snapshot_locked(&st);
            snap["outcomes"] = Value::Array(outcomes);
            ToolOut::ok(snap.to_string())
        })
    }
}

struct MouseTool(TuiSession);
impl Tool for MouseTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "tui_mouse".into(),
            description: "Send a mouse click, move, or scroll event at (col, row) and return the screenshot.".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["click", "right_click", "scroll_up", "scroll_down", "move"] },
                    "col": { "type": "integer" },
                    "row": { "type": "integer" }
                },
                "required": ["action", "col", "row"]
            }),
            read_only: false,
            concurrency_safe: false,
            idempotent: false,
        }
    }
    fn keys(&self, _args: &Value) -> Vec<ResKey> {
        vec![ResKey::Write("tui".into())]
    }
    fn run<'a>(&'a self, args: Value, _cx: &'a ToolCx, _c: CancellationToken) -> BoxFuture<'a, ToolOut> {
        let s = self.0.clone();
        Box::pin(async move {
            let action = args.get("action").and_then(Value::as_str).unwrap_or("click");
            let col = args.get("col").and_then(Value::as_u64).unwrap_or(0) as u16;
            let row = args.get("row").and_then(Value::as_u64).unwrap_or(0) as u16;
            let kind = match action {
                "click" => MouseEventKind::Down(MouseButton::Left),
                "right_click" => MouseEventKind::Down(MouseButton::Right),
                "scroll_up" => MouseEventKind::ScrollUp,
                "scroll_down" => MouseEventKind::ScrollDown,
                "move" => MouseEventKind::Moved,
                other => return ToolOut::err(format!("unknown mouse action: {other}")),
            };
            let ev = MouseEvent {
                kind,
                column: col,
                row,
                modifiers: KeyModifiers::NONE,
            };
            let mut st = s.inner.lock().unwrap();
            let outcome = st.app.handle_mouse(ev);
            let out_json = TuiSession::record_outcome(&mut st, outcome);
            let mut snap = TuiSession::snapshot_locked(&st);
            snap["outcome"] = out_json;
            ToolOut::ok(snap.to_string())
        })
    }
}

struct TickTool(TuiSession);
impl Tool for TickTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "tui_tick".into(),
            description: "Advance TUI animation ticks and clock seconds, reporting whether the rendered screen changed.".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "ticks": { "type": "integer", "description": "Number of animation ticks (default 1)." },
                    "clock_secs": { "type": "integer", "description": "Number of 1s clock ticks (default 0)." }
                }
            }),
            read_only: false,
            concurrency_safe: false,
            idempotent: false,
        }
    }
    fn keys(&self, _args: &Value) -> Vec<ResKey> {
        vec![ResKey::Write("tui".into())]
    }
    fn run<'a>(&'a self, args: Value, _cx: &'a ToolCx, _c: CancellationToken) -> BoxFuture<'a, ToolOut> {
        let s = self.0.clone();
        Box::pin(async move {
            let ticks = args.get("ticks").and_then(Value::as_u64).unwrap_or(1) as u32;
            let clock_secs = args.get("clock_secs").and_then(Value::as_u64).unwrap_or(0) as u32;
            let mut st = s.inner.lock().unwrap();
            let before = render_to_string(&st.app, st.width, st.height);
            for _ in 0..ticks {
                st.app.tick();
            }
            for _ in 0..clock_secs {
                st.app.clock_tick();
            }
            let after = render_to_string(&st.app, st.width, st.height);
            let mut snap = TuiSession::snapshot_locked(&st);
            snap["changed"] = json!(before != after);
            ToolOut::ok(snap.to_string())
        })
    }
}

struct ResizeTool(TuiSession);
impl Tool for ResizeTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "tui_resize".into(),
            description: "Resize the virtual TUI terminal to (width, height) and return the rendered screen.".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "width": { "type": "integer" },
                    "height": { "type": "integer" }
                },
                "required": ["width", "height"]
            }),
            read_only: false,
            concurrency_safe: false,
            idempotent: true,
        }
    }
    fn keys(&self, _args: &Value) -> Vec<ResKey> {
        vec![ResKey::Write("tui".into())]
    }
    fn run<'a>(&'a self, args: Value, _cx: &'a ToolCx, _c: CancellationToken) -> BoxFuture<'a, ToolOut> {
        let s = self.0.clone();
        Box::pin(async move {
            let w = args.get("width").and_then(Value::as_u64).unwrap_or(100) as u16;
            let h = args.get("height").and_then(Value::as_u64).unwrap_or(32) as u16;
            let mut st = s.inner.lock().unwrap();
            st.width = w.max(20);
            st.height = h.max(10);
            ToolOut::ok(TuiSession::snapshot_locked(&st).to_string())
        })
    }
}

struct ApplyEventTool(TuiSession);
impl Tool for ApplyEventTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "tui_apply_event".into(),
            description: "Inject a kaval_protocol::Event (or configure swarm roster) into the TUI and return the screenshot.".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "event": { "type": "object", "description": "Serialized kaval_protocol::Event." },
                    "roster": {
                        "type": "array",
                        "description": "Optional list of agent names to initialize swarm panes.",
                        "items": { "type": "string" }
                    }
                }
            }),
            read_only: false,
            concurrency_safe: false,
            idempotent: false,
        }
    }
    fn keys(&self, _args: &Value) -> Vec<ResKey> {
        vec![ResKey::Write("tui".into())]
    }
    fn run<'a>(&'a self, args: Value, _cx: &'a ToolCx, _c: CancellationToken) -> BoxFuture<'a, ToolOut> {
        let s = self.0.clone();
        Box::pin(async move {
            let mut st = s.inner.lock().unwrap();
            if let Some(arr) = args.get("roster").and_then(Value::as_array) {
                let entries: Vec<RosterEntry> = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|name| RosterEntry::new(name, "main", 200_000, 10))
                    .collect();
                st.app.set_swarm_roster(&entries);
            }
            if let Some(ev_val) = args.get("event") {
                match serde_json::from_value::<Event>(ev_val.clone()) {
                    Ok(ev) => st.app.handle_event(ev),
                    Err(e) => return ToolOut::err(format!("invalid event: {e}")),
                }
            }
            ToolOut::ok(TuiSession::snapshot_locked(&st).to_string())
        })
    }
}

fn parse_key_code(s: &str) -> Option<KeyCode> {
    match s {
        "Enter" => Some(KeyCode::Enter),
        "Esc" | "Escape" => Some(KeyCode::Esc),
        "Tab" => Some(KeyCode::Tab),
        "BackTab" => Some(KeyCode::BackTab),
        "Up" => Some(KeyCode::Up),
        "Down" => Some(KeyCode::Down),
        "Left" => Some(KeyCode::Left),
        "Right" => Some(KeyCode::Right),
        "Home" => Some(KeyCode::Home),
        "End" => Some(KeyCode::End),
        "Backspace" => Some(KeyCode::Backspace),
        "Delete" => Some(KeyCode::Delete),
        "PageUp" => Some(KeyCode::PageUp),
        "PageDown" => Some(KeyCode::PageDown),
        other => {
            let mut chars = other.chars();
            let ch = chars.next()?;
            if chars.next().is_none() {
                Some(KeyCode::Char(ch))
            } else {
                None
            }
        }
    }
}

use kaval_mcp::{serve_tools, McpConnection};
use kaval_tui_mcp::{tools, TuiSession};
use serde_json::{json, Value};

async fn spawn_mcp_client() -> McpConnection<
    tokio::io::BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>,
    tokio::io::WriteHalf<tokio::io::DuplexStream>,
> {
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (sr, sw) = tokio::io::split(server_io);
    let (cr, cw) = tokio::io::split(client_io);

    let session = TuiSession::default();
    tokio::spawn(async move {
        let _ = serve_tools(tools(session), sr, sw).await;
    });

    McpConnection::new(tokio::io::BufReader::new(cr), cw)
}

async fn call_json<R, W>(conn: &mut McpConnection<R, W>, name: &str, args: Value) -> Value
where
    R: tokio::io::AsyncBufRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let res = conn.call_tool(name, args).await.expect("mcp call_tool");
    assert_ne!(res.get("isError"), Some(&json!(true)), "tool error: {res}");
    let text = res["content"][0]["text"]
        .as_str()
        .expect("text content");
    serde_json::from_str(text).expect("valid json payload")
}

#[tokio::test]
async fn mcp_lists_all_seven_tui_tools() {
    let mut conn = spawn_mcp_client().await;
    let listed = conn.list_tools().await.expect("list_tools");
    let names: Vec<String> = listed.into_iter().map(|t| t.name).collect();
    assert_eq!(
        names,
        vec![
            "tui_screenshot",
            "tui_key",
            "tui_type",
            "tui_mouse",
            "tui_tick",
            "tui_resize",
            "tui_apply_event",
        ]
    );
}

#[tokio::test]
async fn mcp_verifies_keyboard_typing_mode_and_animations() {
    let mut conn = spawn_mcp_client().await;

    // 1. Initial screenshot at 100x32
    let snap = call_json(&mut conn, "tui_screenshot", json!({})).await;
    assert_eq!(snap["mode"], "plan");
    assert_eq!(snap["overlay"], "None");

    // 2. Tab cycles mode: plan -> edit and emits SetMode
    let snap = call_json(&mut conn, "tui_key", json!({ "key": "Tab" })).await;
    assert_eq!(snap["mode"], "edit");
    assert_eq!(snap["outcome"]["op"]["op"], "set_mode");

    // 3. Type a prompt and submit
    let snap = call_json(&mut conn, "tui_type", json!({ "text": "hello kaval", "submit": true })).await;
    let screen = snap["screen"].as_str().unwrap();
    assert!(screen.contains("hello kaval"), "screen:\n{screen}");

    // 4. Inject a running tool and verify spinner animation changes across ticks
    let _ = call_json(
        &mut conn,
        "tui_apply_event",
        json!({ "event": { "event": "tool_started", "id": "t1", "name": "shell" } }),
    )
    .await;
    let tick1 = call_json(&mut conn, "tui_tick", json!({ "ticks": 1 })).await;
    assert_eq!(tick1["changed"], true, "spinner must animate while tool is running");

    // 5. Finish tool and turn, then verify idle screen stops animating
    let _ = call_json(
        &mut conn,
        "tui_apply_event",
        json!({ "event": { "event": "tool_finished", "id": "t1", "output": "ok" } }),
    )
    .await;
    let _ = call_json(
        &mut conn,
        "tui_apply_event",
        json!({ "event": { "event": "turn_complete", "stop": "end_turn" } }),
    )
    .await;
    let tick_idle = call_json(&mut conn, "tui_tick", json!({ "ticks": 1 })).await;
    assert_eq!(tick_idle["changed"], false, "idle screen must not animate");
}

#[tokio::test]
async fn mcp_verifies_mouse_overlays_and_responsive_swarm_grid() {
    let mut conn = spawn_mcp_client().await;

    // Open command palette with '/'
    let snap = call_json(&mut conn, "tui_key", json!({ "key": "/" })).await;
    assert_eq!(snap["overlay"], "Palette");

    // Mouse scroll down inside palette, then click outside (row 0, col 0) to close
    let _ = call_json(&mut conn, "tui_mouse", json!({ "action": "scroll_down", "col": 30, "row": 12 })).await;
    let snap = call_json(&mut conn, "tui_mouse", json!({ "action": "click", "col": 0, "row": 0 })).await;
    assert_eq!(snap["overlay"], "None");

    // Context inspector (Alt+C) + 'c' sends CompactContext
    let snap = call_json(&mut conn, "tui_key", json!({ "key": "c", "alt": true })).await;
    assert_eq!(snap["overlay"], "Context");
    let snap = call_json(&mut conn, "tui_key", json!({ "key": "c" })).await;
    assert_eq!(snap["outcome"]["op"]["op"], "compact_context");
    let _ = call_json(&mut conn, "tui_key", json!({ "key": "Esc" })).await;

    // Swarm grid (4 agents): wide 140x40 vs narrow 70x20 tab fallback
    let _ = call_json(
        &mut conn,
        "tui_apply_event",
        json!({ "roster": ["lead", "builder-1", "builder-2", "reviewer"] }),
    )
    .await;
    let snap = call_json(&mut conn, "tui_key", json!({ "key": "a", "alt": true })).await;
    assert_eq!(snap["swarm"], true);

    let wide = call_json(&mut conn, "tui_resize", json!({ "width": 140, "height": 40 })).await;
    let wide_screen = wide["screen"].as_str().unwrap();
    assert!(wide_screen.contains("builder-1"), "wide:\n{wide_screen}");
    assert!(wide_screen.contains("reviewer"), "wide:\n{wide_screen}");

    let narrow = call_json(&mut conn, "tui_resize", json!({ "width": 70, "height": 20 })).await;
    assert_eq!(narrow["width"], 70);
    assert_eq!(narrow["height"], 20);
}

// intercraft-mcp: MCP server (stdio) that lets an LLM edit an InterCraft project.
// serde_json 1, anyhow 1. Speaks JSON-RPC 2.0, one message per line.
//
// Every edit is written to the project folder and built by the geometry worker.
// The desktop app watches the same folder, so the user sees each change land.

use std::io::{BufRead, Write};
use std::path::PathBuf;

use anyhow::Result;
use intercraft_tools::{ToolHost, GUIDE};
use serde_json::{json, Value};

fn main() -> Result<()> {
    // A folder argument pins the server to one project. Without one it follows the viewer.
    // --chat-panel means the client is InterCraft's own chat, which can show ask_user questions.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--self-test") {
        return self_test();
    }
    let chat_panel = args.iter().any(|a| a == "--chat-panel");
    let folder = args.iter().find(|a| !a.starts_with("--")).cloned();
    let mut server = match folder.or_else(|| std::env::var("INTERCRAFT_PROJECT").ok()) {
        Some(dir) => ToolHost::new(PathBuf::from(dir)),
        None => ToolHost::follow_viewer(),
    };
    if chat_panel {
        server = server.with_ask_user();
    }
    server.warm_up();

    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout();
    let mut raw = Vec::new();
    loop {
        // Read bytes, not lines: a line that isn't valid UTF-8 must be an error reply,
        // not the end of the server.
        raw.clear();
        if stdin.read_until(b'\n', &mut raw)? == 0 {
            break;
        }
        let line = String::from_utf8_lossy(&raw);
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle(&mut server, &msg, chat_panel),
            Err(e) => Some(error_reply(Value::Null, -32700, &format!("parse error: {e}"))),
        };
        if let Some(reply) = reply {
            writeln!(stdout, "{reply}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

/// `--self-test`: build a small part with the Python and worker this program finds, and
/// say so. Lets a packaged build prove it works on a machine without a window.
fn self_test() -> Result<()> {
    let (python, worker) = intercraft_geo::worker_paths();
    println!("python: {}", python.display());
    println!("worker: {}", worker.display());
    let dir = std::env::temp_dir().join(format!("intercraft-self-test-{}", std::process::id()));
    let mut host = ToolHost::new(dir.clone());
    host.call("add_part", &json!({ "name": "Block" }))?;
    let report = host.call("add_feature", &json!({ "part": "Block", "label": "Body", "code": "part = Box(10, 20, 30)" }))?;
    let volume = report["features"][0]["volume_mm3"].as_f64().unwrap_or(0.0);
    let _ = std::fs::remove_dir_all(&dir);
    anyhow::ensure!((volume - 6000.0).abs() < 1e-6, "the worker built the wrong volume ({volume} mm3 instead of 6000): {report}");
    println!("ok: built a 10 x 20 x 30 block, volume {volume} mm3");
    Ok(())
}

/// Returns None for notifications, which must not be answered.
fn handle(server: &mut ToolHost, msg: &Value, chat_panel: bool) -> Option<Value> {
    let method = msg.get("method")?.as_str()?;
    let id = msg.get("id").cloned()?;
    let params = msg.get("params").cloned().unwrap_or(Value::Null);

    let result = match method {
        "initialize" => json!({
            // Echo the client's version. Only the basic tool calls are used, which every version has.
            "protocolVersion": params.get("protocolVersion").cloned().unwrap_or("2025-06-18".into()),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "intercraft", "version": env!("CARGO_PKG_VERSION") },
            "instructions": GUIDE,
        }),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": if chat_panel {
            intercraft_tools::chat_panel_definitions()
        } else {
            intercraft_tools::definitions()
        } }),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            // Tool failures go back as a result the model can read, not a protocol error.
            match server.call(name, &args) {
                Ok(mut value) => {
                    // A picture goes back as a real image, not as base64 inside the text.
                    let image = value.as_object_mut().and_then(|o| o.remove(intercraft_tools::IMAGE_KEY));
                    let mut content = vec![json!({ "type": "text", "text": serde_json::to_string_pretty(&value).unwrap_or_default() })];
                    if let Some(Value::String(data)) = image {
                        content.push(json!({ "type": "image", "data": data, "mimeType": "image/png" }));
                    }
                    json!({ "content": content, "isError": false })
                }
                Err(e) => json!({
                    "content": [{ "type": "text", "text": format!("{e:#}") }],
                    "isError": true,
                }),
            }
        }
        _ => return Some(error_reply(id, -32601, &format!("unknown method {method}"))),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn error_reply(id: Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

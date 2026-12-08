//! Reference process plugin (no dependencies beyond serde_json).
//!
//! * `text.process`: replaces "dint" with "Dint" and, when the setting
//!   `shout` is true, uppercases everything.
//! * `command.match`: "zeg hallo" → insert "Hallo!".
//! * `event`: counts events, logs to stderr.
//! * `sleep` in the text makes it hang (used to test timeouts).

use std::io::{BufRead, Write};

use serde_json::{Value, json};

fn main() {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    let mut shout = false;
    let mut events = 0u32;

    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(req) = serde_json::from_str::<Value>(&line) else { continue };
        let id = req["id"].clone();
        let params = &req["params"];
        let result = match req["method"].as_str().unwrap_or_default() {
            "initialize" => {
                shout = params["settings"]["shout"].as_bool().unwrap_or(false);
                eprintln!("initialized {}", params["plugin_id"]);
                Ok(json!({}))
            }
            "text.process" => {
                let text = params["text"].as_str().unwrap_or_default();
                if text.contains("sleep") {
                    std::thread::sleep(std::time::Duration::from_secs(30));
                }
                if text.contains("fail") {
                    Err("cannot process".to_string())
                } else {
                    let t = text.replace("dint", "Dint");
                    Ok(json!({ "text": if shout { t.to_uppercase() } else { t } }))
                }
            }
            "command.match" => {
                let hit =
                    params["text"].as_str().unwrap_or_default().trim().eq_ignore_ascii_case("zeg hallo");
                Ok(
                    json!({ "action": if hit { json!({ "type": "insert_text", "text": "Hallo!" }) } else { Value::Null } }),
                )
            }
            "event" => {
                events += 1;
                eprintln!("event #{events}: {}", params["type"]);
                Ok(json!({}))
            }
            "shutdown" => {
                let _ = writeln!(stdout, "{}", json!({ "jsonrpc": "2.0", "id": id, "result": {} }));
                let _ = stdout.flush();
                return;
            }
            other => Err(format!("unknown method {other}")),
        };
        let msg = match result {
            Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
            Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": e } }),
        };
        let _ = writeln!(stdout, "{msg}");
        let _ = stdout.flush();
    }
}

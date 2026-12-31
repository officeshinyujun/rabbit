//! A tiny stdio MCP server with one tool, `design_gate`. The call itself is the
//! signal: the daemon sees it in the session's event stream, so nothing is sent
//! back to the daemon from here.

use std::io::{BufRead, Write};
use std::path::Path;

use serde_json::{Value, json};

use crate::design::instructions;

fn tool() -> Value {
    json!({
        "name": "design_gate",
        "description": "Call this BEFORE editing any code when the task creates a screen or \
    changes how one looks or flows. It opens the design-first stage: a mockup must be approved by \
    the owner before implementation. Do not call it for server logic, research or other work with \
    no visible change. To ask the owner to skip the mockup, pass skip_reason; only the owner decides.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "skip_reason": {
                    "type": "string",
                    "enum": ["owner_asked", "no_visible_change", "specified_value",
                             "matches_existing_design", "urgent"],
                },
            },
        },
    })
}

fn answer(dir: &Path, request: &Value) -> Option<Value> {
    // Notifications carry no id and get no answer.
    let id = request.get("id")?;
    let result = match request["method"].as_str() {
        Some("initialize") => json!({
            "protocolVersion": request["params"]["protocolVersion"],
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "rabbit", "version": env!("CARGO_PKG_VERSION")},
        }),
        Some("tools/list") => json!({"tools": [tool()]}),
        Some("tools/call") => {
            let text = if request["params"]["arguments"]["skip_reason"].is_string() {
                "건너뛰기를 요청했다. 턴을 끝내고 주인의 결정을 기다려라.".to_owned()
            } else {
                instructions(dir)
            };
            json!({"content": [{"type": "text", "text": text}]})
        }
        Some("ping") => json!({}),
        _ => {
            return Some(json!({"jsonrpc": "2.0", "id": id,
                "error": {"code": -32601, "message": "method not found"}}));
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// Serve until the input closes.
pub fn serve(dir: &Path, input: impl BufRead, mut output: impl Write) {
    for line in input.lines().map_while(Result::ok) {
        let Ok(request) = serde_json::from_str(&line) else {
            continue;
        };
        if let Some(response) = answer(dir, &request)
            && (writeln!(output, "{response}").is_err() || output.flush().is_err())
        {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_runs_the_tool() {
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"x"}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"design_gate"}}"#,
            "\n",
        );
        let mut output = Vec::new();
        serve(
            Path::new(".rabbit/mockups/s"),
            input.as_bytes(),
            &mut output,
        );
        let replies: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(replies.len(), 3);
        assert_eq!(replies[1]["result"]["tools"][0]["name"], "design_gate");
        let text = &replies[2]["result"]["content"][0]["text"];
        assert!(text.as_str().unwrap().contains(".rabbit/mockups/s"));
    }
}

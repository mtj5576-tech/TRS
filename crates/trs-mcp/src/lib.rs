pub mod error;
pub mod protocol;
pub mod tools;

use std::io::{BufRead, Write};

use serde_json::{Value, json};
use trs_engine::IncrementalTrsSession;

pub use error::McpError;
use protocol::{JsonRpcRequest, JsonRpcResponse, MCP_PROTOCOL_VERSION};
use tools::{dispatch_tool, tool_definitions};

/// Runs the newline-delimited JSON-RPC 2.0 MCP server loop over arbitrary reader/writer streams.
pub fn serve_stdio<R: BufRead, W: Write>(reader: R, mut writer: W) -> Result<(), McpError> {
    let mut session = IncrementalTrsSession::new();
    for line_res in reader.lines() {
        let line = line_res?;
        let trimmed = line.trim().trim_start_matches('\u{feff}');
        if trimmed.is_empty() {
            continue;
        }
        let response = handle_raw_line(&mut session, trimmed);
        if let Some(resp) = response {
            let encoded = serde_json::to_string(&resp)?;
            writeln!(writer, "{encoded}")?;
            writer.flush()?;
        }
    }
    Ok(())
}

/// Processes a single JSON-RPC 2.0 request line. Returns `None` for notifications.
pub fn handle_raw_line(session: &mut IncrementalTrsSession, line: &str) -> Option<JsonRpcResponse> {
    let req: JsonRpcRequest = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(err) => {
            return Some(JsonRpcResponse::err(
                Value::Null,
                -32700,
                format!("parse error: {err}"),
            ));
        }
    };

    let id = req.id?;
    let resp = match req.method.as_str() {
        "initialize" => JsonRpcResponse::ok(
            id,
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": {}
                },
                "serverInfo": {
                    "name": "trs-intent-compiler",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        ),
        "ping" => JsonRpcResponse::ok(id, json!({})),
        "tools/list" => JsonRpcResponse::ok(id, tool_definitions()),
        "tools/call" => handle_tools_call(session, id, &req.params),
        other => JsonRpcResponse::err(id, -32601, format!("method not found: {other}")),
    };
    Some(resp)
}

fn handle_tools_call(
    session: &mut IncrementalTrsSession,
    id: Value,
    params: &Value,
) -> JsonRpcResponse {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return JsonRpcResponse::err(id, -32602, "missing 'name' in tools/call params");
    };
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    match dispatch_tool(session, name, &arguments) {
        Ok(payload) => {
            let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_owned());
            JsonRpcResponse::ok(
                id,
                json!({
                    "content": [
                        {
                            "type": "text",
                            "text": text
                        }
                    ],
                    "isError": false
                }),
            )
        }
        Err(err) => JsonRpcResponse::ok(
            id,
            json!({
                "content": [
                    {
                        "type": "text",
                        "text": err.to_string()
                    }
                ],
                "isError": true
            }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn mcp_stdio_handles_initialize_list_and_end_to_end_tool_calls() {
        let contract = r#"{"id":"mcp-test","title":"Test","raw_intent":"Build safe lib","agency_level":"h2_confirm_high_risk","task":{"kind":"codegen","target_language":"rust","crate_kind":"library","entry_interface":"run"},"constraints":[{"kind":"no_heap_alloc"},{"kind":"dynamic_collections_required"},{"kind":"zero_unsafe"},{"kind":"no_panic_in_lib"}],"acceptance":[{"predicate":"cargo_check_clean"}]}"#;
        let call_analyze = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "trs_analyze_contract",
                "arguments": { "raw_input": contract }
            }
        });
        let call_wasm = json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "trs_verify_wasm",
                "arguments": {
                    "wat_source": "(module (func (export \"add\") (param i64 i64) (result i64) local.get 0 local.get 1 i64.add))",
                    "export_fn": "add",
                    "args": [19, 23],
                    "expected": 42,
                    "fuel_limit": 10000
                }
            }
        });

        let input = format!(
            "\u{feff}{}\n{}\n{}\n{}\n{}\n",
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
            call_analyze,
            call_wasm
        );

        let mut out_buf = Vec::new();
        serve_stdio(Cursor::new(input), &mut out_buf).expect("stdio loop should succeed");
        let output = String::from_utf8(out_buf).expect("valid utf8");
        let lines: Vec<&str> = output.lines().collect();
        assert_eq!(lines.len(), 4, "notification must not emit a response");

        let init_resp: Value = serde_json::from_str(lines[0]).expect("valid json");
        assert_eq!(
            init_resp["result"]["serverInfo"]["name"],
            "trs-intent-compiler"
        );

        let list_resp: Value = serde_json::from_str(lines[1]).expect("valid json");
        assert_eq!(
            list_resp["result"]["tools"].as_array().map(Vec::len),
            Some(8)
        );

        let analyze_resp: Value = serde_json::from_str(lines[2]).expect("valid json");
        assert_eq!(analyze_resp["result"]["isError"], false);
        let analyze_text = analyze_resp["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        assert!(analyze_text.contains("no-alloc-vs-dynamic-collections"));

        let wasm_resp: Value = serde_json::from_str(lines[3]).expect("valid json");
        assert_eq!(wasm_resp["result"]["isError"], false);
        let wasm_text = wasm_resp["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        let wasm_payload: Value = serde_json::from_str(wasm_text).expect("valid json");
        assert_eq!(wasm_payload["passed"], true);
        assert_eq!(wasm_payload["actual_result"], 42);
    }
}

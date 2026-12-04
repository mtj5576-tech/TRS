pub mod error;
pub mod protocol;
pub mod tools;

use std::io::{BufRead, Write};

use serde_json::{Value, json};

pub use error::McpError;
use protocol::{JsonRpcRequest, JsonRpcResponse, MCP_PROTOCOL_VERSION};
pub use tools::McpServerState;
use tools::{dispatch_tool, tool_definitions};

/// Runs the newline-delimited JSON-RPC 2.0 MCP server loop over arbitrary reader/writer streams.
pub fn serve_stdio<R: BufRead, W: Write>(reader: R, mut writer: W) -> Result<(), McpError> {
    let mut state = McpServerState::new();
    for line_res in reader.lines() {
        let line = line_res?;
        let trimmed = line.trim().trim_start_matches('\u{feff}');
        if trimmed.is_empty() {
            continue;
        }
        let response = handle_raw_line(&mut state, trimmed);
        if let Some(resp) = response {
            let encoded = serde_json::to_string(&resp)?;
            writeln!(writer, "{encoded}")?;
            writer.flush()?;
        }
    }
    Ok(())
}

/// Processes a single JSON-RPC 2.0 request line. Returns `None` for notifications.
pub fn handle_raw_line(state: &mut McpServerState, line: &str) -> Option<JsonRpcResponse> {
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
        "tools/call" => handle_tools_call(state, id, &req.params),
        other => JsonRpcResponse::err(id, -32601, format!("method not found: {other}")),
    };
    Some(resp)
}

fn handle_tools_call(state: &mut McpServerState, id: Value, params: &Value) -> JsonRpcResponse {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return JsonRpcResponse::err(id, -32602, "missing 'name' in tools/call params");
    };
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    match dispatch_tool(state, name, &arguments) {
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

    const SAMPLE_CONTRACT: &str = r#"{"id":"mcp-test","title":"Test","raw_intent":"Build safe lib","agency_level":"h2_confirm_high_risk","task":{"kind":"codegen","target_language":"rust","crate_kind":"library","entry_interface":"run"},"constraints":[{"kind":"no_heap_alloc"},{"kind":"dynamic_collections_required"},{"kind":"zero_unsafe"},{"kind":"no_panic_in_lib"}],"acceptance":[{"predicate":"cargo_check_clean"}]}"#;

    const CLEAN_WASM_CONTRACT: &str = r#"{"id":"mcp-wasm","title":"Add Kernel","raw_intent":"Synthesize add(a,b)","agency_level":"h1_full_auto","task":{"kind":"algorithm_synthesis","input_signature":"a: i64, b: i64","output_signature":"i64","target_runtime":{"kind":"wasmtime_sandbox","fuel_limit":10000}},"constraints":[{"kind":"zero_unsafe"}],"acceptance":[{"predicate":"wasm_exec_equals","export_fn":"add","args":[19,23],"expected":42,"fuel_limit":10000}]}"#;

    const ADD_WAT: &str = r#"(module (func (export "add") (param i64 i64) (result i64) local.get 0 local.get 1 i64.add))"#;

    #[test]
    fn mcp_stdio_handles_bom_initialize_list_and_core_tools() {
        let call_analyze = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "trs_analyze_contract",
                "arguments": { "raw_input": SAMPLE_CONTRACT }
            }
        });
        let call_wasm = json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "trs_verify_wasm",
                "arguments": {
                    "wat_source": ADD_WAT,
                    "export_fn": "add",
                    "args": [19, 23],
                    "expected": 42,
                    "fuel_limit": 10_000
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
            Some(11)
        );

        let analyze_resp: Value = serde_json::from_str(lines[2]).expect("valid json");
        assert_eq!(analyze_resp["result"]["isError"], false);
        let analyze_text = analyze_resp["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        assert!(analyze_text.contains("no-alloc-vs-dynamic-collections"));

        let wasm_resp: Value = serde_json::from_str(lines[3]).expect("valid json");
        assert_eq!(wasm_resp["result"]["isError"], false);
        let wasm_payload: Value = serde_json::from_str(
            wasm_resp["result"]["content"][0]["text"]
                .as_str()
                .expect("text"),
        )
        .expect("valid json");
        assert_eq!(wasm_payload["passed"], true);
        assert_eq!(wasm_payload["actual_result"], 42);
        assert!(wasm_payload["compile_us"].is_u64());
        assert!(wasm_payload["exec_us"].is_u64());
    }

    #[test]
    fn mcp_covers_parse_assumptions_grammar_wit_rust_and_contract_tools() {
        let mut state = McpServerState::new();

        let parsed = dispatch_tool(
            &mut state,
            "trs_parse_contract",
            &json!({ "raw_input": CLEAN_WASM_CONTRACT }),
        )
        .expect("parse succeeds");
        assert_eq!(parsed["contract"]["id"], "mcp-wasm");

        let assumptions = dispatch_tool(
            &mut state,
            "trs_check_assumptions",
            &json!({ "raw_input": SAMPLE_CONTRACT }),
        )
        .expect("assumptions check succeeds");
        assert_eq!(assumptions["can_proceed_automatically"], true);

        let grammar = dispatch_tool(
            &mut state,
            "trs_compile_grammar",
            &json!({ "mode": "contract_lark", "raw_input": CLEAN_WASM_CONTRACT }),
        )
        .expect("grammar compile succeeds");
        assert_eq!(grammar["artifact"]["llguidance_validated"], true);

        let wit = dispatch_tool(
            &mut state,
            "trs_export_wit",
            &json!({ "raw_input": CLEAN_WASM_CONTRACT }),
        )
        .expect("wit export succeeds");
        let wit_str = wit["wit"].as_str().expect("wit string");
        assert!(wit_str.contains("a: s64, b: s64"));

        let rust_ok = dispatch_tool(
            &mut state,
            "trs_verify_rust",
            &json!({ "source": "pub fn ok(x: u64) -> u64 { x.saturating_add(1) }" }),
        )
        .expect("rust snippet verifies");
        assert_eq!(rust_ok["passed"], true);

        let contract_report = dispatch_tool(
            &mut state,
            "trs_verify_contract",
            &json!({ "raw_input": CLEAN_WASM_CONTRACT, "wat_source": ADD_WAT }),
        )
        .expect("unified contract acceptance runs");
        assert_eq!(contract_report["all_passed"], true);
        assert_eq!(contract_report["passed_count"], 1);
    }

    #[test]
    fn mcp_treefinement_step_tracks_state_and_signals_backtracking() {
        let mut state = McpServerState::new();

        let r0 = dispatch_tool(
            &mut state,
            "trs_treefinement_step",
            &json!({
                "session_id": "s1",
                "action": "record",
                "round": 1,
                "error_count": 1,
                "passed": false,
                "summary": "initial draft",
                "artifact_source": "fn a() {}"
            }),
        )
        .expect("record r0");
        assert_eq!(r0["should_backtrack"], false);
        assert_eq!(r0["recorded"]["id"], 0);

        // Regression: 3 errors > 1 error -> must signal backtrack to node 0.
        let r1 = dispatch_tool(
            &mut state,
            "trs_treefinement_step",
            &json!({
                "session_id": "s1",
                "action": "record",
                "parent_id": 0,
                "round": 2,
                "error_count": 3,
                "passed": false,
                "summary": "regressed attempt",
                "artifact_source": "fn b() {}"
            }),
        )
        .expect("record r1");
        assert_eq!(r1["should_backtrack"], true);
        assert_eq!(r1["best_frontier"]["id"], 0);

        let summary = dispatch_tool(
            &mut state,
            "trs_treefinement_step",
            &json!({ "session_id": "s1", "action": "summary" }),
        )
        .expect("summary");
        assert_eq!(summary["summary"]["regression_count"], 1);

        let reset = dispatch_tool(
            &mut state,
            "trs_treefinement_step",
            &json!({ "session_id": "s1", "action": "reset" }),
        )
        .expect("reset");
        assert_eq!(reset["reset"], true);
    }

    #[test]
    fn mcp_verify_formal_dispatches_kani_and_rejects_unknown_prover() {
        let mut state = McpServerState::new();
        let rust_source = r"
pub fn saturating_inc(x: u64) -> u64 {
    x.saturating_add(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_max() {
        assert_eq!(saturating_inc(u64::MAX), u64::MAX);
    }
}
";
        let payload = dispatch_tool(
            &mut state,
            "trs_verify_formal",
            &json!({
                "prover": "kani",
                "rust_source": rust_source,
                "fn_name": "saturating_inc",
                "preconditions": ["x <= u64::MAX"],
                "postconditions": ["result >= x"],
                "run_bounded_fallback": true
            }),
        )
        .expect("formal tool succeeds");
        assert_eq!(payload["prover"], "kani");
        assert_eq!(payload["syntax_and_policy_passed"], true);
        assert!(
            payload["generated_harness"]
                .as_str()
                .expect("harness")
                .contains("#[kani::proof]")
        );

        let bad = dispatch_tool(
            &mut state,
            "trs_verify_formal",
            &json!({ "prover": "z3", "rust_source": "pub fn f() {}", "fn_name": "f" }),
        );
        assert!(matches!(
            bad,
            Err(McpError::InvalidArgument { name: "prover", .. })
        ));
    }

    #[test]
    fn mcp_rejects_invalid_args_unknown_tools_and_path_traversal() {
        let mut state = McpServerState::new();

        assert!(matches!(
            dispatch_tool(&mut state, "nonexistent_tool", &json!({})),
            Err(McpError::UnknownTool { .. })
        ));
        assert!(matches!(
            dispatch_tool(&mut state, "trs_parse_contract", &json!({})),
            Err(McpError::MissingArgument { name: "raw_input" })
        ));
        assert!(matches!(
            dispatch_tool(
                &mut state,
                "trs_compile_grammar",
                &json!({ "mode": "ebnf" })
            ),
            Err(McpError::InvalidArgument { name: "mode", .. })
        ));

        let traversal = dispatch_tool(
            &mut state,
            "trs_record_experience",
            &json!({
                "contract_id": "evil",
                "task_kind": "refactor",
                "passed": true,
                "log_path": "../../outside.jsonl"
            }),
        );
        assert!(matches!(
            traversal,
            Err(McpError::PathOutsideWorkspace { .. })
        ));

        let external_abs = if cfg!(windows) {
            "C:\\Windows\\Temp\\trs_escape.jsonl"
        } else {
            "/tmp/trs_escape.jsonl"
        };
        let abs_err = dispatch_tool(
            &mut state,
            "trs_record_experience",
            &json!({
                "contract_id": "evil-abs",
                "task_kind": "refactor",
                "passed": true,
                "log_path": external_abs
            }),
        );
        assert!(matches!(
            abs_err,
            Err(McpError::PathOutsideWorkspace { .. })
        ));

        // Malformed JSON-RPC line returns -32700 parse error.
        let parse_err = handle_raw_line(&mut state, "{not-valid-json").expect("error response");
        assert_eq!(parse_err.error.expect("rpc error").code, -32700);
    }
}

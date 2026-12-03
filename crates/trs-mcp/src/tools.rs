use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use trs_engine::IncrementalTrsSession;
use trs_grammar::{
    compile_contract_lark_grammar, compile_intent_schema_grammar, validate_json_with_intent_schema,
    validate_text_with_lark,
};
use trs_ir::{
    ExperienceRecord, append_experience, check_assumptions, export_wit_contract, parse_contract_sap,
};
use trs_verifier::{
    RustCheckMode, WasmExecRequest, run_wasm_sandbox, verify_rust_project, verify_rust_snippet,
};

use crate::error::McpError;

pub fn tool_definitions() -> Value {
    let mut tools = frontend_tool_defs();
    tools.extend(verifier_tool_defs());
    json!({ "tools": tools })
}

fn frontend_tool_defs() -> Vec<Value> {
    vec![
        json!({
            "name": "trs_parse_contract",
            "description": "L0 SAP: Parse and repair raw natural-language/JSON/markdown output into a canonical strongly-typed TRS IntentContract.",
            "inputSchema": {
                "type": "object",
                "required": ["raw_input"],
                "properties": {
                    "raw_input": { "type": "string", "description": "Raw JSON or markdown-fenced IntentContract draft." }
                }
            }
        }),
        json!({
            "name": "trs_check_assumptions",
            "description": "L0/IR Assumptions Check: Detect underspecified gaps (p \\ s) and compute WORKBank H1-H5 blocking confirmation questions.",
            "inputSchema": {
                "type": "object",
                "required": ["raw_input"],
                "properties": {
                    "raw_input": { "type": "string", "description": "IntentContract JSON payload." }
                }
            }
        }),
        json!({
            "name": "trs_analyze_contract",
            "description": "L1 Salsa+Egglog Engine: Run incremental query analysis, Datalog algebraic conflict detection, and idempotent pipeline simplification.",
            "inputSchema": {
                "type": "object",
                "required": ["raw_input"],
                "properties": {
                    "raw_input": { "type": "string", "description": "IntentContract JSON payload." }
                }
            }
        }),
        json!({
            "name": "trs_compile_grammar",
            "description": "L0 llguidance Compiler: Compile IntentContract JSON Schema or contract-tailored Lark grammar and optionally validate a candidate text.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["json_schema", "contract_lark"], "default": "json_schema" },
                    "raw_input": { "type": "string", "description": "Required when mode is contract_lark." },
                    "candidate_text": { "type": "string", "description": "Optional text to validate against the compiled grammar." }
                }
            }
        }),
    ]
}

fn verifier_tool_defs() -> Vec<Value> {
    vec![
        json!({
            "name": "trs_export_wit",
            "description": "Export a WebAssembly Interface Types (.wit) contract and sandbox world from an IntentContract.",
            "inputSchema": {
                "type": "object",
                "required": ["raw_input"],
                "properties": {
                    "raw_input": { "type": "string", "description": "IntentContract JSON payload." }
                }
            }
        }),
        json!({
            "name": "trs_verify_rust",
            "description": "L2 Rust Verifier: Run fast rustc --emit=metadata or cargo check/clippy/test with structured ACI diagnostics and unsafe/unwrap policy scanning.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "Inline Rust source snippet for fast rustc --emit=metadata checking." },
                    "project_dir": { "type": "string", "description": "Path to a Cargo project directory for cargo verification." },
                    "mode": { "type": "string", "enum": ["emit_metadata", "cargo_check", "cargo_clippy", "cargo_test"], "default": "emit_metadata" },
                    "enforce_no_unwrap": { "type": "boolean", "default": true },
                    "enforce_zero_unsafe": { "type": "boolean", "default": true },
                    "use_cranelift": { "type": "boolean", "default": false }
                }
            }
        }),
        json!({
            "name": "trs_verify_wasm",
            "description": "L2 Wasmtime Sandbox: Execute WAT code in a zero-import Cranelift sandbox with deterministic fuel metering.",
            "inputSchema": {
                "type": "object",
                "required": ["wat_source", "export_fn"],
                "properties": {
                    "wat_source": { "type": "string", "description": "WebAssembly Text (WAT) source." },
                    "export_fn": { "type": "string", "description": "Exported function name taking 0..=4 i64 args and returning i64." },
                    "args": { "type": "array", "items": { "type": "integer" }, "default": [] },
                    "expected": { "type": "integer" },
                    "fuel_limit": { "type": "integer", "default": 100_000 }
                }
            }
        }),
        json!({
            "name": "trs_record_experience",
            "description": "RSI Archive: Append a structured ExperienceRecord JSONL trajectory for offline translator self-improvement.",
            "inputSchema": {
                "type": "object",
                "required": ["contract_id", "task_kind", "passed"],
                "properties": {
                    "contract_id": { "type": "string" },
                    "task_kind": { "type": "string" },
                    "sap_repairs_count": { "type": "integer", "default": 0 },
                    "unconfirmed_assumptions": { "type": "integer", "default": 0 },
                    "conflicts_detected": { "type": "integer", "default": 0 },
                    "verification_rounds": { "type": "integer", "default": 1 },
                    "passed": { "type": "boolean" },
                    "elapsed_ms": { "type": "integer", "default": 0 },
                    "lessons": { "type": "array", "items": { "type": "string" }, "default": [] },
                    "log_path": { "type": "string", "description": "Optional custom JSONL path; defaults to TRS_EXPERIENCE_LOG or .trs/experience.jsonl." }
                }
            }
        }),
    ]
}

pub fn dispatch_tool(
    session: &mut IncrementalTrsSession,
    name: &str,
    args: &Value,
) -> Result<Value, McpError> {
    match name {
        "trs_parse_contract" => handle_parse_contract(args),
        "trs_check_assumptions" => handle_check_assumptions(args),
        "trs_analyze_contract" => handle_analyze_contract(session, args),
        "trs_compile_grammar" => handle_compile_grammar(args),
        "trs_export_wit" => handle_export_wit(args),
        "trs_verify_rust" => handle_verify_rust(args),
        "trs_verify_wasm" => handle_verify_wasm(args),
        "trs_record_experience" => handle_record_experience(args),
        other => Err(McpError::UnknownTool {
            name: other.to_owned(),
        }),
    }
}

fn require_str<'a>(args: &'a Value, name: &'static str) -> Result<&'a str, McpError> {
    args.get(name)
        .and_then(Value::as_str)
        .ok_or(McpError::MissingArgument { name })
}

fn handle_parse_contract(args: &Value) -> Result<Value, McpError> {
    let raw = require_str(args, "raw_input")?;
    let report = parse_contract_sap(raw)?;
    Ok(serde_json::to_value(report)?)
}

fn handle_check_assumptions(args: &Value) -> Result<Value, McpError> {
    let raw = require_str(args, "raw_input")?;
    let parsed = parse_contract_sap(raw)?;
    let report = check_assumptions(&parsed.contract);
    Ok(serde_json::to_value(report)?)
}

fn handle_analyze_contract(
    session: &mut IncrementalTrsSession,
    args: &Value,
) -> Result<Value, McpError> {
    let raw = require_str(args, "raw_input")?;
    session.set_raw_contract(raw.to_owned());
    let analysis = session.analyze_current()?;
    Ok(json!({
        "session_analysis": analysis,
        "salsa_recomputation_count": session.recomputation_count()
    }))
}

fn handle_compile_grammar(args: &Value) -> Result<Value, McpError> {
    let mode = args
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("json_schema");
    let candidate = args.get("candidate_text").and_then(Value::as_str);

    match mode {
        "json_schema" => {
            let artifact = compile_intent_schema_grammar()?;
            let validation = match candidate {
                Some(text) => Some(validate_json_with_intent_schema(text)?),
                None => None,
            };
            Ok(json!({ "artifact": artifact, "validation": validation }))
        }
        "contract_lark" => {
            let raw = require_str(args, "raw_input")?;
            let parsed = parse_contract_sap(raw)?;
            let artifact = compile_contract_lark_grammar(&parsed.contract)?;
            let validation = match candidate {
                Some(text) => Some(validate_text_with_lark(&artifact.grammar_source, text)?),
                None => None,
            };
            Ok(json!({ "artifact": artifact, "validation": validation }))
        }
        other => Err(McpError::InvalidArgument {
            name: "mode",
            reason: format!("expected 'json_schema' or 'contract_lark', got '{other}'"),
        }),
    }
}

fn handle_export_wit(args: &Value) -> Result<Value, McpError> {
    let raw = require_str(args, "raw_input")?;
    let parsed = parse_contract_sap(raw)?;
    let wit = export_wit_contract(&parsed.contract);
    Ok(json!({
        "contract_id": parsed.contract.id.as_str(),
        "wit": wit
    }))
}

fn handle_verify_rust(args: &Value) -> Result<Value, McpError> {
    let enforce_no_unwrap = args
        .get("enforce_no_unwrap")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let enforce_zero_unsafe = args
        .get("enforce_zero_unsafe")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let use_cranelift = args
        .get("use_cranelift")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if let Some(source) = args.get("source").and_then(Value::as_str) {
        let report = verify_rust_snippet(source, enforce_no_unwrap, enforce_zero_unsafe)?;
        return Ok(serde_json::to_value(report)?);
    }

    if let Some(dir) = args.get("project_dir").and_then(Value::as_str) {
        let mode_str = args
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("cargo_check");
        let mode = match mode_str {
            "emit_metadata" => RustCheckMode::EmitMetadata,
            "cargo_check" => RustCheckMode::CargoCheck,
            "cargo_clippy" => RustCheckMode::CargoClippy,
            "cargo_test" => RustCheckMode::CargoTest,
            other => {
                return Err(McpError::InvalidArgument {
                    name: "mode",
                    reason: format!("unsupported mode '{other}'"),
                });
            }
        };
        let report = verify_rust_project(Path::new(dir), mode, use_cranelift)?;
        return Ok(serde_json::to_value(report)?);
    }

    Err(McpError::MissingArgument {
        name: "source or project_dir",
    })
}

fn handle_verify_wasm(args: &Value) -> Result<Value, McpError> {
    let wat_source = require_str(args, "wat_source")?.to_owned();
    let export_fn = require_str(args, "export_fn")?.to_owned();
    let mut call_args = Vec::new();
    if let Some(arr) = args.get("args").and_then(Value::as_array) {
        for val in arr {
            let num = val.as_i64().ok_or_else(|| McpError::InvalidArgument {
                name: "args",
                reason: "all args must be signed 64-bit integers".to_owned(),
            })?;
            call_args.push(num);
        }
    }
    let expected = args.get("expected").and_then(Value::as_i64);
    let fuel_limit = args
        .get("fuel_limit")
        .and_then(Value::as_u64)
        .unwrap_or(100_000);

    let req = WasmExecRequest {
        wat_source,
        export_fn,
        args: call_args,
        expected,
        fuel_limit,
    };
    let report = run_wasm_sandbox(&req)?;
    Ok(serde_json::to_value(report)?)
}

fn handle_record_experience(args: &Value) -> Result<Value, McpError> {
    let contract_id = require_str(args, "contract_id")?.to_owned();
    let task_kind = require_str(args, "task_kind")?.to_owned();
    let passed = args
        .get("passed")
        .and_then(Value::as_bool)
        .ok_or(McpError::MissingArgument { name: "passed" })?;
    let sap_repairs_count = usize::try_from(
        args.get("sap_repairs_count")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    )
    .unwrap_or(0);
    let unconfirmed_assumptions = usize::try_from(
        args.get("unconfirmed_assumptions")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    )
    .unwrap_or(0);
    let conflicts_detected = usize::try_from(
        args.get("conflicts_detected")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    )
    .unwrap_or(0);
    let verification_rounds = u32::try_from(
        args.get("verification_rounds")
            .and_then(Value::as_u64)
            .unwrap_or(1),
    )
    .unwrap_or(1);
    let elapsed_ms = args.get("elapsed_ms").and_then(Value::as_u64).unwrap_or(0);
    let lessons = args
        .get("lessons")
        .and_then(Value::as_array)
        .map_or_default(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect()
        });

    let path = args
        .get("log_path")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("TRS_EXPERIENCE_LOG").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(".trs/experience.jsonl"));

    let record = ExperienceRecord {
        contract_id,
        task_kind,
        sap_repairs_count,
        unconfirmed_assumptions,
        conflicts_detected,
        verification_rounds,
        passed,
        elapsed_ms,
        lessons,
    };
    append_experience(&path, &record)?;
    Ok(json!({
        "recorded": true,
        "path": path.display().to_string(),
        "record": record
    }))
}

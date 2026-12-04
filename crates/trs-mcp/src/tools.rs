use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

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
    CandidateInput, ContractVerifyTarget, DEFAULT_MAX_MEMORY_BYTES, FormalProver, FormalTargetSpec,
    FormalVerifyRequest, RepairTree, RustCheckMode, RustProjectVerifyOptions, WasmExecRequest,
    compute_artifact_hash, run_wasm_sandbox, verify_contract_acceptance, verify_formal,
    verify_rust_project_with_options, verify_rust_snippet,
};

use crate::error::McpError;

/// Stateful server context holding the Salsa incremental session and active Treefinement trees.
pub struct McpServerState {
    pub trs: IncrementalTrsSession,
    pub repair_trees: HashMap<String, RepairTree>,
}

impl Default for McpServerState {
    fn default() -> Self {
        Self::new()
    }
}

impl McpServerState {
    pub fn new() -> Self {
        Self {
            trs: IncrementalTrsSession::new(),
            repair_trees: HashMap::new(),
        }
    }
}

pub fn tool_definitions() -> Value {
    let mut tools = frontend_tool_defs();
    tools.extend(verifier_tool_defs());
    tools.extend(closed_loop_tool_defs());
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
            "description": "L0 llguidance Compiler: Compile IntentContract JSON Schema or contract-tailored Lark grammar and optionally validate a candidate text offline.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["json_schema", "contract_lark"], "default": "json_schema" },
                    "raw_input": { "type": "string", "description": "Required when mode is contract_lark." },
                    "candidate_text": { "type": "string", "description": "Optional text to validate against the compiled grammar." }
                }
            }
        }),
        json!({
            "name": "trs_export_wit",
            "description": "Export a WebAssembly Interface Types (.wit) contract and sandbox world with typed signature mapping.",
            "inputSchema": {
                "type": "object",
                "required": ["raw_input"],
                "properties": {
                    "raw_input": { "type": "string", "description": "IntentContract JSON payload." }
                }
            }
        }),
    ]
}

fn verifier_tool_defs() -> Vec<Value> {
    vec![
        json!({
            "name": "trs_verify_rust",
            "description": "L2 Rust Verifier: Run timeout-guarded rustc --emit=metadata or cargo check/clippy/test with structured ACI diagnostics and syn AST policy scanning.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "Inline Rust source snippet for fast rustc --emit=metadata checking." },
                    "project_dir": { "type": "string", "description": "Path to a Cargo project directory for cargo verification (note: cargo runs target build.rs and proc-macros on host)." },
                    "mode": { "type": "string", "enum": ["emit_metadata", "cargo_check", "cargo_clippy", "cargo_test"], "default": "emit_metadata" },
                    "enforce_no_unwrap": { "type": "boolean", "default": true },
                    "enforce_zero_unsafe": { "type": "boolean", "default": true },
                    "clippy_deny_warnings": { "type": "boolean", "default": false },
                    "use_cranelift": { "type": "boolean", "default": false },
                    "timeout_ms": { "type": "integer", "description": "Optional subprocess timeout in milliseconds." }
                }
            }
        }),
        json!({
            "name": "trs_verify_wasm",
            "description": "L2 Wasmtime Sandbox: Execute WAT code in a zero-import Cranelift sandbox with deterministic fuel metering, StoreLimits memory caps, and split compile/exec timings.",
            "inputSchema": {
                "type": "object",
                "required": ["wat_source", "export_fn"],
                "properties": {
                    "wat_source": { "type": "string", "description": "WebAssembly Text (WAT) source." },
                    "export_fn": { "type": "string", "description": "Exported function name taking 0..=4 i64 args and returning i64." },
                    "args": { "type": "array", "items": { "type": "integer" }, "default": [] },
                    "expected": { "type": "integer" },
                    "fuel_limit": { "type": "integer", "default": 100_000 },
                    "max_memory_bytes": { "type": "integer", "default": 16_777_216 }
                }
            }
        }),
        json!({
            "name": "trs_verify_formal",
            "description": "L3 Formal Verifier (Kani / Verus): Synthesize formal proof harness or Verus specification, run fast L2 rustc & syn AST policy checks, invoke native Kani/Verus if installed, or run bounded rustc --test fallback.",
            "inputSchema": {
                "type": "object",
                "required": ["prover", "rust_source", "fn_name"],
                "properties": {
                    "prover": { "type": "string", "enum": ["kani", "verus"] },
                    "rust_source": { "type": "string" },
                    "fn_name": { "type": "string" },
                    "preconditions": { "type": "array", "items": { "type": "string" }, "default": [] },
                    "postconditions": { "type": "array", "items": { "type": "string" }, "default": [] },
                    "invariants": { "type": "array", "items": { "type": "string" }, "default": [] },
                    "enforce_zero_unsafe": { "type": "boolean", "default": true },
                    "enforce_no_unwrap": { "type": "boolean", "default": true },
                    "run_bounded_fallback": { "type": "boolean", "default": false }
                }
            }
        }),
    ]
}

fn closed_loop_tool_defs() -> Vec<Value> {
    vec![
        json!({
            "name": "trs_verify_contract",
            "description": "Unified Acceptance Runner: Execute every AcceptancePredicate declared in an IntentContract against a Cargo project, Rust snippet, and/or WAT kernel.",
            "inputSchema": {
                "type": "object",
                "required": ["raw_input"],
                "properties": {
                    "raw_input": { "type": "string", "description": "IntentContract JSON payload." },
                    "project_dir": { "type": "string", "description": "Optional Cargo project path." },
                    "rust_snippet": { "type": "string", "description": "Optional inline Rust source." },
                    "wat_source": { "type": "string", "description": "Optional WAT source for wasm_exec_equals predicates." },
                    "use_cranelift": { "type": "boolean", "default": false },
                    "timeout_ms": { "type": "integer" }
                }
            }
        }),
        json!({
            "name": "trs_treefinement_step",
            "description": "Stateful Treefinement Search: Record candidate diagnostics, select the optimal frontier node, and signal backtracking on regressions.",
            "inputSchema": {
                "type": "object",
                "required": ["session_id", "action"],
                "properties": {
                    "session_id": { "type": "string", "description": "Unique repair session identifier." },
                    "action": { "type": "string", "enum": ["record", "frontier", "summary", "reset"] },
                    "parent_id": { "type": "integer" },
                    "round": { "type": "integer", "default": 1 },
                    "error_count": { "type": "integer", "default": 0 },
                    "warning_count": { "type": "integer", "default": 0 },
                    "policy_violation_count": { "type": "integer", "default": 0 },
                    "passed": { "type": "boolean", "default": false },
                    "summary": { "type": "string", "default": "" },
                    "artifact_source": { "type": "string", "default": "" }
                }
            }
        }),
        json!({
            "name": "trs_record_experience",
            "description": "RSI Archive: Append a structured ExperienceRecord JSONL trajectory within the allowed workspace boundary for offline translator evolution.",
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
                    "log_path": { "type": "string", "description": "Optional workspace-relative JSONL path; paths escaping workspace root are rejected." }
                }
            }
        }),
    ]
}

pub fn dispatch_tool(
    state: &mut McpServerState,
    name: &str,
    args: &Value,
) -> Result<Value, McpError> {
    match name {
        "trs_parse_contract" => handle_parse_contract(args),
        "trs_check_assumptions" => handle_check_assumptions(args),
        "trs_analyze_contract" => handle_analyze_contract(&mut state.trs, args),
        "trs_compile_grammar" => handle_compile_grammar(args),
        "trs_export_wit" => handle_export_wit(args),
        "trs_verify_rust" => handle_verify_rust(args),
        "trs_verify_wasm" => handle_verify_wasm(args),
        "trs_verify_formal" => handle_verify_formal(args),
        "trs_verify_contract" => handle_verify_contract(args),
        "trs_treefinement_step" => handle_treefinement_step(&mut state.repair_trees, args),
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
    let clippy_deny_warnings = args
        .get("clippy_deny_warnings")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let use_cranelift = args
        .get("use_cranelift")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let timeout_ms = args.get("timeout_ms").and_then(Value::as_u64);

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
        let options = RustProjectVerifyOptions {
            mode,
            use_cranelift,
            enforce_no_unwrap,
            enforce_zero_unsafe,
            clippy_deny_warnings,
            timeout_ms,
        };
        let report = verify_rust_project_with_options(Path::new(dir), &options)?;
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
    let max_memory_bytes = args
        .get("max_memory_bytes")
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(DEFAULT_MAX_MEMORY_BYTES);

    let req = WasmExecRequest {
        wat_source,
        export_fn,
        args: call_args,
        expected,
        fuel_limit,
        max_memory_bytes,
    };
    let report = run_wasm_sandbox(&req)?;
    Ok(serde_json::to_value(report)?)
}

fn handle_verify_contract(args: &Value) -> Result<Value, McpError> {
    let raw = require_str(args, "raw_input")?;
    let parsed = parse_contract_sap(raw)?;
    let target = ContractVerifyTarget {
        project_dir: args
            .get("project_dir")
            .and_then(Value::as_str)
            .map(PathBuf::from),
        rust_snippet: args
            .get("rust_snippet")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        wat_source: args
            .get("wat_source")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        use_cranelift: args
            .get("use_cranelift")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        timeout_ms: args.get("timeout_ms").and_then(Value::as_u64),
    };
    let report = verify_contract_acceptance(&parsed.contract, &target)?;
    Ok(serde_json::to_value(report)?)
}

fn handle_treefinement_step(
    trees: &mut HashMap<String, RepairTree>,
    args: &Value,
) -> Result<Value, McpError> {
    let session_id = require_str(args, "session_id")?.to_owned();
    let action = require_str(args, "action")?;

    match action {
        "reset" => {
            trees.remove(&session_id);
            Ok(json!({ "session_id": session_id, "reset": true }))
        }
        "frontier" => {
            let tree = trees.entry(session_id.clone()).or_default();
            Ok(json!({
                "session_id": session_id,
                "best_frontier": tree.select_best_frontier(),
                "summary": tree.summary()
            }))
        }
        "summary" => {
            let tree = trees.entry(session_id.clone()).or_default();
            Ok(json!({
                "session_id": session_id,
                "summary": tree.summary(),
                "nodes": tree.nodes()
            }))
        }
        "record" => {
            let tree = trees.entry(session_id.clone()).or_default();
            let parent_id = args
                .get("parent_id")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok());
            let round =
                u32::try_from(args.get("round").and_then(Value::as_u64).unwrap_or(1)).unwrap_or(1);
            let error_count =
                usize::try_from(args.get("error_count").and_then(Value::as_u64).unwrap_or(0))
                    .unwrap_or(0);
            let warning_count = usize::try_from(
                args.get("warning_count")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            )
            .unwrap_or(0);
            let policy_violation_count = usize::try_from(
                args.get("policy_violation_count")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            )
            .unwrap_or(0);
            let passed = args.get("passed").and_then(Value::as_bool).unwrap_or(false);
            let summary = args
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let artifact_source = args
                .get("artifact_source")
                .and_then(Value::as_str)
                .unwrap_or("");

            let recorded = tree
                .record_candidate(CandidateInput {
                    parent_id,
                    round,
                    error_count,
                    warning_count,
                    policy_violation_count,
                    passed,
                    summary,
                    artifact_hash: compute_artifact_hash(artifact_source),
                })
                .clone();
            let best = tree.select_best_frontier().cloned();
            let should_backtrack = best.as_ref().is_some_and(|b| b.id != recorded.id);
            Ok(json!({
                "session_id": session_id,
                "recorded": recorded,
                "best_frontier": best,
                "should_backtrack": should_backtrack,
                "summary": tree.summary()
            }))
        }
        other => Err(McpError::InvalidArgument {
            name: "action",
            reason: format!("expected 'record', 'frontier', 'summary', or 'reset', got '{other}'"),
        }),
    }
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

    let requested_path = args.get("log_path").and_then(Value::as_str);
    let path = resolve_safe_experience_path(requested_path)?;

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

/// Enforces that caller-supplied `log_path` stays strictly inside the allowed workspace root.
///
/// Server-configured `TRS_EXPERIENCE_LOG` is trusted when `log_path` is omitted; any caller-supplied
/// `log_path` containing parent traversal (`..`) or escaping the workspace root is rejected.
pub(crate) fn resolve_safe_experience_path(requested: Option<&str>) -> Result<PathBuf, McpError> {
    let workspace_root = std::env::var_os("TRS_WORKSPACE_ROOT").map_or_else(
        || std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        PathBuf::from,
    );
    let canonical_root = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.clone());

    let Some(raw_req) = requested else {
        if let Some(env_log) = std::env::var_os("TRS_EXPERIENCE_LOG") {
            return Ok(PathBuf::from(env_log));
        }
        return Ok(canonical_root.join(".trs").join("experience.jsonl"));
    };

    if raw_req.trim().is_empty() {
        return Err(McpError::InvalidArgument {
            name: "log_path",
            reason: "log_path must not be empty".to_owned(),
        });
    }

    let req_path = Path::new(raw_req);
    if req_path
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(McpError::PathOutsideWorkspace {
            path: raw_req.to_owned(),
            workspace_root: canonical_root.display().to_string(),
        });
    }

    let candidate = if req_path.is_absolute() {
        req_path.to_path_buf()
    } else {
        canonical_root.join(req_path)
    };

    let normalized_candidate = normalize_existing_ancestors(&candidate);
    if !normalized_candidate.starts_with(&canonical_root) {
        return Err(McpError::PathOutsideWorkspace {
            path: raw_req.to_owned(),
            workspace_root: canonical_root.display().to_string(),
        });
    }

    Ok(normalized_candidate)
}

fn normalize_existing_ancestors(path: &Path) -> PathBuf {
    let mut suffix_parts = Vec::new();
    let mut cursor = path;
    while !cursor.exists() {
        if let Some(name) = cursor.file_name() {
            suffix_parts.push(name.to_os_string());
        } else {
            break;
        }
        let Some(parent) = cursor.parent() else {
            break;
        };
        cursor = parent;
    }

    let mut base = cursor
        .canonicalize()
        .unwrap_or_else(|_| cursor.to_path_buf());
    for part in suffix_parts.into_iter().rev() {
        base.push(part);
    }
    base
}

fn handle_verify_formal(args: &Value) -> Result<Value, McpError> {
    let prover_str = require_str(args, "prover")?;
    let prover = match prover_str {
        "kani" => FormalProver::Kani,
        "verus" => FormalProver::Verus,
        other => {
            return Err(McpError::InvalidArgument {
                name: "prover",
                reason: format!("expected 'kani' or 'verus', got '{other}'"),
            });
        }
    };

    let rust_source = require_str(args, "rust_source")?.to_owned();
    let target_obj = args.get("target");
    let fn_name = args
        .get("fn_name")
        .and_then(Value::as_str)
        .or_else(|| {
            target_obj
                .and_then(|t| t.get("fn_name"))
                .and_then(Value::as_str)
        })
        .ok_or(McpError::MissingArgument { name: "fn_name" })?
        .to_owned();

    let preconditions = optional_string_list(args, target_obj, "preconditions")?;
    let postconditions = optional_string_list(args, target_obj, "postconditions")?;
    let invariants = optional_string_list(args, target_obj, "invariants")?;

    let enforce_zero_unsafe = args
        .get("enforce_zero_unsafe")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let enforce_no_unwrap = args
        .get("enforce_no_unwrap")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let run_bounded_fallback = args
        .get("run_bounded_fallback")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let req = FormalVerifyRequest {
        prover,
        rust_source,
        target: FormalTargetSpec {
            fn_name,
            preconditions,
            postconditions,
            invariants,
        },
        enforce_zero_unsafe,
        enforce_no_unwrap,
        run_bounded_fallback,
    };
    let report = verify_formal(&req)?;
    Ok(serde_json::to_value(report)?)
}

fn optional_string_list(
    args: &Value,
    target_obj: Option<&Value>,
    field: &'static str,
) -> Result<Vec<String>, McpError> {
    let Some(raw) = args
        .get(field)
        .or_else(|| target_obj.and_then(|t| t.get(field)))
    else {
        return Ok(Vec::new());
    };
    let Some(arr) = raw.as_array() else {
        return Err(McpError::InvalidArgument {
            name: field,
            reason: "expected an array of strings".to_owned(),
        });
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let text = item.as_str().ok_or_else(|| McpError::InvalidArgument {
            name: field,
            reason: "all array items must be strings".to_owned(),
        })?;
        out.push(text.to_owned());
    }
    Ok(out)
}

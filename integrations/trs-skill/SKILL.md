---
name: trs-intent-compiler
description: Use the TRS Intent Compiler (L0 llguidance/SAP, L1 Salsa+Egglog, L2 rustc metadata + Wasmtime sandbox) to compile natural-language refactoring and code-generation requests into verified IntentContracts, detect underspecified assumptions and algebraic constraint conflicts, compile grammars, export WIT contracts, verify Rust/Wasm artifacts, and archive execution trajectories.
---

# TRS Intent Compiler Agent Skill

TRS (Translational Reasoning System) turns ambiguous software refactoring, code generation, and algorithm synthesis requests into strongly typed, algebraically analyzed, and deterministically verified `IntentContract` pipelines.

Use this skill whenever the user asks to refactor code across languages (Python, C, C++, Go, TypeScript, Java -> Rust), generate safety-critical Rust crates, synthesize fuel-bounded WebAssembly kernels, or validate an intent specification before writing code.

## Mandatory Execution Workflow

Follow this exact 7-stage compiler pipeline. Do not skip stages or bypass blocking checkpoints.

1. **Parse Contract (L0 SAP)** — `trs_parse_contract` (CLI: `trs parse <file>`)
   - Convert raw user intent or drafted JSON (even with markdown fences, JSONC comments, trailing commas, single quotes, or short aliases like `h2`, `py`, `ts`, `rs`) into a strict `trs_ir::IntentContract`.
   - Inspect `repairs_applied` and retain the canonical `clean_json`.

2. **Check Underspecified Assumptions (H1–H5 Gate)** — `trs_check_assumptions` (CLI: `trs analyze <file>`)
   - Isolate implicit assumptions (`p \ s`), including missing acceptance verifiers (`gap-missing-verifier`), unsafe policy (`gap-unsafe-policy`), library panic policy (`gap-panic-policy`), ABI compatibility (`gap-abi-compat`), and concurrency model under latency/throughput budgets (`gap-concurrency-model`).
   - **Blocking Gate**: If `can_proceed_automatically` is `false`, **STOP immediately** and present every item in `blocking_questions` (with its `default_inferred` value and `options`) to the user before editing code or running codegen.
   - Agency escalation thresholds (WORKBank scale):
     - `h1_full_auto`: blocks on `critical` only (e.g., missing acceptance verifier).
     - `h2_confirm_high_risk` (default): blocks on `high` and `critical`.
     - `h3_equal_partner`: blocks on `medium`, `high`, and `critical` (catches concurrency gaps on latency/throughput targets).
     - `h4_co_design` / `h5_human_led`: blocks on `low` and above.

3. **Analyze Constraints & Simplify Pipeline (L1 Salsa + Egglog)** — `trs_analyze_contract` (CLI: `trs analyze <file>`)
   - Run incremental Salsa queries and Egglog equality saturation across `constraints` and `pipeline`.
   - **Conflict Gate**: If blocking algebraic conflicts are reported (for example `no_heap_alloc` + `dynamic_collections_required`, `single_threaded_only` + `parallel_execution_required`, or `preserve_public_abi` + `breaking_abi_allowed`), **STOP** and ask the user to resolve the contradiction before implementation.
   - Review non-blocking warnings (for example `zero_copy_borrowing` + `shared_mutable_across_threads`) and adopt the algebraically simplified pipeline (consecutive duplicate `validate_schema`, `normalize_data`, and idempotent `transform` stages collapsed).

4. **Compile Token-Level Grammar (L0 llguidance)** — `trs_compile_grammar`
   - Compile either the `IntentContract` JSON Schema grammar (`JsonSchema`) or a contract-tailored Lark grammar (`TrsContractLark`) through `llguidance` to enforce structural and policy compliance (`FORBID_UNSAFE`, `FORBID_PANIC`, target language, contract ID) during generation.

5. **Export WIT Interface (Optional for Sandboxed / Polyglot Targets)** — `trs_export_wit`
   - Generate a WebAssembly Interface Types (`.wit`) package and sandbox world (`package trs:<id>@0.1.0;`) when targeting `wasm_component`, `wasm_wat`, or polyglot FFI/sandbox boundaries.

6. **Verify Deterministic Artifacts (L2 Verifier)** — `trs_verify_rust` / `trs_verify_wasm` (CLI: `trs verify-rust <path>` / `trs verify-wasm <wat>`)
   - **Rust targets (`trs_verify_rust`)**: Run fast `rustc --emit=metadata` checks and project verification (`cargo check` / `clippy` / tests) plus AST/lexical policy scanning (`zero_unsafe`, `no_panic_in_lib`, `zero_unwrap_in_lib`, ignoring comments, strings, `unwrap_or*`, and `#[cfg(test)]`). Feed structured JSON diagnostics (`code`, `line`, `column`, `message`) into iterative repair (Treefinement) until `passed == true`.
   - **WebAssembly targets (`trs_verify_wasm`)**: Execute WAT modules inside Wasmtime Cranelift with strict zero-ambient-authority (no host imports) and deterministic instruction fuel metering. Verify `actual_result == expected_result` and `trap_reason == null`.

7. **Record Execution Trajectory (Offline RSI Archive)** — `trs_record_experience`
   - Append a structured `ExperienceRecord` (`contract_id`, `task_kind`, `sap_repairs_count`, `unconfirmed_assumptions`, `conflicts_detected`, `verification_rounds`, `passed`, `elapsed_ms`, `lessons`) to `.trs/experience.jsonl` (or `$TRS_EXPERIENCE_LOG`).

## MCP Tool Reference

| MCP Tool | Layer | Responsibility |
| --- | --- | --- |
| `trs_parse_contract` | L0 SAP | Recover and validate raw JSON/prose into canonical `IntentContract` |
| `trs_check_assumptions` | L0/IR | Detect missing specifications and compute H1–H5 blocking questions |
| `trs_analyze_contract` | L1 Salsa+Egglog | Detect algebraic constraint conflicts/warnings and simplify pipelines |
| `trs_compile_grammar` | L0 llguidance | Compile `IntentContract` JSON Schema or contract-specific Lark grammar |
| `trs_export_wit` | IR/WIT | Export WebAssembly Interface Types contract and sandbox world |
| `trs_verify_rust` | L2 rustc | Fast `rustc --emit=metadata` JSON diagnostics + unsafe/unwrap policy scan |
| `trs_verify_wasm` | L2 Wasmtime | Fuel-metered, zero-import WAT execution via Cranelift |
| `trs_record_experience` | RSI Log | Persist structured `ExperienceRecord` JSONL trajectories |

## CLI Fallback Reference

When MCP is unavailable, invoke the `trs` binary directly:

```bash
trs parse contract.json
trs analyze contract.json
trs verify-rust path/to/lib.rs --forbid-unsafe --forbid-unwrap
trs verify-wasm path/to/module.wat --fn fib --args 10 --expected 55 --fuel 100000
trs bench benchmarks/trs-bench
trs mcp
trs init-agent --target all
```

## Minimal Valid `IntentContract` Schema Cheatsheet

- `id`: ASCII letter first, 1–64 chars `[A-Za-z][A-Za-z0-9_-]*`
- `title`, `raw_intent`: non-empty strings
- `agency_level`: `h1_full_auto` | `h2_confirm_high_risk` | `h3_equal_partner` | `h4_co_design` | `h5_human_led`
- `task.kind`:
  - `refactor` (`source_language`: `rust|python|type_script|c|cpp|go|java|wasm_wat`, `target_language`, `preserve_behavior`, `target_modules`)
  - `codegen` (`target_language`, `crate_kind`: `library|binary|wasm_sandbox`, `entry_interface`)
  - `algorithm_synthesis` (`input_signature`, `output_signature`, `target_runtime`: `{ "kind": "native_rust" }` or `{ "kind": "wasmtime_sandbox", "fuel_limit": 100000 }`)
- `constraints`: tagged by `"kind"` (`zero_unsafe`, `allow_unsafe_ffi_only`, `no_panic_in_lib`, `no_heap_alloc`, `dynamic_collections_required`, `zero_copy_borrowing`, `shared_mutable_across_threads`, `single_threaded_only`, `parallel_execution_required`, `deterministic_output`, `preserve_public_abi`, `breaking_abi_allowed`, `max_binary_size_kb`, `max_latency_ms`, `min_throughput_ops_per_sec`, `max_dependencies`, `custom`)
- `pipeline`: tagged by `"step"` (`parse_input`, `validate_schema`, `normalize_data`, `transform`, `cache_result`, `serialize_output`, `verify_contract`)
- `acceptance`: tagged by `"predicate"` (`cargo_check_clean`, `clippy_clean`, `unit_tests_pass`, `property_tests_pass`, `zero_unwrap_in_lib`, `wasm_exec_equals`, `compile_latency_under_ms`)

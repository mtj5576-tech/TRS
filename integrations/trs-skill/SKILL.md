---
name: trs-intent-compiler
description: Use the TRS Intent Compiler (L0 llguidance/SAP, L1 Salsa+Egglog, L2 rustc metadata + syn AST policy + Wasmtime StoreLimits sandbox, L3 Kani/Verus formal channel, unified acceptance runner, and stateful Treefinement search) to compile natural-language refactoring and code-generation requests into verified IntentContracts, detect underspecified assumptions and algebraic conflicts, verify Rust/Wasm/formal artifacts, and archive execution trajectories.
---

# TRS Intent Compiler Agent Skill

TRS (Translational Reasoning System) compiles ambiguous software refactoring, code generation, and algorithm synthesis requests into strongly typed, algebraically analyzed, and deterministically verified `IntentContract` pipelines.

## Mandatory Execution Workflow

1. **Parse Contract (L0 SAP)** — `trs_parse_contract` (`trs parse <file>`)
   - Recover raw JSON/markdown/JSONC/single-quoted drafts (handling multi-block markdown, URLs in single quotes, and escaped apostrophes) into a strict `IntentContract`.
2. **Check Underspecified Assumptions (H1–H5 Gate)** — `trs_check_assumptions` (`trs check-assumptions <file>`)
   - Isolate untracked implicit gaps (`p \ s`) without double-counting tracked assumptions; stop and clarify whenever `can_proceed_automatically == false`.
3. **Analyze Constraints & Simplify Pipeline (L1 Salsa + Egglog)** — `trs_analyze_contract` (`trs analyze <file>`)
   - Run Salsa incremental memoized queries and Egglog Datalog/E-graph saturation via typed AST commands; resolve blocking conflicts and adopt the simplified pipeline.
4. **Compile Grammar (L0 llguidance)** — `trs_compile_grammar` (`trs grammar`)
   - Compile `IntentContract` JSON Schema or 4-backtick CRLF/LF-compatible contract Lark grammar with L0 syntactic pre-filters (offline validation via `llguidance` byte tokenizer; exportable for inference backends).
5. **Export Typed WIT Interface** — `trs_export_wit` (`trs wit <file>`)
   - Export sanitized WebAssembly Interface Types (`.wit`) mapped from Rust/domain signatures.
6. **Verify Artifacts & Unified Acceptance (L2 Verifier)**
   - `trs_verify_rust` (`trs verify-rust`): Timeout-guarded `rustc --emit=metadata` or `cargo check/clippy/test` with `syn` AST policy scanning across single files and Cargo `src/**/*.rs` (catching Rust 2024 `unsafe async/const fn`, `#[unsafe(no_mangle)]`, UFCS `Option::unwrap`, and `panic!`/`todo!`/`unimplemented!`/`unreachable!`), plus `--deny-warnings` and Cranelift nightly preflight checks.
   - `trs_verify_wasm` (`trs verify-wasm`): Wasmtime Cranelift sandbox with zero imports, fuel metering, `StoreLimits` linear memory/table caps, and split `compile_us`/`exec_us`/`total_us` timings.
   - `trs_verify_contract` (`trs verify-contract`): Executes every `AcceptancePredicate` declared in an `IntentContract` end-to-end.
   - `trs_treefinement_step` (`trs treefinement`): Stateful `RepairTree` candidate scoring and automatic regression backtracking.
7. **Formal Verification Channel (L3 Kani / Verus)** — `trs_verify_formal` (`trs verify-formal`)
   - Synthesize Kani/Verus harnesses, execute native provers when installed, or run timeout-guarded bounded fallback while honestly reporting `formally_proven: false` if native provers are absent.
8. **Record Experience & Offline RSI Evolution** — `trs_record_experience` + `scripts/trs_evolve.py`
   - Persist `ExperienceRecord` JSONL trajectories strictly inside the configured workspace root boundary.

## Security & Trust Boundaries

- **Cargo Host Execution**: Running `cargo check`, `cargo clippy`, or `cargo test` on an untrusted project executes its `build.rs` scripts and procedural macros on the host. Isolate untrusted repositories inside a container/VM or restrict checks to `rustc --emit=metadata` on isolated source files.
- **Wasmtime Sandbox**: Enforces zero host imports, deterministic instruction fuel, and `StoreLimits` (16 MiB default memory cap, 10,000 table elements, trap on grow failure).
- **Experience Log Boundary**: `trs_record_experience` rejects `..` path traversal and paths outside `TRS_WORKSPACE_ROOT` / cwd.

## MCP Tool Reference (11 Tools)

| MCP Tool | Layer | Responsibility |
| --- | --- | --- |
| `trs_parse_contract` | L0 SAP | Recover and validate raw JSON/markdown into canonical `IntentContract` |
| `trs_check_assumptions` | L0/IR | Isolate untracked specification gaps and H1–H5 blocking questions |
| `trs_analyze_contract` | L1 Salsa+Egglog | Incremental query + typed-AST Egglog conflict reasoning & simplification |
| `trs_compile_grammar` | L0 llguidance | Compile JSON Schema / contract Lark grammar & offline byte-level check |
| `trs_export_wit` | IR/WIT | Export sanitized, type-mapped `.wit` contract and sandbox world |
| `trs_verify_rust` | L2 rustc/syn | Timeout-guarded Rust check + `syn` AST `unsafe`/panic policy scan |
| `trs_verify_wasm` | L2 Wasmtime | Zero-import fuel + `StoreLimits` WAT sandbox with split timings |
| `trs_verify_formal` | L3 Kani/Verus | Synthesize & execute Kani/Verus harnesses with honest fallback |
| `trs_verify_contract` | L2 Acceptance | Unified executor for all `IntentContract.acceptance` predicates |
| `trs_treefinement_step` | L2 Repair | Stateful `RepairTree` frontier selection and regression backtracking |
| `trs_record_experience` | RSI Log | Workspace-confined `ExperienceRecord` JSONL trajectory logging |

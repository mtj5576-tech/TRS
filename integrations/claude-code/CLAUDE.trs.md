# TRS Intent Compiler Protocol (Claude Code)

Import this snippet into your repository's `CLAUDE.md` (or reference it via `@integrations/claude-code/CLAUDE.trs.md`) alongside `.mcp.json`.

## Setup

1. Build and install the `trs` binary on `PATH` (`cargo install --path crates/trs-cli`).
2. Copy `integrations/claude-code/.mcp.json` to your project root as `.mcp.json` (or merge its `trs-intent-compiler` entry into existing `.mcp.json`).
3. Verify the MCP server is registered with `claude mcp list`.

## Mandatory Compiler Workflow

For software refactoring, cross-language porting, safety-critical Rust codegen, or WebAssembly algorithm synthesis, execute the TRS pipeline in strict order:

1. **`trs_parse_contract`** — Draft an `IntentContract` JSON object from the user's request and normalize/validate it through L0 Schema-Aligned Parsing (SAP).
2. **`trs_check_assumptions`** — Run Astrogator-style underspecification detection under the contract's `agency_level` (`h1_full_auto` .. `h5_human_led`).
   - If `can_proceed_automatically` is `false`, **stop** and ask the user every question in `blocking_questions` before writing or modifying code.
3. **`trs_analyze_contract`** — Run L1 Salsa incremental analysis and Egglog equality saturation.
   - If blocking constraint conflicts exist (e.g., `no_heap_alloc` vs `dynamic_collections_required`, `single_threaded_only` vs `parallel_execution_required`, `preserve_public_abi` vs `breaking_abi_allowed`), **stop** and resolve the contradiction with the user.
   - Surface warnings (e.g., `zero_copy_borrowing` + `shared_mutable_across_threads`) and follow the simplified pipeline output.
4. **`trs_compile_grammar`** — Compile the `IntentContract` JSON Schema or contract-specific Lark grammar via `llguidance` to lock structural and policy boundaries.
5. **`trs_export_wit`** (when targeting Wasm/polyglot interfaces) — Export the `.wit` interface contract and sandbox world.
6. **`trs_verify_rust` / `trs_verify_wasm`** — Verify every generated artifact deterministically:
   - Rust: `rustc --emit=metadata` JSON diagnostics + `zero_unsafe`/`zero_unwrap_in_lib` policy scans; iterate until `passed == true`.
   - Wasm (WAT): Wasmtime Cranelift fuel-metered zero-import execution; confirm exact expected output and zero traps.
7. **`trs_record_experience`** — Append the structured `ExperienceRecord` to `.trs/experience.jsonl` after verification completes.

## CLI Equivalent

If MCP tools are disabled in a headless session, execute the identical flow via `trs`:

```bash
trs parse contract.json
trs analyze contract.json
trs verify-rust src/lib.rs --forbid-unsafe --forbid-unwrap
trs verify-wasm kernel.wat --fn fib --args 10 --expected 55 --fuel 100000
trs bench benchmarks/trs-bench
```

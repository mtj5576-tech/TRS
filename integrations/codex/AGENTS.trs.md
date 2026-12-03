# TRS Intent Compiler Protocol (Codex CLI)

Append this section to your repository's `AGENTS.md` and merge `integrations/codex/config.trs.toml` into `~/.codex/config.toml` (or `.codex/config.toml`).

## Prerequisites

- Install `trs` onto `PATH` (`cargo install --path crates/trs-cli`) or set `command` in `config.toml` to the absolute path of `target/release/trs`.
- Optional: copy `integrations/trs-skill` into your Codex skills directory so the `trs-intent-compiler` skill auto-activates.

## Required TRS Execution Order

Before refactoring existing modules, porting across languages, generating Rust crates, or synthesizing WebAssembly kernels, follow this exact sequence:

1. **Parse (`trs_parse_contract`)**: Convert natural-language intent into a validated `IntentContract` via L0 Schema-Aligned Parsing (SAP).
2. **Assumptions Check (`trs_check_assumptions`)**: Audit implicit assumptions (`p \ s`) against the contract's `agency_level` (`h1_full_auto` through `h5_human_led`).
   - Do **not** proceed to code edits when `can_proceed_automatically` is `false`; ask the user to resolve all `blocking_questions`.
3. **Algebraic Analysis (`trs_analyze_contract`)**: Run L1 Salsa + Egglog saturation to detect constraint contradictions, surface warnings, and simplify redundant consecutive pipeline stages.
   - Halt on blocking conflicts until the user picks a consistent constraint set.
4. **Grammar Compilation (`trs_compile_grammar`)**: Compile `llguidance` JSON Schema or contract-tailored Lark grammar constraints.
5. **WIT Export (`trs_export_wit`, optional)**: Emit WebAssembly Interface Types `.wit` definitions for sandboxed or cross-language contracts.
6. **Deterministic Verification (`trs_verify_rust` / `trs_verify_wasm`)**:
   - Rust code must pass `rustc --emit=metadata` with zero errors and obey declared `zero_unsafe` / `no_panic_in_lib` / `zero_unwrap_in_lib` policies.
   - WAT code must pass Wasmtime Cranelift execution under the declared `fuel_limit` with zero traps and exact expected return value.
7. **Archive Trajectory (`trs_record_experience`)**: Record outcome metrics (`sap_repairs_count`, `conflicts_detected`, `verification_rounds`, `passed`, `elapsed_ms`, `lessons`) to `.trs/experience.jsonl`.

## Direct CLI Usage

```bash
trs parse contract.json
trs analyze contract.json
trs verify-rust path/to/lib.rs --forbid-unsafe --forbid-unwrap
trs verify-wasm path/to/kernel.wat --fn gcd --args 48,18 --expected 6 --fuel 50000
trs bench benchmarks/trs-bench
trs init-agent --target codex
```

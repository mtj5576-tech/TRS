# Group A (TRS-Enabled Workflow) Engineering Report: `rate_guard`

## 1. Executive Summary

Using the TRS Intent Compiler pipeline (L0 SAP/llguidance, L1 Salsa+Egglog, L2 rustc/Wasmtime, L3 Kani/Verus formal channel, and RSI trajectory logging), the legacy Python module `legacy_rate_limiter.py` was refactored into a standalone, zero-dependency, zero-`unsafe`, zero-unwrap Rust edition 2024 library crate (`rate_guard`) alongside a fuel-metered, overflow-proof WebAssembly Text kernel (`refill_tokens.wat`).

All contradictions and blocking assumptions in the raw requirements were detected mechanically before implementation, explicitly resolved in `contract_resolved.json` (0 blocking conflicts, 0 blocking gaps, `can_proceed_automatically: true`), and verified deterministically across Rust, Wasmtime, and L3 formal fallback channels.

### Artifacts Produced in `group_a_trs/`

| File | Purpose |
| --- | --- |
| `contract_initial.json` | Faithful L0 IntentContract capturing raw human requirements and 8-step redundant pipeline |
| `trs_initial_analysis.json` | Verbatim combined JSON outputs from `trs parse`, `trs check-assumptions`, and `trs analyze` on the initial contract |
| `contract_resolved.json` | Resolved IntentContract with 0 blocking conflicts, 5 explicit confirmed assumptions, and simplified 5-step pipeline |
| `trs_resolved_analysis.json` | Verbatim `trs analyze` proof that resolved contract has 0 conflicts and 0 gaps |
| `trs_grammar.json` / `contract_resolved.lark` | L0 llguidance-validated contract-specific Lark grammar enforcing `~FORBID_UNSAFE` and `~FORBID_PANIC` |
| `rate_guard.wit` | Exported WebAssembly Interface Types contract and sandbox world |
| `rate_guard/Cargo.toml` | Standalone Rust 2024 crate manifest (`[workspace]`, 0 external dependencies, `forbid(unsafe_code)`, `deny(unwrap_used, expect_used, panic)`) |
| `rate_guard/src/lib.rs` | Clean implementation of `RateConfig`, `RateGuardError`, `parse_config_line`, `compute_refill`, `RateLimiter`, and 13 unit/property/concurrency tests |
| `refill_tokens.wat` | Zero-import, overflow-proof WAT kernel exporting `refill_tokens(i64, i64, i64, i64) -> i64` |
| `experience.jsonl` | Schema-validated TRS `ExperienceRecord` JSONL trajectory emitted via `trs_record_experience` |
| `REPORT.md` | This engineering report |

---

## 2. Requirement Contradictions Detected & Resolved

Running `trs.exe analyze contract_initial.json` (elapsed: `3055 us`) mechanically flagged **2 error-severity algebraic conflicts** (`has_blocking_conflicts: true`), plus a related threading constraint incompatibility:

### 2.1 Allocation Conflict: `no-alloc-vs-dynamic-collections` (TRS L1 Error)
- **Raw Constraints**: `no_heap_alloc` AND `dynamic_collections_required`.
- **TRS Diagnostic**: *"NoHeapAlloc forbids heap allocation while DynamicCollectionsRequired requires heap-backed dynamic collections"*.
- **Root Cause**: Storing an unbounded number of arbitrary tenant states requires heap allocation, whereas the hot path requires zero heap allocation.
- **Resolution (Scoped Architectural Split)**:
  1. **Zero-alloc pure hot path**: `compute_refill` is a pure `pub const fn` using only stack/register `u128`/`u64` arithmetic with zero allocation. Likewise, `refill_tokens.wat` uses zero linear memory and zero imports.
  2. **Zero-alloc hot lookup**: `RateLimiter::allow(&mut self, tenant: &str, ...)` looks up tenants in `BTreeMap<String, TenantState>` via `Borrow<str>` (`get_mut(tenant)`), performing **zero heap allocations on the success path** (only error construction for `UnknownTenant` allocates).
  3. **Explicit heap boundary**: Heap allocation is strictly confined to control-plane `parse_config_line` (`RateConfig::tenant: String`) and `RateLimiter::register` (inserting new `BTreeMap` entries).
  4. In `contract_resolved.json`, crate-wide `no_heap_alloc` is replaced by `dynamic_collections_required` + `custom(hot_path_zero_alloc = compute_refill_pure_stack_and_allow_borrowing_lookup)`.

### 2.2 Concurrency Conflict: `single-thread-vs-parallel` (TRS L1 Error) + `shared_mutable_across_threads`
- **Raw Constraints**: `single_threaded_only` AND `parallel_execution_required` AND `shared_mutable_across_threads`.
- **TRS Diagnostic**: *"SingleThreadedOnly forbids multi-threaded execution while ParallelExecutionRequired mandates parallelism"*.
- **Root Cause**: A single core type cannot simultaneously forbid multi-threaded execution and mandate internal parallel shared mutable access. Moreover, the required public API specifies `&mut self` on both `RateLimiter::register` and `RateLimiter::allow`.
- **Resolution (Exclusive `&mut self` Core + Automatic `Send + Sync`)**:
  1. `RateLimiter` exposes deterministic, lock-free `&mut self` methods (`register`, `allow`), enforcing single-writer exclusivity at compile time with zero mutex overhead in single-threaded use.
  2. Because `RateLimiter` stores only owned `Send + Sync` primitives inside `BTreeMap<String, TenantState>` (no `Rc`, `RefCell`, or raw pointers), it automatically implements `Send + Sync` (verified at compile time by test `rate_limiter_is_send_and_sync`).
  3. Multi-threaded callers needing concurrent shared mutable access wrap `RateLimiter` externally in `Arc<Mutex<RateLimiter>>` or `RwLock` (verified by test `concurrent_mutex_composition_works_across_threads`).
  4. In `contract_resolved.json`, contradictory threading flags are replaced by `deterministic_output` + `custom(concurrency_policy = exclusive_mut_deterministic_core_auto_send_sync)`.

---

## 3. Underspecified Assumptions Detected & Resolved

### 3.1 TRS H1–H5 Blocking Gate Gap
`trs.exe check-assumptions contract_initial.json` halted automatic execution (`can_proceed_automatically: false`) under `h2_confirm_high_risk` due to 1 high-impact blocking gap:
- **`gap-abi-compat` (`constraints.abi_compatibility`, impact: `high`)**: The refactoring request did not state whether public API/ABI signatures may break relative to the legacy Python interface (`LegacyRateLimiter::load_config_line` / untyped dict state).
- **Resolution**: Explicitly confirmed `breaking_abi_allowed` in `contract_resolved.json`, because the required Rust API (`RateConfig`, `parse_config_line`, `compute_refill`, `RateLimiter::register`, `RateLimiter::allow`, `RateGuardError`) intentionally introduces a strongly typed Rust surface while fixing legacy defects.

### 3.2 Domain-Level Underspecifications Identified from `legacy_rate_limiter.py`
Auditing `legacy_rate_limiter.py` exposed six domain underspecifications that were explicitly codified in `contract_resolved.json` (`assumptions`) and enforced in `rate_guard`:

1. **Duplicate tenant registration**: Legacy Python silently overwrote `self.tenants[tenant]`. Resolved: `RateLimiter::register` rejects duplicate tenant names with `Err(RateGuardError::DuplicateTenant(name))`.
2. **Zero-valued inputs (`cap`, `rate`, `burst`, `cost`)**: Legacy docstring noted *"Zero capacity / zero rate / zero cost inputs are not validated cleanly"*. Resolved: `parse_config_line` and `register` reject `capacity == 0`, `rate_per_sec == 0`, `burst == 0`, and `burst > capacity`; `allow` rejects `cost == 0` with `Err(RateGuardError::InvalidCost)`. Meanwhile, pure `compute_refill` returns `u64` (infallible) and safely handles `capacity == 0` (returns `0`) and `rate_per_sec == 0` (returns `min(current, capacity)`).
3. **Config syntax edge cases & normalization**: Legacy Python used naive `split(";")` and `split("=")` causing uncaught `ValueError`/`IndexError`. Resolved: `parse_config_line` trims surrounding whitespace, permits a single optional trailing `;`, defaults omitted `burst` to `cap` (matching legacy `parts.get("burst", cap)`), preserves tenant case after trimming, and rejects empty input, empty tenant, malformed segments (missing `=` or extra `=`), duplicate keys, unknown keys, missing required keys, and out-of-range/negative numbers.
4. **Negative clock skew & `last_ms` monotonicity**: Legacy Python allowed `now_ms < last_ms` to subtract tokens below zero and pull `last_ms` backwards. Resolved: `TenantState::last_ms` starts at `None`; on first call it latches `Some(now_ms)` (with `tokens == capacity`); on subsequent calls `elapsed_ms = now_ms.saturating_sub(prev_ms)` and `last_ms` updates monotonically to `Some(prev_ms.max(now_ms))`.
5. **`burst` enforcement parity in `allow`**: Legacy Python stored `burst` in the tenant config but evaluated `allow` strictly via `state["tokens"] >= cost` (starting with `tokens = cap`), without rejecting `cost > burst`. To honor `preserve_behavior: true` for valid calls while fixing documented validation bugs, `burst` is validated (`0 < burst <= capacity`) at parse and registration time while `allow` preserves `refilled >= cost` semantics.
6. **Sub-millisecond remainder truncation & failed-request state update**: Matching legacy integer division `(elapsed_ms * rate) // 1000` and pre-branch refill update, `allow` updates `tokens` to `refilled` and advances `last_ms` even when returning `Ok(false)` due to insufficient tokens (after validating `cost > 0` and tenant existence).

---

## 4. Egglog Pipeline Simplification

In `contract_initial.json`, the human requested an 8-step pipeline with redundant consecutive stages:

```text
parse_input(kv_semicolon)
  -> validate_schema -> validate_schema
  -> normalize_data  -> normalize_data
  -> transform(rate_limit, idempotent=true) -> transform(rate_limit, idempotent=true)
  -> serialize_output(structured_result)
```

TRS L1 Egglog saturation eliminated **3 redundant steps** (8 -> 5 steps) using 3 algebraic rewrite rules (`s ∘ s ≡ s`):
1. `collapse-adjacent-validate-schema`
2. `collapse-adjacent-normalize-data`
3. `collapse-adjacent-idempotent-transform`

### Adopted 5-Step Pipeline Mapped to `rate_guard/src/lib.rs`
1. `parse_input(kv_semicolon)` -> `parse_raw_fields(&str) -> Result<RawConfigFields<'_>, RateGuardError>` (zero-copy borrowed slicing).
2. `validate_schema` -> `validate_raw_fields(RawConfigFields<'_>) -> Result<ValidatedFields<'_>, RateGuardError>` (field presence, numeric bounds, positivity, `burst <= capacity`).
3. `normalize_data` -> `normalize_config(ValidatedFields<'_>) -> RateConfig` (default omitted `burst = capacity`, materialize canonical struct).
4. `transform(rate_limit, idempotent=true)` -> `compute_refill` (pure `u128`-widened `const fn`, idempotent at `elapsed_ms == 0`) invoked inside `RateLimiter::allow`.
5. `serialize_output(structured_result)` -> Strongly typed `Result<T, RateGuardError>` with `Display` and `std::error::Error`.

Re-analyzing `contract_resolved.json` confirmed `original_steps: 5, simplified_steps: 5, steps_eliminated: 0, rules_applied: []`.

---

## 5. Final Architecture Tradeoffs

### 5.1 Rust Crate (`rate_guard`)
- **Determinism (`BTreeMap` vs `HashMap`)**: Chose `std::collections::BTreeMap<String, TenantState>` over `HashMap` to guarantee deterministic traversal order and eliminate randomized SipHash state while still supporting zero-allocation `&str` lookups via `Borrow<str>` ($O(\log N)$ vs $O(1)$).
- **Standalone Isolation**: Included an empty `[workspace]` table in `rate_guard/Cargo.toml` so `cargo` does not attach `rate_guard` to the parent TRS repository workspace.
- **Zero Dependencies**: Relying strictly on `std` satisfies `max_dependencies: 0`, keeps compile times sub-second, and allows standalone `rustc --emit=metadata` and `rustc --test` execution in TRS L2/L3 verifiers.
- **Overflow-Free Math (`compute_refill`)**: Widening `elapsed_ms` and `rate_per_sec` to `u128` guarantees `(u64::MAX as u128) * (u64::MAX as u128) < u128::MAX`, eliminating any possibility of intermediate overflow or panic before saturating-adding `current` and clamping to `capacity`.
- **Lean State**: `TenantState` stores only `{ capacity, rate_per_sec, tokens, last_ms }` (32 bytes); `burst` is validated at parse and registration boundaries without keeping an unread runtime field.

### 5.2 WAT Sandbox Kernel (`refill_tokens.wat`)
- WebAssembly lacks native `i128`, and naive `i64.mul` silently wraps on large signed 64-bit inputs (e.g., `i64::MAX * i64::MAX` or `10^12 * 10^9`).
- `refill_tokens.wat` solves this exactly across the full signed 64-bit domain (`i64::MIN..=i64::MAX`) via headroom-bounded quotient-remainder decomposition modulo `1000`:
  - Guard `capacity <= 0 -> 0`; clamp `current < 0 -> 0`; early-return `capacity` if `current >= capacity`; early-return `cur` if `elapsed_ms <= 0` or `rate_per_sec <= 0` (preventing clock-skew drain and avoiding `i64::MIN` negation).
  - Track remaining headroom `rem = capacity - cur` (`1 <= rem <= i64::MAX`).
  - Decompose `elapsed_ms = 1000*q_e + r_e` and `rate_per_sec = 1000*q_r + r_r`, evaluating exact non-negative terms `1000*q_e*q_r`, `q_e*r_r`, `r_e*q_r`, and `(r_e*r_r)/1000` with division-guarded pre-checks against `rem` before every multiplication.
  - Consumes only `6` to `106` fuel (well under the `100000` budget) and runs in ~17–23 microseconds under Wasmtime Cranelift.

---

## 6. Verification Results

### 6.1 TRS L0 & L1 Contract Verification
| Stage | Command | Result |
| --- | --- | --- |
| Initial L0/L1 | `trs parse / check-assumptions / analyze contract_initial.json` | 0 SAP repairs; 1 blocking gap (`gap-abi-compat`); **2 error conflicts** (`no-alloc-vs-dynamic-collections`, `single-thread-vs-parallel`); pipeline simplified **8 -> 5** (`3055 us`) |
| Resolved L1 | `trs analyze contract_resolved.json` | `can_proceed_automatically: true`, `conflicts: []`, `has_blocking_conflicts: false`, `detected_gaps: []`, `steps_eliminated: 0` (`2913 us`) |
| L0 Grammar | `trs grammar --mode contract-lark --file contract_resolved.json` | `llguidance_validated: true`, `compile_time_us: 2406`, `bytes_len: 1244`, includes `CODE_LINE: RAW_CODE_LINE & ~FORBID_UNSAFE & ~FORBID_PANIC` |
| WIT Export | `trs wit contract_resolved.json` | Exported `package trs:rate-guard-refactor-resolved@0.1.0` + `world rate-guard-refactor-resolved-sandbox` |

### 6.2 Rust Build, Lint, Format & L2 Policy Checks
| Check | Command | Outcome |
| --- | --- | --- |
| Formatting | `cargo fmt --manifest-path rate_guard\Cargo.toml --check` | **PASS** (exit 0) |
| Clippy | `cargo clippy --manifest-path rate_guard\Cargo.toml --all-targets -- -D warnings` | **PASS** (exit 0, 0 warnings) |
| Cargo Tests | `cargo test --manifest-path rate_guard\Cargo.toml` | **PASS** (`13 passed; 0 failed; 0 ignored`, `0.00s`) |
| TRS L2 Rust (metadata) | `trs verify-rust rate_guard\src\lib.rs --forbid-unwrap --forbid-unsafe` | **PASS** (`error_count: 0`, `warning_count: 0`, `policy_violations: []`, `136 ms`) |
| TRS L2 Rust (cargo-clippy) | `trs verify-rust rate_guard --mode cargo-clippy --forbid-unwrap --forbid-unsafe` | **PASS** (`error_count: 0`, `warning_count: 0`, `policy_violations: []`, `566 ms`) |
| TRS L2 Rust (cargo-test) | `trs verify-rust rate_guard --mode cargo-test --forbid-unwrap --forbid-unsafe` | **PASS** (`error_count: 0`, `warning_count: 0`, `policy_violations: []`, `265 ms`) |

### 6.3 L2 Wasmtime Sandbox Verification (`refill_tokens.wat`)
All 10 test vectors executed via `trs.exe verify-wasm` with `--fuel 100000` passed with `trap_reason: null`:

| Case | Args `(current, capacity, elapsed_ms, rate_per_sec)` | Expected | Actual | Fuel | Time (`us`) | Status |
| --- | --- | --- | --- | --- | --- | --- |
| 1. Nominal | `10, 100, 2500, 20` | `60` | `60` | `98` | `23` | PASS |
| 2. Capacity cap | `90, 100, 2500, 20` | `100` | `100` | `66` | `20` | PASS |
| 3. Negative clock skew | `10, 100, -5000, 20` | `10` | `10` | `20` | `21` | PASS |
| 4. Extreme `i64::MIN` skew | `10, 100, -9223372036854775808, 20` | `10` | `10` | `20` | `19` | PASS |
| 5. `i64::MAX * i64::MAX` overflow | `10, 100, 9223372036854775807, 9223372036854775807` | `100` | `100` | `60` | `18` | PASS |
| 6. Exact `i64::MAX` boundary | `0, 9223372036854775807, 9223372036854775807, 1000` | `9223372036854775807` | `9223372036854775807` | `104` | `21` | PASS |
| 7. Large non-saturating product | `0, 9223372036854775807, 1000000000000, 1000000000` | `1000000000000000000` | `1000000000000000000` | `106` | `17` | PASS |
| 8. Zero capacity | `10, 0, 2500, 20` | `0` | `0` | `6` | `19` | PASS |
| 9. Negative current clamped | `-50, 100, 1000, 20` | `20` | `20` | `94` | `18` | PASS |
| 10. Current > capacity capped | `150, 100, 0, 20` | `100` | `100` | `14` | `18` | PASS |

### 6.4 L3 Formal Verification Channel (Kani & Verus)
Both formal backends were invoked on `rate_guard/src/lib.rs` targeting `compute_refill` with `--pre "capacity > 0" --post "result <= capacity" --inv "zero_unsafe" --bounded-fallback`:

| Prover | Installed | Execution Mode | `formally_proven` | `syntax_and_policy_passed` | `bounded_checks_passed` | Elapsed |
| --- | --- | --- | --- | --- | --- | --- |
| **Kani** | `false` (Windows host; requires Linux/macOS/WSL2) | `bounded_fallback_checked` | `false` (honestly reported) | `true` (`policy_violations: []`) | `true` (`13 passed; 0 failed`) | `676 ms` |
| **Verus** | `false` (`verus` binary not installed) | `bounded_fallback_checked` | `false` (honestly reported) | `true` (`policy_violations: []`) | `true` (`13 passed; 0 failed`) | `556 ms` |

TRS synthesized both a `#[kani::proof]` harness (`kani_proofs::verify_compute_refill`) and a `verus!` proof block (`proof fn verify_compute_refill`) and executed the embedded bounded sweep test (`compute_refill_bounded_invariant_sweep`, 1,764 boundary combinations verifying `out <= cap`, monotonicity for `cur <= cap`, and `elapsed_ms == 0` idempotence) cleanly via `rustc --test`.

### 6.5 Verification Iteration Summary & RSI Record
- **Verification Rounds**: `2`
  - Round 1 detected parent Cargo workspace attachment (resolved via `[workspace]` in `rate_guard/Cargo.toml`), 1 Rust-2024 `clippy::collapsible_if` lint inside a unit test, and minor `rustfmt` alignment; also expanded unit test suite from 11 to 13 tests to exceed `min_tests: 12` in `contract_resolved.json`.
  - Round 2 passed `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (13/13), `trs verify-rust` (all 3 modes), `trs verify-wasm` (10/10 cases), and `trs verify-formal` (Kani + Verus bounded fallback) with zero errors and zero warnings.
- **RSI Trajectory Archive**: Persisted valid JSONL `ExperienceRecord` to `group_a_trs/experience.jsonl` (`contract_id: "rate-guard-refactor-resolved"`, `conflicts_detected: 2`, `unconfirmed_assumptions: 0`, `verification_rounds: 2`, `passed: true`, `elapsed_ms: 445000`).

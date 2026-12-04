# Group B Baseline Report: `rate_guard` and `refill_tokens.wat`

## 1. Executive Summary

The legacy Python prototype (`shared/legacy_rate_limiter.py`) was refactored into a standalone, zero-dependency Rust edition 2024 library crate (`rate_guard`) and an overflow-safe WebAssembly 1.0 MVP text kernel (`refill_tokens.wat`).

Created deliverables inside `experiments/ab_eval/group_b_baseline/`:
- `rate_guard/Cargo.toml` — standalone crate manifest (`[workspace]`, edition `2024`, zero dependencies, `unsafe_code = "forbid"`, strict Clippy lints denying `unwrap_used`, `expect_used`, and `panic`).
- `rate_guard/src/lib.rs` — crate entry point, `#![forbid(unsafe_code)]`, public API exports, and runnable doctest.
- `rate_guard/src/error.rs` — structured `RateGuardError` enum (`Display` + `std::error::Error`).
- `rate_guard/src/config.rs` — `RateConfig`, `parse_config_line`, `normalize_config`, `validate_config`, and `serialize_config`.
- `rate_guard/src/limiter.rs` — zero-heap-allocation `compute_refill`, `RateLimiter`, and internal unit tests.
- `rate_guard/src/concurrent.rs` — explicit `Send + Sync` wrapper `ConcurrentRateLimiter`.
- `rate_guard/tests/integration_tests.rs` — 10 integration tests covering API parity, edge cases, pipeline idempotence, concurrency token conservation, and exhaustive 38,416-case WAT overflow differential checks.
- `refill_tokens.wat` — WebAssembly 1.0 MVP kernel exporting `refill_tokens(i64, i64, i64, i64) -> i64`.
- `REPORT.md` — this technical report.

---

## 2. Requirement Contradictions Detected and Resolved

### Contradiction 1: `no_heap_alloc` vs. `dynamic_collections_required` (and `RateConfig.tenant: String`)
- **Conflict**: Requiring zero heap allocation globally (`no_heap_alloc`) is mutually exclusive with dynamically storing an unbounded, arbitrary number of new tenant states (`dynamic_collections_required`). Additionally, the mandatory public API struct `RateConfig` owns `pub tenant: String`, which inherently heap-allocates during config parsing and tenant creation.
- **Resolution (Control-Plane vs. Data-Plane Separation)**:
  - **Hot path / data plane (`compute_refill`, `RateLimiter::allow`, `RateLimiter::available_tokens`)**: strictly **zero heap allocations** for all registered tenants. `compute_refill` uses only stack/register `u64`/`u128` arithmetic; `allow` looks up `tenant: &str` via `BTreeMap::get_mut` (`String: Borrow<str>`) and updates `TenantState` in place. `ZeroCost` errors also allocate nothing.
  - **Cold path / control plane (`parse_config_line`, `RateLimiter::register`, `serialize_state`, diagnostic `TenantNotFound` error string)**: dynamically allocates via `BTreeMap<String, TenantState>` and `String` to support arbitrary new tenants without fixed compile-time capacity limits.

### Contradiction 2: `single_threaded_only` vs. `parallel_execution_required` / `shared_mutable_across_threads`
- **Conflict**: Guaranteeing deterministic single-threaded execution (`single_threaded_only`) directly contradicts concurrent shared mutable access across threads (`parallel_execution_required` / `shared_mutable_across_threads`). Beyond Rust's aliasing-XOR-mutability rule, concurrent calls to `allow` across multiple threads depend on OS scheduling and lock acquisition order, which breaks single-threaded determinism whenever threads contend for tokens or submit out-of-order timestamps.
- **Resolution (Ownership-Separated Core + Explicit Synchronized Wrapper)**:
  - `RateLimiter` enforces exclusive mutable access (`&mut self`) with zero lock overhead and fully deterministic state transitions. It is `Send` (movable to an actor/shard thread) but intentionally has no interior mutability.
  - `ConcurrentRateLimiter` explicitly wraps `Mutex<RateLimiter>` (`Send + Sync`, zero `unsafe`) exposing `&self` methods (`register`, `allow`, `available_tokens`, `serialize_state`). Poisoned locks are converted into `Err(RateGuardError::LockPoisoned)` rather than panicking. Callers opt into cross-thread sharing explicitly while acknowledging schedule-dependent interleaving.

### Tension 3: Deterministic Execution vs. `HashMap` Seed Randomization and Wall-Clock Time
- **Conflict**: Standard `HashMap` uses per-process randomized `RandomState` seeds, yielding nondeterministic iteration and serialization order across executions. Similarly, reading ambient system clocks makes rate-limiter behavior irreproducible.
- **Resolution**:
  - Used `BTreeMap<String, TenantState>` for deterministic lexicographical ordering in `serialize_state()` without allocating a temporary sort buffer, while preserving zero-allocation `&str` hot-path lookups (`O(log N)`).
  - Kept `now_ms: u64` as an explicit caller-supplied timestamp (matching the required API), ensuring pure reproducibility for any given event stream.

### Tension 4: Zero `unsafe`, Zero `.unwrap()` / `.expect()` vs. Fallible Primitives and Overflow Traps
- **Conflict**: Standard idioms like `Mutex::lock().unwrap()`, unchecked slice indexing, and unchecked `i64` arithmetic in WebAssembly can panic or trap on adversarial inputs.
- **Resolution**:
  - Enforced `#![forbid(unsafe_code)]` plus Cargo lints denying `clippy::unwrap_used`, `clippy::expect_used`, and `clippy::panic` across both library and test targets.
  - Replaced all fallible conversions with `Result` propagation (`?`) or bounded `try_from(...).unwrap_or(...)` where bounds are mathematically proven.

---

## 3. Underspecified Assumptions and Legacy Bugs Identified

Analyzing `shared/legacy_rate_limiter.py` revealed 12 edge-case bugs or underspecified semantics:

1. **Unused `burst` field**: Legacy code parses `burst` (defaulting to `cap`) and stores it in tenant state, yet never reads it in `allow`. It is unspecified whether `burst` should cap single-request `cost`, add extra capacity above `cap`, set initial tokens, or act as metadata. Because `compute_refill` and `refill_tokens.wat` take only `(current, capacity, elapsed_ms, rate_per_sec)` without `burst`, `rate_guard` treats `capacity` as the bucket ceiling, preserves legacy `allow` parity (`state.tokens >= cost`), defaults omitted `burst` to `capacity`, and retains `burst` faithfully on `RateConfig`.
2. **Duplicate tenant registration**: Legacy `self.tenants[tenant] = ...` silently overwrites live tenant buckets (resetting consumed quota). `RateLimiter::register` rejects duplicates with `Err(RateGuardError::DuplicateTenant { tenant })` without modifying existing state.
3. **Duplicate keys in config lines**: Legacy `parts[k] = v` silently overwrites earlier keys on the same line. `parse_config_line` rejects duplicate keys with `Err(RateGuardError::DuplicateKey { key })`.
4. **Malformed syntax and unknown keys**: Empty lines, trailing or double semicolons, segments missing `=`, segments with multiple `=`, unknown keys, missing required fields (`tenant`, `cap`, `rate`), and invalid/negative/overflowing integers raised uncaught Python `ValueError`/`IndexError`/`KeyError` or were silently ignored. All now map to explicit `RateGuardError` variants.
5. **Zero `capacity`, zero `rate_per_sec`, zero `cost`**: Legacy docstring flags these as unvalidated edge cases. `rate_guard` enforces `capacity > 0` (`ZeroCapacity`), `rate_per_sec > 0` (`ZeroRate`), and `cost > 0` (`ZeroCost`) in both parsing/registration and `allow`.
6. **Negative clock skew (`now_ms < last_ms`) and watermark rewind**: Legacy Python computes negative `elapsed_ms`, draining tokens below zero, and overwrites `last_ms = now_ms` (which would also manufacture free tokens when the clock jumps back forward). `rate_guard` clamps backward deltas to `0` AND keeps `last_ms` as a monotonically non-decreasing watermark.
7. **Initial timestamp `last_ms = 0` vs. unobserved state**: Legacy initializes `last_ms = 0` with full bucket `tokens = cap`. `rate_guard` stores `last_ms: Option<u64>` (`None` until first `allow`), which matches legacy behavior on every `now_ms: u64` while cleanly distinguishing epoch `0` from "never observed".
8. **Sub-token integer division starvation**: In legacy code, polling faster than `1000 / rate_per_sec` ms yields `added = (elapsed_ms * rate) // 1000 == 0` while advancing `last_ms = now_ms`, permanently starving the bucket. `RateLimiter` tracks `carry_milli_tokens` in `0..1000` (reset to `0` whenever tokens hit `capacity`), matching `compute_refill` on whole-token intervals while eliminating high-frequency polling starvation.
9. **Fixed-width integer overflow**: Large `elapsed_ms * rate_per_sec` overflows 64-bit arithmetic. Rust uses `u128` intermediate arithmetic (`(u64::MAX)^2 + 999 < u128::MAX`); `refill_tokens.wat` uses an exact Euclidean modulo-1000 decomposition proven free of signed 64-bit overflow and division traps.
10. **Tenant identifier sanitization vs. case preservation**: Trimming surrounding whitespace matches legacy `strip()`. Case is preserved (not lowercased) to keep exact equality with parsed configs and `allow` lookups. Empty names, delimiters (`;`, `=`), and ASCII control characters are rejected so `serialize_config` always round-trips cleanly.
11. **Initial `current > capacity`**: Both `compute_refill` and `refill_tokens.wat` clamp `current` to `capacity`, matching legacy `min(cap, current + added)` when `elapsed_ms == 0`.
12. **Negative signed inputs in WAT (`i64`)**: `refill_tokens.wat` accepts signed `i64` parameters (including `i64::MIN`). Non-positive `capacity` returns `0`; negative `current` clamps to `0`; non-positive `elapsed_ms` or `rate_per_sec` returns clamped `current` before any division, preventing `i64.div_s` traps and token drain.

---

## 4. Pipeline Simplification

Requested 8-stage pipeline:
```text
parse config
  -> validate schema -> validate schema
  -> normalize data  -> normalize data
  -> rate-limit transform (idempotent) -> rate-limit transform (idempotent)
  -> serialize output
```

By algebraic idempotence (`f(f(x)) = f(x)`), the three immediately repeated idempotent passes collapse into a canonical **5-stage pipeline**:

```text
1. parse_raw_config       (syntax split, duplicate/unknown key checks, u64 parsing)
2. normalize_config       (idempotent: trim tenant whitespace, default burst = capacity)
3. validate_config        (idempotent: enforce non-empty/safe tenant, cap > 0, rate > 0)
4. rate-limit transform   (compute_refill / RateLimiter::allow)
5. serialize_config / serialize_state (deterministic canonical output; round-trips with stage 1)
```

**Design notes on ordering and idempotence**:
- Normalization runs before validation inside `parse_config_line` and `RateLimiter::register` so whitespace-only tenants (e.g., `"   "`) normalize to `""` and fail validation cleanly. Both `normalize_config` and `validate_config` are exported and verified individually idempotent.
- **Important domain caveat on stage 4**: Pure token refill/clamping at a fixed timestamp (`compute_refill(..., elapsed_ms = 0, ...)` and read-only `available_tokens(tenant, now_ms)`) is strictly idempotent. However, **token consumption** (`RateLimiter::allow` with `cost > 0`) is stateful and **not** idempotent — invoking `allow` twice for the same logical request debits `cost` twice unless callers deduplicate with an external request idempotency key.

---

## 5. Architecture and WAT Kernel Overflow Proof

### Rust Crate Design (`rate_guard`)
- **Zero external dependencies**: fast builds, minimal supply-chain surface, offline self-contained.
- **Module separation**: `error.rs` (error taxonomy), `config.rs` (parse/normalize/validate/serialize), `limiter.rs` (pure refill core + deterministic `RateLimiter`), `concurrent.rs` (`ConcurrentRateLimiter` mutex facade).
- **Required public API verified**:
  - `pub struct RateConfig { pub tenant: String, pub capacity: u64, pub rate_per_sec: u64, pub burst: u64 }` (`#[derive(Debug, Clone, PartialEq, Eq)]`)
  - `pub fn parse_config_line(line: &str) -> Result<RateConfig, RateGuardError>`
  - `pub fn compute_refill(current: u64, capacity: u64, elapsed_ms: u64, rate_per_sec: u64) -> u64`
  - `pub struct RateLimiter` with `new()`, `register(&mut self, cfg: RateConfig) -> Result<(), RateGuardError>`, `allow(&mut self, tenant: &str, now_ms: u64, cost: u64) -> Result<bool, RateGuardError>`

### WAT Sandbox Kernel (`refill_tokens.wat`)
After guarding `capacity <= 0 -> 0`, clamping `cur = max(0, current)`, checking `cur >= capacity -> capacity`, and guarding `elapsed_ms <= 0 || rate_per_sec <= 0 -> cur`, all active variables satisfy $0 \le \text{cur} < \text{capacity} \le 2^{63}-1$, $1 \le \text{rem} = \text{capacity} - \text{cur} \le 2^{63}-1$, and $1 \le e, r \le 2^{63}-1$.

Using Euclidean decomposition $e = 1000 q_e + m_e$ and $r = 1000 q_r + m_r$ ($0 \le m_e, m_r \le 999$):
$$\left\lfloor \frac{e \cdot r}{1000} \right\rfloor = 1000 q_e q_r + q_e m_r + q_r m_e + \left\lfloor \frac{m_e m_r}{1000} \right\rfloor$$

- $m_e m_r \le 999^2 = 998{,}001$ (safe).
- $q_r m_e, q_e m_r \le \lfloor (2^{63}-1)/1000 \rfloor \cdot 999 = 9{,}214{,}148{,}664{,}817{,}920{,}225 < 2^{63}-1$ (strictly fits in signed `i64`).
- Each term is subtracted from `rem` only if `< rem` (otherwise returning `capacity` immediately).
- For the quadratic term $1000 q_e q_r$ (when $q_e > 0$ and $q_r > 0$), $M = \lfloor \text{rem} / 1000 \rfloor$ satisfies $1000 q_e q_r > \text{rem} \iff q_e q_r > M \iff q_e > \lfloor M / q_r \rfloor$. When $q_e \le \lfloor M / q_r \rfloor$, both $q_e q_r$ and $1000 q_e q_r \le \text{rem} \le 2^{63}-1$ cannot overflow signed `i64`. Every divisor is strictly positive (`1000` or $q_r \ge 1$), so `i64.div_s` can never trap.

---

## 6. Verification Results

All commands were executed inside `experiments/ab_eval/group_b_baseline` with `rustc 1.100.1`, `cargo 1.100.1`, and `clippy 0.1.100`:

1. **Formatting check**:
   ```powershell
   cargo fmt --manifest-path rate_guard\Cargo.toml --check
   ```
   Result: exit code `0` (clean).

2. **Strict Clippy check** (`all`, `pedantic`, `unwrap_used = deny`, `expect_used = deny`, `panic = deny`, `-D warnings`):
   ```powershell
   cargo clippy --manifest-path rate_guard\Cargo.toml --all-targets -- -D warnings
   ```
   Result: exit code `0` (`Finished dev profile ...`, 0 warnings, 0 errors).

3. **Test suite** (unit tests, integration tests, doctest):
   ```powershell
   cargo test --manifest-path rate_guard\Cargo.toml
   ```
   Result: exit code `0`:
   - Unit tests (`src/lib.rs`): `3 passed; 0 failed`
   - Integration tests (`tests/integration_tests.rs`): `10 passed; 0 failed` (including 38,416 checked-arithmetic differential cases mirroring `refill_tokens.wat` and 8-thread `ConcurrentRateLimiter` token-conservation test)
   - Doc-tests (`rate_guard`): `1 passed; 0 failed`

4. **Static audit for forbidden constructs**:
   ```powershell
   rg -n "unsafe|\.unwrap\(|\.expect\(|panic!" rate_guard\src
   rg -n "unsafe|\.unwrap\(|\.expect\(|panic!" rate_guard\tests
   ```
   Result:
   - `rate_guard\src`: only `#![forbid(unsafe_code)]` and its doc-comment mention; **0** `unsafe` blocks, **0** `.unwrap(`, **0** `.expect(`, **0** `panic!`.
   - `rate_guard\tests`: exit code `1` (**0** matches).

5. **WebAssembly binary validation & V8 runtime execution of `refill_tokens.wat`**:
   Parsed `refill_tokens.wat` directly from disk, assembled to 285 bytes of WebAssembly 1.0 MVP bytecode, validated with V8 `WebAssembly.validate`, instantiated via `WebAssembly.Instance`, and verified against an arbitrary-precision `BigInt` oracle:
   ```text
   V8 WebAssembly validation & execution PASSED: wasm_bytes=285, refill_tokens(10,100,2500,20)=60, exhaustive_cases=38416
   ```

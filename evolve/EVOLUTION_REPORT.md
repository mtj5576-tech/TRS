# TRS Offline RSI Evolution Report

- Timestamp (UTC): 2026-12-03T22:11:01Z
- Bench Suite: trs-bench v0.1.0 (10/10 cases, 5/5 fixtures, 287 ms)
- Experience Trajectories Analyzed: 1
- Base Generation: g0 (fitness=0.9)
- Best Candidate: distill-lessons-and-guardrails (fitness=0.945)
- Promotion Decision: PROMOTED to g1

## Empirical Signals Mined

- Task Distribution: {"refactor": 1}
- Conflict Trajectories: 1
- Assumption Gap Trajectories: 0

## Top Distilled Lessons

- Resolved no_heap_alloc vs dynamic_collections_required by isolating pure stack u128 compute_refill and borrowing BTreeMap lookup from heap-backed tenant registration.
- Resolved single_threaded_only vs parallel_execution_required/shared_mutable_across_threads via deterministic &mut self core implementing Send + Sync for external Mutex composition.
- Adopted Egglog 8->5 idempotent pipeline simplification (eliminated duplicate validate_schema, normalize_data, and idempotent rate_limit transform).
- Explicitly confirmed breaking_abi_allowed to close H2 blocking gap-abi-compat.
- Added standalone [workspace] table in rate_guard/Cargo.toml to prevent parent Cargo workspace hijacking.
- Used quotient-remainder headroom decomposition in refill_tokens.wat for overflow-free exact i64 arithmetic across full signed 64-bit domain.

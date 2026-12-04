# TRS Controlled A/B Experiment Report / 对照实验评测报告

Evaluated by independent harness `experiments/ab_eval/judge.py` (`judge_results.json`) comparing Group A (TRS-enabled release binary) vs Group B (standard Rust baseline without TRS) on the identical legacy Python-to-Rust `rate_guard` refactoring + WAT kernel task using the same Gemini 4 Neon model.

## Quantitative Summary

| Metric | Group A (With TRS) | Group B (No TRS Baseline) | Delta / Observation |
| --- | --- | --- | --- |
| Adversarial Rust Suite | 5 / 5 passed | 5 / 5 passed | Parity on core edge cases |
| Adversarial WAT Suite (Wasmtime) | 10 / 10 passed | 10 / 10 passed | Parity on overflow & skew |
| `cargo clippy --all-targets -- -D warnings` | 0 warnings | 0 warnings | Zero `unsafe`, zero non-test `.unwrap()` |
| Wall-Clock Duration | 536 s (8m 56s) | 596 s (9m 56s) | Group A 60 s faster (-10.1%) |
| Output Tokens Generated | 49,801 | 61,540 | Group A -19.1% output tokens |
| Uncached Input Tokens | 117,088 | 109,294 | Group A +7.1% (TRS skill/tool payloads) |
| Cache Read Tokens | 1,368,874 | 940,463 | Group A +45.6% (L0-L3 tool steps) |
| Tool Calls | 30 | 23 | +7 deterministic TRS verification steps |
| Rust Codebase Size | 729 lines (1 file) | 1,208 lines (5 src + 1 test) | Group A 39.7% leaner |
| Max WAT Fuel / Avg Latency | 106 fuel / 20.9 µs | 112 fuel / 22.6 µs | Group A slightly tighter kernel |
| Machine-Verifiable Artifacts | 5 / 5 | 0 / 5 | IR, Egglog proof, llguidance Lark, WIT, JSONL |
| L3 Kani/Verus Formal Channel | Synthesized + bounded fallback | None | Honestly reports `formally_proven: false` without local prover |
| Offline RSI Evolution (`trs_evolve.py`) | Promoted `g0 -> g1` (0.900 -> 0.945) | No trajectory | Closed-loop strategy distillation active |

## Honest Findings

1. **Where TRS wins decisively**: Machine-verifiable contracts and deterministic conflict proofs (2.9 ms Egglog), token-level L0 grammar compilation (2.4 ms llguidance), native Wasmtime fuel verification without ad-hoc scripts, 19.1% lower reasoning output tokens, 60 s faster completion, 39.7% leaner codebase, Kani/Verus formal harness generation, and closed-loop offline RSI strategy promotion (`g0 -> g1`).
2. **Where Baseline remained strong & TRS overhead**: With a frontier model, pure Rust syntax/math quality already hit 100% on the adversarial suite, and Baseline added helpful extras (`carry_milli_tokens`, `ConcurrentRateLimiter` wrapper, 1 doctest) with 7 fewer tool calls and lower cached input context. TRS adds measurable protocol overhead on tiny one-off tasks, and delivers its highest ROI on ambiguous refactoring, strict safety contracts, cross-agent reproducibility, and compounding RSI evolution.

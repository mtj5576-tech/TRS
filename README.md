# TRS: Translational Reasoning System / AI 原生意图编译与分层验证框架

[中文说明](#中文说明) | [English](#english) | [Architecture Blueprint / 完整技术蓝图](docs/BLUEPRINT.md) | [Agent Skill](integrations/trs-skill/SKILL.md)

TRS is a Rust-native **Intent Compiler, Stratified Verifier, and Universal MCP Agent Framework** built to bridge the translation gap between ambiguous human natural language and deterministic, AI-native verifiable representations.

TRS 是一个基于 Rust 2024 构建的 **AI 原生意图编译器、分层确定性验证器与通用 Agent 框架**，旨在消除人类自然语言描述与 AI 真正可验证理解之间的翻译鸿沟。可作为标准 MCP 服务端或 CLI 直接导入 **Antigravity、Claude Code 与 Codex CLI** 复用。

---

## Architecture Overview / 核心分层架构

```mermaid
flowchart TD
    U["Human Natural Language / Draft Contract"] --> L0A["L0 SAP Parser (trs-ir)<br/>Multi-Fence + Single-Quote + Alias Recovery"]
    L0A --> L0B["L0/IR Assumptions Check (H1-H5)<br/>Deduplicated Underspecification Gate (p \\ s)"]
    L0B -->|"Blocking Gaps"| H["Human Clarification Checkpoint"]
    H --> L0A
    L0B -->|"Auto-Proceed"| L1["L1 Salsa + Egglog Engine (trs-engine)<br/>Incremental Memoization + Typed-AST E-Graph Saturation"]
    L0B --> L0G["L0 llguidance Compiler (trs-grammar)<br/>Offline Byte-Level Grammar Validation & Exportable Schemas"]
    L1 -->|"No Blocking Conflicts"| L2A["L2 Rust Verifier (trs-verifier)<br/>Timeout-Guarded rustc/cargo + syn AST Policy Scan"]
    L1 --> L2B["L2 Wasmtime Sandbox (trs-verifier)<br/>Cached Engine + Zero-Import + Fuel + StoreLimits"]
    L2A --> ACC["Unified Acceptance Runner (trs_verify_contract) & L3 Kani/Verus Channel"]
    L2B --> ACC
    ACC --> TF["Stateful Treefinement Backtracking (trs_treefinement_step) + Experience Log"]
    TF --> OUT["Verified Minimal Artifact + Offline RSI Evolution (scripts/trs_evolve.py)"]
```

---

## Core Algorithms, Mechanisms & Implementation Scope / 核心算法、机制与当前落地边界

TRS separates **what is implemented and verified today** from **planned runtime extensions**, documenting exact mathematical invariants alongside engineering boundaries.

### 1. L0 Schema-Aligned Parsing (`SAP`) / 模式对齐容错解析 (`crates/trs-ir/src/sap.rs`)

- **Mechanism / 机制**: Recovers messy agent output locally via a five-stage pipeline: balanced multi-fence block extraction (preferring `json`/`jsonc` blocks without merging prose between fences), double/single-quote-aware JSONC comment stripping (preserving URLs like `'https://...'`), RFC 8259 single-quote & `\'` unescaping, trailing-comma removal, and canonical alias normalization.
- **Formula / 公式**:

$$\hat{C} = \mathcal{A}_{\text{alias}} \circ \mathcal{R}_{\text{comma}} \circ \mathcal{R}_{\text{quote}} \circ \mathcal{R}_{\text{comment}} \circ \mathcal{E}_{\text{fence}}(x_{\text{raw}})$$

### 2. L0 Grammar Compilation & Offline Validation (`llguidance`) / 文法编译与离线校验 (`crates/trs-grammar/src/compiler.rs`)

- **Implemented Today / 当前已落地**: Compiles the `IntentContract` JSON Schema and 4-backtick CRLF/LF-compatible contract Lark grammars through `llguidance 1.9` using `ApproximateTokEnv::single_byte_env()` for deterministic **offline whole-text validation** and exportable grammar artifacts. Contract Lark rules inject syntactic pre-filters (excluding pure `//` comments while filtering code-level `unsafe` and panic constructs); sound semantic enforcement is performed at L2 via `syn` AST analysis.
- **Planned Runtime Integration / 规划中的推理期集成**: Binding these compiled grammars to a live model tokenizer vocabulary $V$ inside an inference engine (vLLM / SGLang / llama.cpp) to apply token-level logit masking during autoregressive decoding:

$$P_{\mathcal{G}}(w_t \mid w_{<t}) = \frac{\mathbb{I}\!\left[w_{1:t} \in \mathrm{Pref}\!\left(\mathcal{L}(\mathcal{G}_C)\right)\right] \cdot \exp\!\left(z_t(w_t)\right)}{\sum_{v \in V} \mathbb{I}\!\left[w_{<t}v \in \mathrm{Pref}\!\left(\mathcal{L}(\mathcal{G}_C)\right)\right] \cdot \exp\!\left(z_t(v)\right)}$$

### 3. L0/IR Underspecification Isolation & Human Agency Gate / 欠规约隔离与人类主动性门控 (`crates/trs-ir/src/assumptions.rs`)

- **Mechanism / 机制**: Inspired by Astrogator (`arXiv:2507.13290`) and Stanford WORKBank (`arXiv:2506.06576`), isolates untracked specification gaps $\Delta(C) = (p \setminus s) \setminus \mathrm{Tracked}(C)$ without double-counting already-tracked assumptions, and gates execution against Human Agency Scale thresholds $\tau(H_1)=\text{Critical}$, $\tau(H_2)=\text{High}$, $\tau(H_3)=\text{Medium}$, $\tau(H_4)=\tau(H_5)=\text{Low}$.
- **Formula / 公式**:

$$Q_{\text{block}}(C) = \left\{\, a \in \mathcal{U}(C) \cup \Delta(C) \;\middle|\; \mathrm{impact}(a) \ge \tau\!\left(\mathrm{HAS}(C)\right) \,\right\}, \qquad \mathrm{AutoProceed}(C) \iff Q_{\text{block}}(C) = \emptyset$$

### 4. L1 Incremental Query Memoization (`Salsa`) & Typed-AST Saturation (`Egglog`) (`crates/trs-engine/`)

- **Mechanism / 机制**: `salsa 0.28` memoizes parsing, assumptions, and analysis with early-cutoff backdating (`AnalysisReport` equality deterministically excludes `elapsed_us`). `egglog 3.0` ingests contract facts via **typed AST `Command`s** (eliminating text interpolation/escaping bugs across `\r\n` and UTF-8) and runs 6 relational conflict rules plus 3 algebraic adjacent-idempotent collapse rules ($s \circ s \equiv s$). Note: the current rule set is intentionally concise as an extensible foundation for richer domain rewrites while accepting `egglog`'s compile-time footprint.
- **Formula / 公式**:

$$q(x_t) = \begin{cases} q(x_{t-1}) & \text{if } \forall d \in \mathrm{Deps}(q),\; \mathrm{Val}_t(d) = \mathrm{Val}_{t-1}(d) \\ f_q(x_t) & \text{otherwise} \end{cases}$$

$$E^* = \mathrm{lfp}\!\left(T_{\mathcal{R}_{\text{conflict}} \cup \mathcal{R}_{\text{pipe}}}\right)(E_0), \qquad P^* = \arg\min_{P \in [P_0]_{E^*}} |P|$$

### 5. L2 Stratified Verification, `syn` AST Policy, `StoreLimits` Sandbox & Treefinement (`crates/trs-verifier/`)

- **`syn` AST Policy Scanner (`policy_ast.rs`)**: Parses Rust 2024 ASTs with exact line numbers across both single snippets and entire Cargo `src/**/*.rs` trees, detecting `unsafe {}`, `unsafe fn`/`unsafe async fn`/`unsafe const fn`/`unsafe extern`, `#[unsafe(no_mangle)]` attributes, `.unwrap()`/`.expect()`, UFCS `Option::unwrap`/`Result::expect`, and `panic!`/`todo!`/`unimplemented!`/`unreachable!` while skipping `#[cfg(test)]`/`#[test]`.
- **Timeout-Guarded Rust Verifier & Unified Acceptance Runner (`rust_verifier.rs`, `acceptance.rs`)**: Enforces subprocess timeouts (`30 s` / `60 s` defaults), Cranelift nightly preflight validation, Clippy `-D warnings` enforcement, and unified execution of every `AcceptancePredicate` (`trs_verify_contract` / `trs verify-contract`).
- **Wasmtime Resource-Bounded Sandbox (`wasm_sandbox.rs`)**: Reuses a process-wide `OnceLock<Engine>`, enforces zero host imports, instruction fuel $F_{\max}$, and `StoreLimits` ($M_{\max} = 16\text{ MiB}$ default linear memory cap, $10{,}000$ table elements, trap on grow failure), and reports split `compile_us` vs `exec_us` timings:

$$\mathrm{Exec}_{\text{wasm}}(M, \vec{x}, F_{\max}, M_{\max}) = \begin{cases} \mathrm{Ok}(y, f) & \text{if } f \le F_{\max} \land m \le M_{\max} \land y = y^* \\ \mathrm{Trap}(\text{OutOfFuel} \mid \text{ResourceLimitExceeded}) & \text{otherwise} \end{cases}$$

- **Stateful Treefinement Backtracking (`treefinement.rs`, `trs_treefinement_step`, `trs treefinement`)**:

$$\mathrm{Penalty}(n) = 1000 \cdot \mathbb{I}[\neg \mathrm{passed}(n)] + 100 \cdot e(n) + 50 \cdot p(n) + w(n), \qquad n^* = \arg\min_{n \in \mathcal{T}} \left(\mathrm{Penalty}(n),\; -\mathrm{round}(n),\; -\mathrm{id}(n)\right)$$

### 6. L3 Formal Verification Channel & Offline RSI Evolution (`formal_verifier.rs`, `scripts/trs_evolve.py`)

- Synthesizes Kani (`#[kani::proof]`) and Verus (`verus! { ... }`) harnesses, invokes native provers when installed, or executes timeout-guarded bounded `rustc --test` fallback while honestly setting `formally_proven: false` when native provers are absent.
- `scripts/trs_evolve.py` consumes workspace-confined `.trs/experience.jsonl` trajectories and promotes strategy mutations monotonically against `TRS-Bench`.

---

## Security & Trust Boundaries / 安全与信任边界

- **Cargo Subprocess Host Trust**: Invoking `trs verify-rust` / `trs_verify_rust` in `cargo_check`, `cargo_clippy`, or `cargo_test` mode executes the target Cargo project's `build.rs` scripts and procedural macros on the host OS. Do **not** run Cargo modes on untrusted repositories outside a container or VM; for untrusted single files without proc-macros, prefer `emit_metadata` mode.
- **Wasmtime Isolation**: Enforces zero host imports, fuel exhaustion trapping, and `StoreLimits` memory/table ceilings; currently supports `0..=4` signed `i64` scalar exports (full WIT Component Model execution is planned).
- **Experience Log Confinement**: `trs_record_experience` restricts caller-supplied `log_path` to `TRS_WORKSPACE_ROOT` (or current working directory) and rejects `..` path traversal or external absolute paths.

---

## Verified Benchmark Results (`TRS-Bench`) / 实测基准表现（已拆分编译与执行口径）

Measured on `x86_64-pc-windows-msvc` (`rustc 1.100.1`, optimized `--release` binary) via `trs bench benchmarks/trs-bench`:

| Metric / Verification Gate | Measured Result |
| --- | --- |
| Workspace `cargo fmt --check` & `cargo clippy --all-targets -- -D warnings` | 0 warnings, `#![forbid(unsafe_code)]`, 0 non-test `unwrap`/`expect` |
| Workspace Unit & Regression Tests (`cargo test --workspace`) | **66 / 66 passed** (`trs-ir` 10, `trs-engine` 13, `trs-grammar` 9, `trs-verifier` 25, `trs-mcp` 5, `trs-cli` 4) |
| `TRS-Bench` Suite (`10` contracts + `5` Wasm/Rust fixtures) | **15 / 15 passed** in **312 ms** total |
| L0 `llguidance` JSON Schema / Contract Lark Compile | **5.82 ms** schema / **1.72 – 3.10 ms** per contract Lark |
| L1 `Salsa` + `Egglog` Typed-AST Analysis | **1.40 – 3.33 ms** cold (<1 ms on Salsa memoized hit) |
| L2 `Wasmtime` Sandbox — **Compile (`wat` + Cranelift)** | **0.75 – 0.89 ms** warm engine (**3.03 ms** first call init) |
| L2 `Wasmtime` Sandbox — **Instantiate + Execute (`exec_us`)** | **10 – 49 µs** (`fib`, `gcd`, `OutOfFuel` trap) |
| L2 `rustc --emit=metadata` + `syn` AST Policy Verification | **118 – 121 ms** (`safe_parser.rs`, `buggy_borrow.rs` `E0502`/`E0382`) |
| Controlled A/B Experiment (`experiments/ab_eval/AB_EXPERIMENT_REPORT.md`) | Same Gemini 4 Neon model: TRS group 60 s faster, -19.1% output tokens, 5/5 verifiable artifacts vs 0/5, live RSI promotion `g0 -> g1` |

---

<a id="中文说明"></a>
## 中文说明：快速上手与跨 Agent 复用

### 构建、测试与常用命令

```bash
# 运行格式检查、严格 Clippy 与全部 66 项测试
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 编译发布版二进制并运行 TRS-Bench（拆分输出编译与执行耗时）
cargo build --release -p trs-cli
./target/release/trs bench benchmarks/trs-bench

# 统一执行契约内全部验收谓词
./target/release/trs verify-contract benchmarks/trs-bench/06_wasm_fibonacci_synth.json --wat benchmarks/trs-bench/fixtures/fib.wat

# 运行 L3 形式化验证通道（Kani / Verus，缺原生证明器时诚实回退）
./target/release/trs verify-formal benchmarks/trs-bench/fixtures/safe_parser.rs --prover kani --fn parse_csv_line --bounded-fallback

# 运行有状态 Treefinement 修复追踪与离线 RSI 演化
./target/release/trs treefinement --state .trs/repair_tree.json summary
python scripts/trs_evolve.py --trs-bin ./target/release/trs

# 生成 Antigravity / Claude Code / Codex CLI 通用接入配置
./target/release/trs init-agent --target all --output .trs/agent-configs
```

TRS 暴露 **11 个标准 MCP 工具**：`trs_parse_contract`、`trs_check_assumptions`、`trs_analyze_contract`、`trs_compile_grammar`、`trs_export_wit`、`trs_verify_rust`、`trs_verify_wasm`、`trs_verify_formal`、`trs_verify_contract`、`trs_treefinement_step`、`trs_record_experience`。完整接入方式见 `integrations/` 与 [SKILL.md](integrations/trs-skill/SKILL.md)。

---

<a id="english"></a>
## English Quickstart & Universal Agent Integration

```bash
# Format, strict Clippy, and all 66 workspace tests
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Build optimized binary and run TRS-Bench (split compile/exec timings)
cargo build --release -p trs-cli
./target/release/trs bench benchmarks/trs-bench

# Execute all AcceptancePredicates declared in an IntentContract
./target/release/trs verify-contract benchmarks/trs-bench/06_wasm_fibonacci_synth.json --wat benchmarks/trs-bench/fixtures/fib.wat

# Start the 11-tool universal MCP stdio server (Antigravity, Claude Code, Codex CLI)
./target/release/trs mcp
```

### Key Research Foundations

- **Intent Formalization**: Shuvendu K. Lahiri (Microsoft Research, 2026), [arXiv:2603.17150](https://arxiv.org/abs/2603.17150)
- **Astrogator & Assumptions Check**: Aaron Councilman, Vikram Adve et al. (2025), [arXiv:2507.13290](https://arxiv.org/abs/2507.13290)
- **Type-Constrained Code Generation**: Niels Mündler, Dawn Song, Martin Vechev et al. (PLDI 2025), [arXiv:2504.09246](https://arxiv.org/abs/2504.09246)
- **XGrammar**: Yixin Dong, Tianqi Chen et al. (MLSys 2025), [arXiv:2411.15100](https://arxiv.org/abs/2411.15100)
- **egglog (Datalog + Equality Saturation)**: Yihong Zhang, Zachary Tatlock, Max Willsey et al. (PLDI 2023)
- **AlphaVerus & AutoVerus**: Pranjal Aggarwal et al. ([arXiv:2412.06176](https://arxiv.org/abs/2412.06176)) & Chenyuan Yang, Shan Lu et al. (OOPSLA 2025, [arXiv:2409.13082](https://arxiv.org/abs/2409.13082))
- **WORKBank Human Agency Scale**: Yijia Shao, Erik Brynjolfsson, Diyi Yang et al. (Stanford, 2025), [arXiv:2506.06576](https://arxiv.org/abs/2506.06576)

## License

MIT License — see [LICENSE](LICENSE).

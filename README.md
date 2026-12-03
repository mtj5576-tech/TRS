# TRS: Translational Reasoning System / AI 原生意图编译与分层验证框架

[中文说明](#中文说明) | [English](#english) | [Architecture Blueprint / 完整技术蓝图](docs/BLUEPRINT.md) | [Agent Skill](integrations/trs-skill/SKILL.md)

TRS is a Rust-native **Intent Compiler, Stratified Verifier, and Universal MCP Agent Framework** built to bridge the translation gap between ambiguous human natural language and deterministic, AI-native verifiable representations.

TRS 是一个基于 Rust 2024 构建的 **AI 原生意图编译器、分层确定性验证器与通用 Agent 框架**，旨在消除人类自然语言描述与 AI 真正可验证理解之间的翻译鸿沟。可作为标准 MCP 服务端或 CLI 直接导入 **Antigravity、Claude Code 与 Codex CLI** 复用。

---

## Architecture Overview / 核心分层架构

```mermaid
flowchart TD
    U["Human Natural Language / Draft Contract"] --> L0A["L0 SAP Parser (trs-ir)<br/>Tolerant Recovery + Typed IR"]
    L0A --> L0B["L0/IR Assumptions Check (H1-H5)<br/>Underspecification Gate (p \\ s)"]
    L0B -->|"Blocking Gaps"| H["Human Clarification Checkpoint"]
    H --> L0A
    L0B -->|"Auto-Proceed"| L1["L1 Salsa + Egglog Engine (trs-engine)<br/>Incremental Memoization + Datalog/E-Graph Saturation"]
    L0B --> L0G["L0 llguidance Compiler (trs-grammar)<br/>Token-Level Schema & Lark Constraints"]
    L1 -->|"No Blocking Conflicts"| L2A["L2 Rust Verifier (trs-verifier)<br/>rustc --emit=metadata + Cranelift + Policy Scan"]
    L1 --> L2B["L2 Wasmtime Sandbox (trs-verifier)<br/>Zero-Import Cranelift + Fuel Metering"]
    L2A --> TF["Treefinement Backtracking Search + Experience Log"]
    L2B --> TF
    TF --> OUT["Verified Minimal Artifact + MCP/CLI Output"]
```

---

## Core Algorithms, Mechanisms & Formulas / 核心算法、机制与数学公式

TRS replaces slow trial-and-error prompting and full LLVM debug rebuilds with a **3-tier compiler and verification pipeline** (`L0` → `L1` → `L2`) backed by explicit mathematical invariants.

TRS 摒弃低效的盲目提示词重试与全量 LLVM 编译等待，通过六项核心算法与系统机制将绝大多数错误拦截在微秒至百毫秒级：

### 1. L0 Schema-Aligned Parsing (`SAP`) / 模式对齐容错解析 (`crates/trs-ir/src/sap.rs`)

- **Mechanism / 机制**: Inspired by BAML, recovers malformed agent output locally without triggering costly LLM retries via a deterministic five-stage transformation chain (fence extraction, JSONC comment stripping, trailing comma removal, single-quote repair, and canonical enum alias normalization), recording every repair in `repairs_applied`.
- **Formula / 公式**:

$$\hat{C} = \mathcal{A}_{\text{alias}} \circ \mathcal{R}_{\text{quote}} \circ \mathcal{R}_{\text{comma}} \circ \mathcal{R}_{\text{comment}} \circ \mathcal{E}_{\text{fence}}(x_{\text{raw}})$$

### 2. L0 Grammar & Policy-Constrained Decoding (`llguidance`) / 词元级文法与安全策略约束 (`crates/trs-grammar/src/compiler.rs`)

- **Mechanism / 机制**: Compiles the `IntentContract` JSON Schema and contract-tailored Lark grammars via `llguidance` lazy automata. When `ZeroUnsafe` or `NoPanicInLib` constraints are active, boolean regex exclusions (`~FORBID_UNSAFE`, `~FORBID_PANIC`) are injected directly into the L0 grammar to forbid illegal tokens at decode time.
- **Formula / 公式**:

$$P_{\mathcal{G}}(w_t \mid w_{<t}) = \frac{\mathbb{I}\!\left[w_{1:t} \in \mathrm{Pref}\!\left(\mathcal{L}(\mathcal{G}_C)\right)\right] \cdot \exp\!\left(z_t(w_t)\right)}{\sum_{v \in V} \mathbb{I}\!\left[w_{<t}v \in \mathrm{Pref}\!\left(\mathcal{L}(\mathcal{G}_C)\right)\right] \cdot \exp\!\left(z_t(v)\right)}$$

where $z_t$ denotes raw model logits, $V$ is the vocabulary, and $\mathrm{Pref}(\mathcal{L}(\mathcal{G}_C))$ is the set of valid prefixes of the contract-compiled language $\mathcal{L}(\mathcal{G}_C)$.

### 3. L0/IR Underspecification Isolation & Human Agency Gate / 欠规约隔离与人类主动性门控 (`crates/trs-ir/src/assumptions.rs`)

- **Mechanism / 机制**: Inspired by Astrogator (`arXiv:2507.13290`) and Stanford WORKBank (`arXiv:2506.06576`), isolates underspecified specification gaps $\Delta(C) = p \setminus s$ (missing acceptance verifiers, unsafe/panic/ABI/concurrency policies) and compares each unconfirmed assumption's impact against the contract's Human Agency Scale threshold $\tau(\mathrm{HAS}(C))$.
- **Formula / 公式**:

$$Q_{\text{block}}(C) = \left\{\, a \in \mathcal{U}(C) \cup \Delta(C) \;\middle|\; \mathrm{impact}(a) \ge \tau\!\left(\mathrm{HAS}(C)\right) \,\right\}, \qquad \mathrm{AutoProceed}(C) \iff Q_{\text{block}}(C) = \emptyset$$

with $\tau(H_1)=\text{Critical}$, $\tau(H_2)=\text{High}$, $\tau(H_3)=\text{Medium}$, and $\tau(H_4)=\tau(H_5)=\text{Low}$.

### 4. L1 Demand-Driven Incremental Memoization (`Salsa`) / 按需增量查询与早截断缓存 (`crates/trs-engine/src/salsa_db.rs`)

- **Mechanism / 机制**: Models raw contract text, SAP parsing, assumption checks, and Egglog analysis as a `salsa 0.28` reactive dependency graph with early-cutoff backdating. Repeated queries or cosmetic prose/formatting edits that parse to the same `IntentContract` skip Egglog saturation entirely.
- **Formula / 公式**:

$$q(x_t) = \begin{cases} q(x_{t-1}) & \text{if } \forall d \in \mathrm{Deps}(q),\; \mathrm{Val}_t(d) = \mathrm{Val}_{t-1}(d) \\ f_q(x_t) & \text{otherwise} \end{cases}$$

### 5. L1 Datalog Conflict Reasoning & E-Graph Equality Saturation (`Egglog`) / 约束冲突推理与流水线等价饱和 (`crates/trs-engine/src/egglog_rules.rs`)

- **Mechanism / 机制**: Encodes hard constraints and declarative pipeline graphs into an `egglog 3.0` program unifying Datalog relational rules $\mathcal{R}_{\text{conflict}}$ (detecting 6 contradiction/risk pairs such as `NoHeapAlloc` vs `DynamicCollectionsRequired`) with E-graph equality-saturation rules $\mathcal{R}_{\text{pipe}}$ (collapsing adjacent redundant idempotent stages $s \circ s \equiv s$), then extracts the minimum-cost pipeline $P^*$.
- **Formula / 公式**:

$$E^* = \mathrm{lfp}\!\left(T_{\mathcal{R}_{\text{conflict}} \cup \mathcal{R}_{\text{pipe}}}\right)(E_0), \qquad P^* = \arg\min_{P \in [P_0]_{E^*}} |P|$$

### 6. L2 Stratified Verification, Fuel-Bounded Wasm Sandbox & Treefinement / 分层验证、燃料沙盒与树搜索回溯 (`crates/trs-verifier/`)

- **Fast Rust Check & Policy Scan**: Invokes `rustc --edition 2024 --crate-type lib --emit=metadata --error-format=json` (skipping LLVM codegen to run full type & borrow checking in ~110 ms), compresses raw JSON messages into compact ACI diagnostics, scans non-test code for `unsafe`/`.unwrap()`/`.expect()`, and supports opt-in Cranelift builds (`-Zcodegen-backend=cranelift`).
- **Fuel-Metered Wasmtime Sandbox**: Compiles WAT modules with Cranelift in a zero-import, zero-ambient-authority `wasmtime 51` instance enforcing strict instruction fuel $F_{\max}$:

$$\mathrm{Exec}_{\text{wasm}}(M, \vec{x}, F_{\max}) = \begin{cases} \mathrm{Ok}(y, f) & \text{if } f \le F_{\max} \land y = y^* \\ \mathrm{Trap}(\text{OutOfFuel}) & \text{if } f > F_{\max} \end{cases}$$

- **Treefinement Frontier Backtracking**: Inspired by AlphaVerus (`arXiv:2412.06176`), ranks repair candidates in tree $\mathcal{T}$ using a monotonic penalty over pass state, compiler error count $e(n)$, static policy violations $p(n)$, and warnings $w(n)$, automatically backtracking when a repair step regresses:

$$\mathrm{Penalty}(n) = 1000 \cdot \mathbb{I}[\neg \mathrm{passed}(n)] + 100 \cdot e(n) + 50 \cdot p(n) + w(n)$$

$$n^* = \arg\min_{n \in \mathcal{T}} \left(\mathrm{Penalty}(n),\; -\mathrm{round}(n),\; -\mathrm{id}(n)\right)$$

---

## Verified Benchmark Results (`TRS-Bench`) / 实测基准表现

Measured locally on `x86_64-pc-windows-msvc` (`rustc 1.100.1`, unoptimized `debug` build) via `trs bench benchmarks/trs-bench`:

| Metric / Verification Gate | Measured Result |
| --- | --- |
| Workspace `cargo fmt --check` & `cargo clippy --all-targets -- -D warnings` | 0 warnings, `#![forbid(unsafe_code)]`, 0 non-test `unwrap`/`expect` |
| Workspace Unit & Property Tests (`cargo test --workspace`) | **37 / 37 passed** (`trs-ir` 5, `trs-engine` 11, `trs-grammar` 7, `trs-verifier` 13, `trs-mcp` 1) |
| `TRS-Bench` Suite (`10` contracts + `5` Wasm/Rust fixtures) | **15 / 15 passed** in **596 ms** total |
| L0 `llguidance` Contract Lark Compile | **12.4 – 17.3 ms** per contract |
| L1 `Salsa` + `Egglog` Saturation & Conflict Analysis | **8.3 – 14.8 ms** cold (<1 ms on Salsa memoized hit) |
| L2 `Wasmtime` Cranelift Fuel Sandbox (`fib`, `gcd`, `infinite_loop` trap) | **58 – 159 µs** (`OutOfFuel` trapped deterministically) |
| L2 `rustc --emit=metadata` Verification (`safe_parser.rs`, `buggy_borrow.rs`) | **111 – 112 ms** (extracts exact `E0502` & `E0382` ACI diagnostics) |

---

<a id="中文说明"></a>
## 中文说明：快速上手与跨 Agent 复用

### 仓库结构

- `crates/trs-ir`：强类型 `IntentContract` 模型、SAP 容错解析、H1–H5 假设门控、WIT 导出与经验日志。
- `crates/trs-grammar`：基于 `llguidance 1.9` 的 JSON Schema 与契约专属 Lark 文法编译校验器。
- `crates/trs-engine`：基于 `salsa 0.28` 增量查询与 `egglog 3.0` 等价饱和的语义分析与冲突推理内核。
- `crates/trs-verifier`：`rustc --emit=metadata` 极速诊断、策略扫描、Cranelift 选项、`wasmtime 51` 燃料沙盒与 `RepairTree` 回溯器。
- `crates/trs-mcp`：标准 JSON-RPC 2.0 MCP stdio 服务端，暴露 8 个核心工具供任意 Agent 调用。
- `crates/trs-cli`：统一 `trs` 命令行工具、`trs bench` 评测执行器与 `trs init-agent` 配置生成器。
- `benchmarks/trs-bench`：10 例软件重构与代码生成契约样例及 5 份 Wasm/Rust 夹具。
- `integrations/`：面向 **Antigravity、Claude Code、Codex CLI** 的通用 Skill 与 MCP 配置模板。
- `docs/BLUEPRINT.md`：完整论文调研、开源底座选型与五阶段架构设计蓝图。

### 构建与运行

```bash
# 运行全工作空间测试（37 项）与严格 Clippy 检查
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 编译发布版 CLI 与 MCP 服务端
cargo build --release -p trs-cli

# 运行 TRS-Bench 端到端基准测试（10 契约 + 5 夹具）
./target/release/trs bench benchmarks/trs-bench

# 生成 Antigravity / Claude Code / Codex CLI 通用 MCP 接入配置
./target/release/trs init-agent --target all --output .trs/agent-configs
```

### 接入任意通用 Coding Agent

TRS 暴露 8 个标准 MCP 工具（`trs_parse_contract`、`trs_check_assumptions`、`trs_analyze_contract`、`trs_compile_grammar`、`trs_export_wit`、`trs_verify_rust`、`trs_verify_wasm`、`trs_record_experience`）：

- **Antigravity**：导入 `integrations/trs-skill/SKILL.md`，并将生成的 `.trs/agent-configs/antigravity/mcp_config.json` 合并入 MCP 配置。
- **Claude Code**：将 `.trs/agent-configs/claude-code/.mcp.json` 放入项目根目录，并在 `CLAUDE.md` 中引用 `integrations/claude-code/CLAUDE.trs.md`。
- **Codex CLI**：将 `.trs/agent-configs/codex/config.trs.toml` 合并至 Codex 配置，并将 `integrations/codex/AGENTS.trs.md` 加入 `AGENTS.md`。

---

<a id="english"></a>
## English Quickstart & Universal Agent Integration

### Workspace Layout

- `crates/trs-ir`: Strongly typed `IntentContract` IR, BAML-inspired SAP recovery parser, Astrogator-style `AssumptionsCheck` (WORKBank H1–H5), WIT exporter, and JSONL experience archive.
- `crates/trs-grammar`: L0 grammar compiler powered by `llguidance 1.9` for `IntentContract` JSON Schema and contract-tailored Lark grammars with safety exclusions.
- `crates/trs-engine`: L1 `salsa 0.28` incremental query kernel + `egglog 3.0` Datalog conflict detection and E-graph idempotent pipeline simplification.
- `crates/trs-verifier`: L2 fast `rustc --emit=metadata` ACI verifier, lexical/AST policy scanner, opt-in Cranelift backend, `wasmtime 51` zero-import fuel-metered sandbox, and AlphaVerus-inspired `RepairTree`.
- `crates/trs-mcp`: Standard JSON-RPC 2.0 MCP stdio server exposing 8 composable TRS tools to any MCP-compatible host agent.
- `crates/trs-cli`: Unified `trs` binary (`parse`, `check-assumptions`, `analyze`, `grammar`, `wit`, `verify-rust`, `verify-wasm`, `bench`, `mcp`, `init-agent`).
- `benchmarks/trs-bench`: 10 software refactoring/codegen contracts + 5 Wasm/Rust fixtures.
- `integrations/` & `docs/BLUEPRINT.md`: Drop-in integration kits for Antigravity, Claude Code, and Codex CLI, plus the full research & engineering blueprint.

### Build & Run

```bash
# Verify lints and run all 37 workspace tests
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Build release binary and run TRS-Bench (10 contracts + 5 fixtures)
cargo build --release -p trs-cli
./target/release/trs bench benchmarks/trs-bench

# Start the universal MCP stdio server
./target/release/trs mcp

# Generate drop-in MCP configs for Antigravity, Claude Code, and Codex CLI
./target/release/trs init-agent --target all --output .trs/agent-configs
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

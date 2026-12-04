# TRS 框架技术蓝图与可执行搭建路线 / Technical Architecture Blueprint

TRS（Translational Reasoning System）的目标不是美化提示词，而是构建一套面向 AI 原生能力的意图编译器与分层验证系统。它将人类高主动性但存在歧义的自然语言需求，翻译为机器可无歧义执行、可确定性验证、且支持持续自演化的中间表示与目标产物。

> **English Summary**: TRS bridges the human-to-AI translation gap by shifting from anthropomorphic prompting to a 3-tier intent compiler (`L0` SAP + `llguidance` + H1–H5 Assumptions Gate, `L1` `Salsa` incremental queries + `Egglog` equality saturation, `L2` `rustc --emit=metadata` + `Cranelift` + `Wasmtime` fuel-metered sandbox + Treefinement backtracking) importable by any general coding agent (Antigravity, Claude Code, Codex CLI) over MCP stdio or CLI.

## 一、核心诊断：翻译鸿沟的本质

微软研究院 Shuvendu K. Lahiri 在 2026 年 3 月发表的论文 *Intent Formalization: A Grand Challenge for Reliable Coding in the Age of AI Agents*（[arXiv:2603.17150](https://arxiv.org/abs/2603.17150)）指出，当代大模型生成的产物往往是“表面合理（plausible by construction）”，而非“结构正确（correct by construction）”。其根源在于人类自然语言与机器执行系统之间存在三层错配：

1. **信息密度与歧义错配**：自然语言天生欠规约，隐含大量默认常识。大模型面对空白约束时会自动脑补假设，导致语义漂移。
2. **表征形态错配**：人类通过模糊的形容词、图形界面和感官直觉表达目标。AI 真正擅长的是强类型约束、符号规则、数学指标与程序化信号接口。
3. **反馈带宽与编译延迟错配**：全量运行 `rustc` LLVM 后端或人工肉眼验收耗时过长，无法支撑 AI 高频试错与演化搜索。

TRS 的破局思路是放弃单步翻译，将自然语言到 AI 真正理解的过程拆解为**前端歧义隔离、中端规范化中间表示、多级极速编译验证和后端自演化**四段流水线。

## 二、算法与编译级前沿论文底座

### 1. 意图形式化与歧义显式隔离

- **Intent Formalization: A Grand Challenge for Reliable Coding in the Age of AI Agents**
  作者：Shuvendu K. Lahiri（微软研究院，2026），[arXiv:2603.17150](https://arxiv.org/abs/2603.17150)
  对 TRS 的启发：支持连续规约光谱，按任务风险在轻量断言、DSL 与完整形式化合约之间按需升降级，并用客观验收谓词与轻量问答缓解人工预言机缺失问题。
- **Towards Formal Verification of LLM-Generated Code from Natural Language Prompts (Astrogator)**
  作者：Aaron Councilman、Vikram Adve 等（2025），[arXiv:2507.13290](https://arxiv.org/abs/2507.13290)
  对 TRS 的启发：隔离提示中欠规约的差集部分 $\Delta = p \setminus s$，通过 Assumptions Check 将隐含假设显式暴露给人类确认。
- **Bridging Natural Language and Formal Specification (REQ2LTL / OnionL)**
  作者：Zhi Ma、Cheng Wen、Shengchao Qin 等（2025），[arXiv:2512.17334](https://arxiv.org/abs/2512.17334)
  对 TRS 的启发：引入独立的分层语义中间表示（TRS-IR）隔绝自然语言噪声，由大模型做语义拆解，由确定性规则引擎做合成与校验。
- **Future of Work with AI Agents: Auditing Automation and Augmentation Potential (WORKBank / HAS)**
  作者：Yijia Shao、Erik Brynjolfsson、Diyi Yang 等（斯坦福大学，2025），[arXiv:2506.06576](https://arxiv.org/abs/2506.06576)
  对 TRS 的启发：引入 H1 至 H5 人类主动性量表（Human Agency Scale），按任务风险分级控制确认门控。

### 2. 算法级零出错解码与容错解析

- **Type-Constrained Code Generation with Language Models**
  作者：Niels Mündler、Jingxuan He、Dawn Song、Martin Vechev 等（ETH Zurich & UC Berkeley，PLDI 2025），[arXiv:2504.09246](https://arxiv.org/abs/2504.09246)
  对 TRS 的启发：通过前缀自动机与类型占据搜索在采样期屏蔽非法词元，可将编译错误降低 50% 至 75% 以上并提升 pass@1。
- **XGrammar: Flexible and Efficient Structured Generation Engine for Large Language Models**
  作者：Yixin Dong、Tianqi Chen 等（MLSys 2025），[arXiv:2411.15100](https://arxiv.org/abs/2411.15100)
  对 TRS 的启发：拆分上下文无关缓存词元与上下文相关动态栈词元，实现极低开销的上下文无关文法约束解码。
- **llguidance 与 Schema-Aligned Parsing（SAP）双轨互补**
  微软 Rust 开源库 [guidance-ai/llguidance](https://github.com/guidance-ai/llguidance) 采用懒加载词法自动机，可实现约每词元 50 微秒级 CPU 约束开销；而 [BoundaryML/baml](https://github.com/BoundaryML/baml) 提出的 SAP 模式对齐解析可在闭源 API 场景下于本地毫秒级容错修复格式偏差。TRS 同时提供双轨能力。

### 3. 四级分层编译与验证体系

标准 `rustc` 的 LLVM 后端针对运行期极致优化设计，单次冷构建耗时较长。TRS 采用四级分层流水线，将绝大多数问题拦截在微秒至百毫秒级：

- **L0 解码期编译与容错恢复**（毫秒级）：`trs-ir` SAP 解析修复（支持多围栏隔离、单引号 URL 注释保护与 RFC 8259 转义）+ `trs-grammar`（`llguidance`）JSON Schema / 4 反引号 CRLF/LF 契约定制 Lark 文法。当前版本通过 `ApproximateTokEnv::single_byte_env()` 执行离线整段校验并导出标准文法产物，尚未绑定真实模型词表做推理期在线 logit mask（该项列为下一阶段推理引擎集成目标）。
- **L1 内存增量编译与等价饱和**（约 1.4–3.3 毫秒发布版冷分析，<1 毫秒 Salsa 缓存命中）：`salsa 0.28` 按需记忆化查询图（`AnalysisReport` 相等性排除非确定性 `elapsed_us`）+ `egglog 3.0`（通过强类型 AST `Command` 注入，彻底消除转义与注入风险）Datalog 冲突检测与 E-graph 幂等流水线化简。
- **L2 极速静态诊断与资源受限沙盒**：
  - Rust 通道：带超时控制（默认 30 秒 / 60 秒）的 `rustc --emit=metadata` 与 `cargo check/clippy/test`，接入 `syn 2.0` AST 策略扫描器覆盖单文件与整个 Cargo `src/`（捕获 Rust 2024 `unsafe async/const fn`、`#[unsafe(no_mangle)]`、UFCS `Option::unwrap` 及 `panic!`/`todo!`/`unimplemented!`/`unreachable!`），并支持 Clippy `-D warnings` 与 Cranelift nightly 前置检测。安全边界：对不可信项目运行 `cargo` 模式会在宿主机执行其 `build.rs` 与过程宏，需置于容器或 VM 内隔离。
  - Wasm 通道：全局缓存 `Engine` 的 `wasmtime 51` Cranelift 零导入沙盒，启用燃料上限与 `StoreLimits` 内存/表上限（默认 16 MiB），拆分披露编译耗时（热编译约 0.75–0.89 毫秒，首调初始化约 3.0 毫秒）与执行耗时（约 10–49 微秒）；当前支持 0–4 个 `i64` 参数，完整 WIT Component 执行为后续扩展项。
  - 闭环调度与修复搜索：新增统一契约验收器 `trs_verify_contract` 执行全部 `AcceptancePredicate`，并将 `RepairTree` 暴露为有状态 MCP 工具 `trs_treefinement_step` 与 CLI `trs treefinement`。
- **L3 深度形式化验证与 RSI 演化闭环**（已接入基础设施与离线演化脚本）：接入 `trs_verify_formal`（Kani / Verus 骨架生成、原生证明器自动探测及带超时的有界 `rustc --test` 回退，无原生证明器时诚实返回 `formally_proven: false`）与离线演化驱动 `scripts/trs_evolve.py`（消费受工作区边界限制的 `.trs/experience.jsonl` 并在 `TRS-Bench` 上单调晋升策略）。

### 4. 面向未来的非感官多模态信号 IR 拓展

除软件重构与代码生成外，TRS-IR 的验收谓词接口天然可扩展至非感官信号领域（如音视频节拍对齐误差阈值、能量包络峰值、画面亮度直方图方差等），由 Wasm/Rust 信号验证插件提供毫秒级数值反馈，让语言模型直接通过数学结构而非人类视觉时间轴完成创作。

## 三、TRS 整体系统架构

```mermaid
flowchart TD
    U["人类高主动性意图输入 (自然语言 / 边界 / 品味样例)"] --> F1["L0 前端 SAP 解析与欠规约隔离 (Assumptions Check)"]
    F1 -->|"发现高风险隐含假设"| H["人类轻量确认 (H1-H5 决策门控)"]
    H --> F1
    F1 -->|"L0 文法约束 (llguidance)"| IR["TRS-IR 强类型意图契约"]
    IR --> L1["L1 Salsa 增量查询 + Egglog 等价饱和 (8-15ms)"]
    L1 -->|"阻断级约束冲突反馈"| F1
    L1 --> ROUTE{"目标形态分发"}
    ROUTE -->|"安全 Rust 重构与代码生成"| L2A["L2 Rust 极速验证 (emit=metadata + Cranelift + 策略扫描)"]
    ROUTE -->|"算法与多模态沙盒内核"| L2B["L2 WIT 契约 + Wasmtime 燃料沙盒 (58-159us)"]
    L2A --> V["确定性 ACI 反馈聚合 + Treefinement 回溯树"]
    L2B --> V
    L2A -->|"高安全关键模块异步通道"| L3["L3 形式化证明 (Verus / Kani)"]
    L3 --> V
    V -->|"未通过: 梯度定向修复"| L1
    V -->|"验证通过"| OUT["极简成品交付 + 轨迹归档 (.trs/experience.jsonl)"]
    OUT --> RSI["离线 RSI 翻译器演化 (DSPy / TextGrad / AlphaEvolve)"]
    RSI -.->|"升级前端翻译规则与代价模型"| F1
```

## 四、开源社区底座复用清单（方案 A 已落地）

| 组件 | 开源仓库 | 在 TRS 中的角色 |
| --- | --- | --- |
| BAML SAP 思路 | [BoundaryML/baml](https://github.com/BoundaryML/baml) | 借鉴本地毫秒级容错模式对齐解析，实现于 `trs-ir::sap` |
| Salsa | [salsa-rs/salsa](https://github.com/salsa-rs/salsa) | `trs-engine` 内存按需增量查询与早截断缓存内核 |
| Egglog | [egraphs-good/egglog](https://github.com/egraphs-good/egglog) | `trs-engine` Datalog 冲突检测与 E-graph 流水线化简引擎 |
| llguidance | [guidance-ai/llguidance](https://github.com/guidance-ai/llguidance) | `trs-grammar` L0 JSON Schema 与 Lark 文法约束编译器 |
| Wasmtime | [bytecodealliance/wasmtime](https://github.com/bytecodealliance/wasmtime) | `trs-verifier` 零导入 Cranelift 燃料计费沙盒 |
| rustc_codegen_cranelift | [rust-lang/rustc_codegen_cranelift](https://github.com/rust-lang/rustc_codegen_cranelift) | `trs-verifier` 可选高速调试后端切换 |
| Verus / Kani | [verus-lang/verus](https://github.com/verus-lang/verus) / [model-checking/kani](https://github.com/model-checking/kani) | Phase 4 异步 L3 形式化数学证明后端 |

## 五、分阶段实现路线与当前进度

- **Phase 0（已完成）**：建立 Rust 2024 多 crate 工作空间、`#![forbid(unsafe_code)]` 与 pedantic 静态检查基线，构建 `TRS-Bench` 10 例软件重构/代码生成契约与 5 份 Wasm/Rust 夹具。
- **Phase 1（已完成）**：实现 `trs-ir` 类型驱动 `IntentContract`、SAP 容错解析、Astrogator 风格 H1–H5 假设门控、WIT 导出，以及 `trs-grammar` 基于 `llguidance 1.9` 的 L0 文法编译与安全词元拦截。
- **Phase 2（已完成）**：实现 `trs-engine` 的 `salsa 0.28` 增量会话与 `egglog 3.0` 6 类冲突规则、约束去重与相邻幂等流水线代数化简。
- **Phase 3（已完成）**：实现 `trs-verifier` 的 `rustc --emit=metadata` 快速诊断、策略扫描、Cranelift 切换、`wasmtime 51` 燃料沙盒、`RepairTree` Treefinement 回溯，以及通用 `trs-mcp` stdio 服务端、`trs-cli` 与 Antigravity / Claude Code / Codex CLI 集成包。
- **Phase 4（规划演进）**：挂载 Kani/Verus 异步形式化验证器，并基于 `.trs/experience.jsonl` 接入离线 DSPy/TextGrad/演化搜索优化器，实现翻译规则的递归自我改进。

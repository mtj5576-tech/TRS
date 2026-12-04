mod bench;
mod init_agent;
mod treefinement_cmd;

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde_json::json;
use trs_engine::IncrementalTrsSession;
use trs_grammar::{
    compile_contract_lark_grammar, compile_intent_schema_grammar, validate_json_with_intent_schema,
    validate_text_with_lark,
};
use trs_ir::{check_assumptions, export_wit_contract, parse_contract_sap};
use trs_verifier::{
    ContractVerifyTarget, FormalProver, FormalTargetSpec, FormalVerifyRequest, RustCheckMode,
    RustProjectVerifyOptions, WasmExecRequest, run_wasm_sandbox, verify_contract_acceptance,
    verify_formal, verify_rust_project_with_options, verify_rust_snippet,
};

use crate::bench::run_bench_suite;
use crate::init_agent::{AgentTarget, init_agent_configs};
use crate::treefinement_cmd::{TreefinementArgs, execute_treefinement};

#[derive(Debug, Parser)]
#[command(
    name = "trs",
    version,
    about = "TRS: AI-native Intent Compiler, Stratified Verifier, and Universal Agent MCP Framework"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum GrammarModeArg {
    JsonSchema,
    ContractLark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum RustModeArg {
    EmitMetadata,
    CargoCheck,
    CargoClippy,
    CargoTest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum FormalProverArg {
    Kani,
    Verus,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Args)]
struct VerifyRustArgs {
    path: PathBuf,
    #[arg(long, value_enum, default_value_t = RustModeArg::EmitMetadata)]
    mode: RustModeArg,
    #[arg(long, default_value_t = true, default_missing_value = "true", num_args = 0..=1)]
    forbid_unwrap: bool,
    #[arg(long, default_value_t = true, default_missing_value = "true", num_args = 0..=1)]
    forbid_unsafe: bool,
    #[arg(long, default_value_t = false)]
    deny_warnings: bool,
    #[arg(long, default_value_t = false)]
    cranelift: bool,
    #[arg(long)]
    timeout_ms: Option<u64>,
}

#[derive(Debug, Args)]
struct VerifyFormalArgs {
    /// Rust source file to verify (or '-' for stdin).
    rust_file: PathBuf,
    /// Formal verification backend (`kani` or `verus`).
    #[arg(long, value_enum, default_value_t = FormalProverArg::Kani)]
    prover: FormalProverArg,
    /// Target function name to synthesize formal harness or specification for.
    #[arg(long = "fn")]
    fn_name: String,
    /// Precondition predicate (repeatable).
    #[arg(long = "pre")]
    preconditions: Vec<String>,
    /// Postcondition predicate (repeatable).
    #[arg(long = "post")]
    postconditions: Vec<String>,
    /// Invariant predicate (repeatable).
    #[arg(long = "inv")]
    invariants: Vec<String>,
    /// Forbid `.unwrap()`, `.expect()`, and panic macros in non-test code.
    #[arg(long, default_value_t = true, default_missing_value = "true", num_args = 0..=1)]
    forbid_unwrap: bool,
    /// Forbid `unsafe` in non-test code.
    #[arg(long, default_value_t = true, default_missing_value = "true", num_args = 0..=1)]
    forbid_unsafe: bool,
    /// When the native prover is unavailable, run `rustc --test` on embedded tests as a bounded fallback.
    #[arg(long, default_value_t = false)]
    bounded_fallback: bool,
}

#[derive(Debug, Args)]
struct VerifyContractArgs {
    /// Path to an `IntentContract` JSON file (or '-' for stdin).
    contract_file: PathBuf,
    /// Optional Cargo project directory to verify Rust predicates against.
    #[arg(long)]
    project: Option<PathBuf>,
    /// Optional single Rust source file to verify snippet predicates against.
    #[arg(long)]
    rust_snippet: Option<PathBuf>,
    /// Optional WAT source file to verify `wasm_exec_equals` predicates against.
    #[arg(long)]
    wat: Option<PathBuf>,
    #[arg(long, default_value_t = false)]
    cranelift: bool,
    #[arg(long)]
    timeout_ms: Option<u64>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// L0 SAP: Parse and recover a raw `IntentContract` JSON/markdown file (or '-' for stdin).
    Parse { file: PathBuf },
    /// L0/IR: Isolate underspecified assumptions and compute `WORKBank` H1-H5 confirmation gates.
    CheckAssumptions { file: PathBuf },
    /// L0+L1: Run SAP parsing, Assumptions Check, Salsa incremental query, and Egglog saturation.
    Analyze { file: PathBuf },
    /// L0 llguidance: Compile `IntentContract` JSON Schema or contract-specific Lark grammar.
    Grammar {
        #[arg(long, value_enum, default_value_t = GrammarModeArg::JsonSchema)]
        mode: GrammarModeArg,
        #[arg(long)]
        file: Option<PathBuf>,
        #[arg(long)]
        validate: Option<PathBuf>,
    },
    /// Export a WebAssembly Interface Types (.wit) contract from an `IntentContract`.
    Wit { file: PathBuf },
    /// L2 Rust Verifier: Fast `rustc --emit=metadata` snippet check or Cargo project verification.
    VerifyRust(VerifyRustArgs),
    /// L2 Wasmtime Sandbox: Execute a WAT module under deterministic fuel and memory limits.
    VerifyWasm {
        wat_file: PathBuf,
        #[arg(long = "fn")]
        export_fn: String,
        #[arg(long, value_delimiter = ',')]
        args: Vec<i64>,
        #[arg(long)]
        expected: Option<i64>,
        #[arg(long, default_value_t = 100_000)]
        fuel: u64,
        #[arg(long, default_value_t = 16)]
        max_memory_mb: usize,
    },
    /// L3 Formal Verifier (Kani / Verus): Synthesize proof harness/spec and run native prover or bounded fallback.
    VerifyFormal(VerifyFormalArgs),
    /// Unified Acceptance Runner: Execute all `AcceptancePredicate`s declared in an `IntentContract`.
    VerifyContract(VerifyContractArgs),
    /// Stateful Treefinement repair search CLI backed by a JSON state file.
    Treefinement(TreefinementArgs),
    /// Run the TRS-Bench evaluation suite from a benchmark directory containing manifest.json.
    Bench {
        #[arg(default_value = "benchmarks/trs-bench")]
        bench_dir: PathBuf,
    },
    /// Start the universal Model Context Protocol (MCP) stdio server for Antigravity, Codex, and Claude Code.
    Mcp,
    /// Generate drop-in MCP config files for Antigravity, Claude Code, and Codex CLI.
    InitAgent {
        #[arg(long, value_enum, default_value_t = AgentTarget::All)]
        target: AgentTarget,
        #[arg(long, default_value = ".trs/agent-configs")]
        output: PathBuf,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    dispatch_cli(cli)
}

fn dispatch_cli(cli: Cli) -> Result<()> {
    match cli.command {
        Commands::Parse { file } => {
            let raw = read_input_path(&file)?;
            let report = parse_contract_sap(&raw)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Commands::CheckAssumptions { file } => {
            let raw = read_input_path(&file)?;
            let parsed = parse_contract_sap(&raw)?;
            let report = check_assumptions(&parsed.contract);
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Commands::Analyze { file } => {
            let raw = read_input_path(&file)?;
            let mut session = IncrementalTrsSession::new();
            session.set_raw_contract(raw);
            let analysis = session.analyze_current()?;
            println!("{}", serde_json::to_string_pretty(&analysis)?);
        }
        Commands::Grammar {
            mode,
            file,
            validate,
        } => run_grammar_cmd(mode, file.as_deref(), validate.as_deref())?,
        Commands::Wit { file } => {
            let raw = read_input_path(&file)?;
            let parsed = parse_contract_sap(&raw)?;
            print!("{}", export_wit_contract(&parsed.contract));
        }
        Commands::VerifyRust(args) => run_verify_rust_cmd(&args)?,
        Commands::VerifyWasm {
            wat_file,
            export_fn,
            args,
            expected,
            fuel,
            max_memory_mb,
        } => {
            let wat_source = fs::read_to_string(&wat_file)
                .with_context(|| format!("failed to read {}", wat_file.display()))?;
            let req = WasmExecRequest {
                wat_source,
                export_fn,
                args,
                expected,
                fuel_limit: fuel,
                max_memory_bytes: max_memory_mb.saturating_mul(1024 * 1024),
            };
            let report = run_wasm_sandbox(&req)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            if !report.passed {
                std::process::exit(1);
            }
        }
        Commands::VerifyFormal(args) => run_verify_formal_cmd(&args)?,
        Commands::VerifyContract(args) => run_verify_contract_cmd(&args)?,
        Commands::Treefinement(args) => {
            let output = execute_treefinement(&args)?;
            println!("{}", serde_json::to_string_pretty(&output)?);
        }
        Commands::Bench { bench_dir } => {
            let report = run_bench_suite(&bench_dir)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            if !report.all_passed {
                std::process::exit(1);
            }
        }
        Commands::Mcp => {
            let stdin = io::stdin();
            let stdout = io::stdout();
            trs_mcp::serve_stdio(stdin.lock(), stdout.lock())?;
        }
        Commands::InitAgent { target, output } => {
            let report = init_agent_configs(target, &output)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
    }
    Ok(())
}

fn run_grammar_cmd(
    mode: GrammarModeArg,
    file: Option<&Path>,
    validate: Option<&Path>,
) -> Result<()> {
    let candidate = match validate {
        Some(p) => Some(read_input_path(p)?),
        None => None,
    };
    let output = match mode {
        GrammarModeArg::JsonSchema => {
            let artifact = compile_intent_schema_grammar()?;
            let check = match candidate {
                Some(text) => Some(validate_json_with_intent_schema(&text)?),
                None => None,
            };
            json!({ "artifact": artifact, "validation": check })
        }
        GrammarModeArg::ContractLark => {
            let path = file.context("--file is required when --mode contract-lark")?;
            let raw = read_input_path(path)?;
            let parsed = parse_contract_sap(&raw)?;
            let artifact = compile_contract_lark_grammar(&parsed.contract)?;
            let check = match candidate {
                Some(text) => Some(validate_text_with_lark(&artifact.grammar_source, &text)?),
                None => None,
            };
            json!({ "artifact": artifact, "validation": check })
        }
    };
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(())
}

fn run_verify_rust_cmd(args: &VerifyRustArgs) -> Result<()> {
    let report = if args.path.is_file() {
        let source = fs::read_to_string(&args.path)
            .with_context(|| format!("failed to read {}", args.path.display()))?;
        verify_rust_snippet(&source, args.forbid_unwrap, args.forbid_unsafe)?
    } else {
        let check_mode = match args.mode {
            RustModeArg::EmitMetadata => RustCheckMode::EmitMetadata,
            RustModeArg::CargoCheck => RustCheckMode::CargoCheck,
            RustModeArg::CargoClippy => RustCheckMode::CargoClippy,
            RustModeArg::CargoTest => RustCheckMode::CargoTest,
        };
        let options = RustProjectVerifyOptions {
            mode: check_mode,
            use_cranelift: args.cranelift,
            enforce_no_unwrap: args.forbid_unwrap,
            enforce_zero_unsafe: args.forbid_unsafe,
            clippy_deny_warnings: args.deny_warnings,
            timeout_ms: args.timeout_ms,
        };
        verify_rust_project_with_options(&args.path, &options)?
    };
    println!("{}", serde_json::to_string_pretty(&report)?);
    if !report.passed {
        std::process::exit(1);
    }
    Ok(())
}

fn run_verify_formal_cmd(args: &VerifyFormalArgs) -> Result<()> {
    let rust_source = read_input_path(&args.rust_file)?;
    let prover = match args.prover {
        FormalProverArg::Kani => FormalProver::Kani,
        FormalProverArg::Verus => FormalProver::Verus,
    };
    let req = FormalVerifyRequest {
        prover,
        rust_source,
        target: FormalTargetSpec {
            fn_name: args.fn_name.clone(),
            preconditions: args.preconditions.clone(),
            postconditions: args.postconditions.clone(),
            invariants: args.invariants.clone(),
        },
        enforce_zero_unsafe: args.forbid_unsafe,
        enforce_no_unwrap: args.forbid_unwrap,
        run_bounded_fallback: args.bounded_fallback,
    };
    let report = verify_formal(&req)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    let ok = report.formally_proven
        || (report.syntax_and_policy_passed && report.bounded_checks_passed != Some(false));
    if !ok {
        std::process::exit(1);
    }
    Ok(())
}

fn run_verify_contract_cmd(args: &VerifyContractArgs) -> Result<()> {
    let raw = read_input_path(&args.contract_file)?;
    let parsed = parse_contract_sap(&raw)?;
    let rust_snippet = match &args.rust_snippet {
        Some(path) => Some(
            fs::read_to_string(path)
                .with_context(|| format!("failed to read {}", path.display()))?,
        ),
        None => None,
    };
    let wat_source = match &args.wat {
        Some(path) => Some(
            fs::read_to_string(path)
                .with_context(|| format!("failed to read {}", path.display()))?,
        ),
        None => None,
    };
    let target = ContractVerifyTarget {
        project_dir: args.project.clone(),
        rust_snippet,
        wat_source,
        use_cranelift: args.cranelift,
        timeout_ms: args.timeout_ms,
    };
    let report = verify_contract_acceptance(&parsed.contract, &target)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    if !report.all_passed {
        std::process::exit(1);
    }
    Ok(())
}

fn read_input_path(path: &Path) -> Result<String> {
    if path == Path::new("-") {
        let mut buf = String::new();
        io::stdin().read_to_string(&mut buf)?;
        Ok(buf)
    } else {
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::init_agent::{format_toml_basic_string, init_agent_configs_with_binary};
    use crate::treefinement_cmd::TreefinementAction;

    #[test]
    fn cli_parses_verify_formal_flags() {
        let parsed = Cli::try_parse_from([
            "trs",
            "verify-formal",
            "lib.rs",
            "--prover",
            "verus",
            "--fn",
            "compute_sum",
            "--pre",
            "x < 100",
            "--post",
            "result >= x",
            "--inv",
            "zero_unsafe",
            "--bounded-fallback",
        ])
        .expect("CLI should parse verify-formal arguments");

        match parsed.command {
            Commands::VerifyFormal(args) => {
                assert_eq!(args.rust_file, PathBuf::from("lib.rs"));
                assert_eq!(args.prover, FormalProverArg::Verus);
                assert_eq!(args.fn_name, "compute_sum");
                assert_eq!(args.preconditions, vec!["x < 100"]);
                assert_eq!(args.postconditions, vec!["result >= x"]);
                assert_eq!(args.invariants, vec!["zero_unsafe"]);
                assert!(args.forbid_unwrap);
                assert!(args.forbid_unsafe);
                assert!(args.bounded_fallback);
            }
            other => panic!("expected VerifyFormal command, got {other:?}"),
        }
    }

    #[test]
    fn cli_parses_verify_rust_verify_wasm_and_verify_contract() {
        let rust_cli = Cli::try_parse_from([
            "trs",
            "verify-rust",
            "my_crate",
            "--mode",
            "cargo-clippy",
            "--forbid-unwrap",
            "--forbid-unsafe",
            "--deny-warnings",
            "--timeout-ms",
            "15000",
        ])
        .expect("parse verify-rust");
        assert!(matches!(
            rust_cli.command,
            Commands::VerifyRust(VerifyRustArgs {
                mode: RustModeArg::CargoClippy,
                forbid_unwrap: true,
                forbid_unsafe: true,
                deny_warnings: true,
                timeout_ms: Some(15_000),
                ..
            })
        ));

        let wasm_cli = Cli::try_parse_from([
            "trs",
            "verify-wasm",
            "kernel.wat",
            "--fn",
            "refill_tokens",
            "--args=-50,100,1000,20",
            "--expected=20",
            "--fuel",
            "50000",
            "--max-memory-mb",
            "8",
        ])
        .expect("parse verify-wasm with negative args");
        match wasm_cli.command {
            Commands::VerifyWasm {
                args,
                expected,
                max_memory_mb,
                ..
            } => {
                assert_eq!(args, vec![-50, 100, 1000, 20]);
                assert_eq!(expected, Some(20));
                assert_eq!(max_memory_mb, 8);
            }
            other => panic!("expected VerifyWasm, got {other:?}"),
        }

        let contract_cli = Cli::try_parse_from([
            "trs",
            "verify-contract",
            "contract.json",
            "--project",
            "crate_dir",
            "--wat",
            "kernel.wat",
        ])
        .expect("parse verify-contract");
        assert!(matches!(contract_cli.command, Commands::VerifyContract(_)));
    }

    #[test]
    fn init_agent_serializes_json_and_escapes_toml_paths_with_quotes() {
        let dir = std::env::temp_dir().join("trs_cli_test_init_agent");
        let _ = fs::remove_dir_all(&dir);
        let tricky_bin = r#"C:\Program "Files"\TRS\trs.exe"#;
        let report =
            init_agent_configs_with_binary(AgentTarget::All, &dir, tricky_bin).expect("init ok");
        assert_eq!(report.files_written.len(), 3);

        let agy_json: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(dir.join("antigravity").join("mcp_config.json"))
                .expect("read antigravity config"),
        )
        .expect("valid JSON despite quotes and backslashes");
        assert_eq!(
            agy_json["mcpServers"]["trs-intent-compiler"]["command"],
            tricky_bin
        );

        let claude_json: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(dir.join("claude-code").join(".mcp.json"))
                .expect("read claude config"),
        )
        .expect("valid claude JSON");
        assert_eq!(
            claude_json["mcpServers"]["trs-intent-compiler"]["command"],
            tricky_bin
        );

        let toml_raw =
            fs::read_to_string(dir.join("codex").join("config.trs.toml")).expect("read codex toml");
        assert!(toml_raw.contains(&format_toml_basic_string(tricky_bin)));
        assert!(toml_raw.contains(r#"\"Files\""#));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn treefinement_cli_persists_state_and_backtracks_on_regression() {
        let state_path = std::env::temp_dir().join("trs_cli_test_repair_tree.json");
        let _ = fs::remove_file(&state_path);

        let r0 = execute_treefinement(&TreefinementArgs {
            state: state_path.clone(),
            action: TreefinementAction::Record {
                parent_id: None,
                round: 1,
                errors: 1,
                warnings: 0,
                policy_violations: 0,
                passed: false,
                summary: "candidate 0".to_owned(),
                artifact_file: None,
            },
        })
        .expect("record r0");
        assert_eq!(r0["should_backtrack"], false);

        let r1 = execute_treefinement(&TreefinementArgs {
            state: state_path.clone(),
            action: TreefinementAction::Record {
                parent_id: Some(0),
                round: 2,
                errors: 4,
                warnings: 0,
                policy_violations: 0,
                passed: false,
                summary: "regressed candidate 1".to_owned(),
                artifact_file: None,
            },
        })
        .expect("record r1");
        assert_eq!(r1["should_backtrack"], true);
        assert_eq!(r1["best_frontier"]["id"], 0);

        let _ = execute_treefinement(&TreefinementArgs {
            state: state_path.clone(),
            action: TreefinementAction::Reset,
        })
        .expect("reset");
        assert!(!state_path.exists());
    }
}

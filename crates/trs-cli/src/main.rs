mod bench;
mod init_agent;

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::json;
use trs_engine::IncrementalTrsSession;
use trs_grammar::{
    compile_contract_lark_grammar, compile_intent_schema_grammar, validate_json_with_intent_schema,
    validate_text_with_lark,
};
use trs_ir::{check_assumptions, export_wit_contract, parse_contract_sap};
use trs_verifier::{
    RustCheckMode, WasmExecRequest, run_wasm_sandbox, verify_rust_project, verify_rust_snippet,
};

use crate::bench::run_bench_suite;
use crate::init_agent::{AgentTarget, init_agent_configs};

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

#[derive(Debug, Clone, Copy, ValueEnum)]
enum GrammarModeArg {
    JsonSchema,
    ContractLark,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum RustModeArg {
    EmitMetadata,
    CargoCheck,
    CargoClippy,
    CargoTest,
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
    /// L2 Rust Verifier: Fast rustc --emit=metadata snippet check or Cargo project check.
    VerifyRust {
        path: PathBuf,
        #[arg(long, value_enum, default_value_t = RustModeArg::EmitMetadata)]
        mode: RustModeArg,
        #[arg(long, default_value_t = true, default_missing_value = "true", num_args = 0..=1)]
        forbid_unwrap: bool,
        #[arg(long, default_value_t = true, default_missing_value = "true", num_args = 0..=1)]
        forbid_unsafe: bool,
        #[arg(long, default_value_t = false)]
        cranelift: bool,
    },
    /// L2 Wasmtime Sandbox: Execute a WAT module under deterministic fuel metering.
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
    },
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
        Commands::VerifyRust {
            path,
            mode,
            forbid_unwrap,
            forbid_unsafe,
            cranelift,
        } => run_verify_rust_cmd(&path, mode, forbid_unwrap, forbid_unsafe, cranelift)?,
        Commands::VerifyWasm {
            wat_file,
            export_fn,
            args,
            expected,
            fuel,
        } => {
            let wat_source = fs::read_to_string(&wat_file)
                .with_context(|| format!("failed to read {}", wat_file.display()))?;
            let req = WasmExecRequest {
                wat_source,
                export_fn,
                args,
                expected,
                fuel_limit: fuel,
            };
            let report = run_wasm_sandbox(&req)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            if !report.passed {
                std::process::exit(1);
            }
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

fn run_verify_rust_cmd(
    path: &Path,
    mode: RustModeArg,
    forbid_unwrap: bool,
    forbid_unsafe: bool,
    cranelift: bool,
) -> Result<()> {
    let report = if path.is_file() {
        let source = fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        verify_rust_snippet(&source, forbid_unwrap, forbid_unsafe)?
    } else {
        let check_mode = match mode {
            RustModeArg::EmitMetadata => RustCheckMode::EmitMetadata,
            RustModeArg::CargoCheck => RustCheckMode::CargoCheck,
            RustModeArg::CargoClippy => RustCheckMode::CargoClippy,
            RustModeArg::CargoTest => RustCheckMode::CargoTest,
        };
        verify_rust_project(path, check_mode, cranelift)?
    };
    println!("{}", serde_json::to_string_pretty(&report)?);
    if !report.passed {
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

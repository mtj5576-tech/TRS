use std::fs;
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use trs_engine::{ConflictSeverity, IncrementalTrsSession};
use trs_grammar::{compile_contract_lark_grammar, compile_intent_schema_grammar};
use trs_verifier::{
    DEFAULT_MAX_MEMORY_BYTES, WasmExecRequest, run_wasm_sandbox, verify_rust_snippet,
};

#[derive(Debug, Deserialize)]
struct BenchManifest {
    suite: String,
    version: String,
    cases: Vec<BenchCase>,
    fixtures: BenchFixtures,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Deserialize)]
struct BenchCase {
    id: String,
    file: String,
    category: String,
    expect_parse_ok: bool,
    expect_auto_proceed: bool,
    expect_blocking_conflicts: bool,
    expect_warnings: bool,
    expect_pipeline_reduction: bool,
    expected_min_conflicts: usize,
    expected_min_warnings: usize,
    expected_min_blocking_questions: usize,
}

#[derive(Debug, Deserialize)]
struct BenchFixtures {
    wasm: Vec<WasmFixtureCase>,
    rust: Vec<RustFixtureCase>,
}

#[derive(Debug, Deserialize)]
struct WasmFixtureCase {
    file: String,
    export_fn: String,
    args: Vec<i64>,
    expected: Option<i64>,
    fuel_limit: u64,
    expect_trap: bool,
}

#[derive(Debug, Deserialize)]
struct RustFixtureCase {
    file: String,
    expect_compile_ok: bool,
    #[serde(default)]
    expect_zero_unsafe: bool,
    #[serde(default)]
    expect_zero_unwrap: bool,
    #[serde(default)]
    expected_error_codes: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct BenchCaseOutcome {
    pub id: String,
    pub category: String,
    pub passed: bool,
    pub notes: Vec<String>,
    pub l1_elapsed_us: u64,
    pub l0_lark_compile_us: u64,
}

#[derive(Debug, Serialize)]
pub struct FixtureOutcome {
    pub file: String,
    pub kind: &'static str,
    pub passed: bool,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compile_us: Option<u64>,
    pub exec_us: u64,
    pub total_us: u64,
}

#[derive(Debug, Serialize)]
pub struct BenchSuiteReport {
    pub suite: String,
    pub version: String,
    pub all_passed: bool,
    pub cases_passed: usize,
    pub cases_total: usize,
    pub fixtures_passed: usize,
    pub fixtures_total: usize,
    pub l0_schema_compile_us: u64,
    pub total_elapsed_ms: u64,
    pub cases: Vec<BenchCaseOutcome>,
    pub fixtures: Vec<FixtureOutcome>,
}

pub fn run_bench_suite(bench_dir: &Path) -> Result<BenchSuiteReport> {
    let suite_start = Instant::now();
    let manifest_path = bench_dir.join("manifest.json");
    let manifest_raw = fs::read_to_string(&manifest_path)
        .with_context(|| format!("failed to read {}", manifest_path.display()))?;
    let manifest: BenchManifest = serde_json::from_str(&manifest_raw)
        .with_context(|| format!("failed to parse {}", manifest_path.display()))?;

    let schema_artifact = compile_intent_schema_grammar()?;
    let mut session = IncrementalTrsSession::new();
    let mut case_outcomes = Vec::with_capacity(manifest.cases.len());

    for case in &manifest.cases {
        let outcome = evaluate_contract_case(bench_dir, case, &mut session)?;
        case_outcomes.push(outcome);
    }

    let mut fixture_outcomes = Vec::new();
    for wasm_case in &manifest.fixtures.wasm {
        fixture_outcomes.push(evaluate_wasm_fixture(bench_dir, wasm_case)?);
    }
    for rust_case in &manifest.fixtures.rust {
        fixture_outcomes.push(evaluate_rust_fixture(bench_dir, rust_case)?);
    }

    let cases_passed = case_outcomes.iter().filter(|c| c.passed).count();
    let cases_total = case_outcomes.len();
    let fixtures_passed = fixture_outcomes.iter().filter(|f| f.passed).count();
    let fixtures_total = fixture_outcomes.len();
    let all_passed = cases_passed == cases_total && fixtures_passed == fixtures_total;
    let total_elapsed_ms = u64::try_from(suite_start.elapsed().as_millis()).unwrap_or(u64::MAX);

    Ok(BenchSuiteReport {
        suite: manifest.suite,
        version: manifest.version,
        all_passed,
        cases_passed,
        cases_total,
        fixtures_passed,
        fixtures_total,
        l0_schema_compile_us: schema_artifact.compile_time_us,
        total_elapsed_ms,
        cases: case_outcomes,
        fixtures: fixture_outcomes,
    })
}

fn evaluate_contract_case(
    bench_dir: &Path,
    case: &BenchCase,
    session: &mut IncrementalTrsSession,
) -> Result<BenchCaseOutcome> {
    let path = bench_dir.join(&case.file);
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("failed to read benchmark case {}", path.display()))?;
    let mut notes = Vec::new();

    let parsed = match trs_ir::parse_contract_sap(&raw) {
        Ok(p) => p,
        Err(err) => {
            let passed = !case.expect_parse_ok;
            notes.push(format!("parse error: {err}"));
            return Ok(BenchCaseOutcome {
                id: case.id.clone(),
                category: case.category.clone(),
                passed,
                notes,
                l1_elapsed_us: 0,
                l0_lark_compile_us: 0,
            });
        }
    };

    session.set_raw_contract(raw);
    let analysis_res = session.analyze_current()?;
    let lark_artifact = compile_contract_lark_grammar(&parsed.contract)?;

    let error_conflicts = analysis_res
        .analysis
        .conflicts
        .iter()
        .filter(|c| c.severity == ConflictSeverity::Error)
        .count();
    let warning_conflicts = analysis_res
        .analysis
        .conflicts
        .iter()
        .filter(|c| c.severity == ConflictSeverity::Warning)
        .count();
    let blocking_q = analysis_res.assumptions.blocking_questions.len();
    let reduced = analysis_res.analysis.simplification.steps_eliminated > 0;

    let mut case_ok = case.expect_parse_ok;
    if analysis_res.assumptions.can_proceed_automatically != case.expect_auto_proceed {
        case_ok = false;
        notes.push(format!(
            "auto_proceed mismatch: got {}, expected {}",
            analysis_res.assumptions.can_proceed_automatically, case.expect_auto_proceed
        ));
    }
    if blocking_q < case.expected_min_blocking_questions {
        case_ok = false;
        notes.push(format!(
            "blocking questions {blocking_q} < expected min {}",
            case.expected_min_blocking_questions
        ));
    }
    if analysis_res.analysis.has_blocking_conflicts != case.expect_blocking_conflicts {
        case_ok = false;
        notes.push(format!(
            "blocking_conflicts mismatch: got {}, expected {}",
            analysis_res.analysis.has_blocking_conflicts, case.expect_blocking_conflicts
        ));
    }
    if error_conflicts < case.expected_min_conflicts {
        case_ok = false;
        notes.push(format!(
            "error_conflicts {error_conflicts} < expected min {}",
            case.expected_min_conflicts
        ));
    }
    if (warning_conflicts > 0) != case.expect_warnings
        || warning_conflicts < case.expected_min_warnings
    {
        case_ok = false;
        notes.push(format!(
            "warnings mismatch: got {warning_conflicts}, expected flag={} min={}",
            case.expect_warnings, case.expected_min_warnings
        ));
    }
    if reduced != case.expect_pipeline_reduction {
        case_ok = false;
        notes.push(format!(
            "pipeline reduction mismatch: eliminated={}, expected_reduction={}",
            analysis_res.analysis.simplification.steps_eliminated, case.expect_pipeline_reduction
        ));
    }

    if notes.is_empty() {
        notes.push(format!(
            "ok (blocking_q={blocking_q}, errors={error_conflicts}, warnings={warning_conflicts}, eliminated={})",
            analysis_res.analysis.simplification.steps_eliminated
        ));
    }

    Ok(BenchCaseOutcome {
        id: case.id.clone(),
        category: case.category.clone(),
        passed: case_ok,
        notes,
        l1_elapsed_us: analysis_res.analysis.elapsed_us,
        l0_lark_compile_us: lark_artifact.compile_time_us,
    })
}

fn evaluate_wasm_fixture(bench_dir: &Path, case: &WasmFixtureCase) -> Result<FixtureOutcome> {
    let path = bench_dir.join(&case.file);
    let wat_source = fs::read_to_string(&path)
        .with_context(|| format!("failed to read WAT fixture {}", path.display()))?;
    let req = WasmExecRequest {
        wat_source,
        export_fn: case.export_fn.clone(),
        args: case.args.clone(),
        expected: case.expected,
        fuel_limit: case.fuel_limit,
        max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
    };
    let report = run_wasm_sandbox(&req)?;
    let trapped = report.trap_reason.is_some();
    let passed = if case.expect_trap {
        trapped && !report.passed
    } else {
        report.passed && !trapped
    };
    let detail = if trapped {
        format!(
            "trapped ({}) fuel={}/{}",
            report.trap_reason.unwrap_or_default(),
            report.fuel_consumed,
            report.fuel_limit
        )
    } else {
        format!(
            "result={:?} expected={:?} fuel={}/{}",
            report.actual_result, report.expected_result, report.fuel_consumed, report.fuel_limit
        )
    };
    Ok(FixtureOutcome {
        file: case.file.clone(),
        kind: "wasm",
        passed,
        detail,
        compile_us: Some(report.compile_us),
        exec_us: report.exec_us,
        total_us: report.total_us,
    })
}

fn evaluate_rust_fixture(bench_dir: &Path, case: &RustFixtureCase) -> Result<FixtureOutcome> {
    let path = bench_dir.join(&case.file);
    let source = fs::read_to_string(&path)
        .with_context(|| format!("failed to read Rust fixture {}", path.display()))?;
    let report = verify_rust_snippet(&source, case.expect_zero_unwrap, case.expect_zero_unsafe)?;
    let codes: Vec<String> = report
        .diagnostics
        .iter()
        .filter_map(|d| d.code.clone())
        .collect();

    let mut passed = report.passed == case.expect_compile_ok;
    for expected_code in &case.expected_error_codes {
        if !codes.iter().any(|c| c == expected_code) {
            passed = false;
        }
    }
    let detail = format!(
        "passed={} errors={} policy_violations={} codes={:?}",
        report.passed,
        report.error_count,
        report.policy_violations.len(),
        codes
    );
    let total_us = report.elapsed_ms.saturating_mul(1_000);
    Ok(FixtureOutcome {
        file: case.file.clone(),
        kind: "rust",
        passed,
        detail,
        compile_us: Some(total_us),
        exec_us: 0,
        total_us,
    })
}

use std::path::PathBuf;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use trs_ir::{AcceptancePredicate, IntentContract};

use crate::error::VerifierError;
use crate::policy_ast::{scan_rust_policy, scan_rust_project_policy};
use crate::rust_verifier::{
    DEFAULT_RUSTC_TIMEOUT_MS, RustCheckMode, RustProjectVerifyOptions, RustVerificationReport,
    policy_flags_from_contract, verify_rust_project_with_options,
    verify_rust_project_with_options_and_env, verify_rust_snippet_with_timeout,
};
use crate::wasm_sandbox::{WasmExecRequest, run_wasm_sandbox};

/// Concrete verification artifact target(s) evaluated against an [`IntentContract`]'s
/// `acceptance` predicates.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractVerifyTarget {
    pub project_dir: Option<PathBuf>,
    pub rust_snippet: Option<String>,
    pub wat_source: Option<String>,
    #[serde(default)]
    pub use_cranelift: bool,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// Outcome of evaluating a single [`trs_ir::AcceptancePredicate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PredicateOutcome {
    pub predicate: String,
    pub passed: bool,
    pub elapsed_ms: u64,
    pub detail: String,
}

/// Aggregated report returned by [`verify_contract_acceptance`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractAcceptanceReport {
    pub contract_id: String,
    pub all_passed: bool,
    pub passed_count: usize,
    pub total_count: usize,
    pub outcomes: Vec<PredicateOutcome>,
    pub total_elapsed_ms: u64,
}

/// Deterministically executes every [`trs_ir::AcceptancePredicate`] declared in
/// `contract.acceptance` against `target`, honoring the contract's `ZeroUnsafe` and
/// `NoPanicInLib` hard constraints.
///
/// If `contract.acceptance` is empty, returns `all_passed = false` with an explicit failing
/// outcome explaining that no acceptance predicates were declared.
pub fn verify_contract_acceptance(
    contract: &IntentContract,
    target: &ContractVerifyTarget,
) -> Result<ContractAcceptanceReport, VerifierError> {
    let total_start = Instant::now();
    let contract_id = contract.id.as_str().to_owned();

    if contract.acceptance.is_empty() {
        let outcome = PredicateOutcome {
            predicate: "none".to_owned(),
            passed: false,
            elapsed_ms: 0,
            detail: "IntentContract declares no acceptance predicates; at least one verifier predicate is required".to_owned(),
        };
        return Ok(ContractAcceptanceReport {
            contract_id,
            all_passed: false,
            passed_count: 0,
            total_count: 1,
            outcomes: vec![outcome],
            total_elapsed_ms: duration_to_millis(total_start),
        });
    }

    let (enforce_no_unwrap, enforce_zero_unsafe) = policy_flags_from_contract(contract);
    let mut outcomes = Vec::with_capacity(contract.acceptance.len());
    let mut observed_compile: Option<(u64, bool)> = None;

    for predicate in &contract.acceptance {
        let outcome = evaluate_predicate(
            predicate,
            target,
            enforce_no_unwrap,
            enforce_zero_unsafe,
            &mut observed_compile,
        )?;
        outcomes.push(outcome);
    }

    let total_count = outcomes.len();
    let passed_count = outcomes.iter().filter(|o| o.passed).count();
    let all_passed = total_count > 0 && passed_count == total_count;

    Ok(ContractAcceptanceReport {
        contract_id,
        all_passed,
        passed_count,
        total_count,
        outcomes,
        total_elapsed_ms: duration_to_millis(total_start),
    })
}

fn evaluate_predicate(
    predicate: &AcceptancePredicate,
    target: &ContractVerifyTarget,
    enforce_no_unwrap: bool,
    enforce_zero_unsafe: bool,
    observed_compile: &mut Option<(u64, bool)>,
) -> Result<PredicateOutcome, VerifierError> {
    match predicate {
        AcceptancePredicate::CargoCheckClean => eval_cargo_check_clean(
            target,
            enforce_no_unwrap,
            enforce_zero_unsafe,
            observed_compile,
        ),
        AcceptancePredicate::ClippyClean { deny_warnings } => eval_clippy_clean(
            target,
            *deny_warnings,
            enforce_no_unwrap,
            enforce_zero_unsafe,
        ),
        AcceptancePredicate::UnitTestsPass { min_tests } => {
            eval_unit_tests_pass(target, *min_tests, enforce_no_unwrap, enforce_zero_unsafe)
        }
        AcceptancePredicate::PropertyTestsPass { cases } => {
            eval_property_tests_pass(target, *cases, enforce_no_unwrap, enforce_zero_unsafe)
        }
        AcceptancePredicate::ZeroUnwrapInLib => {
            eval_zero_unwrap_in_lib(target, enforce_zero_unsafe)
        }
        AcceptancePredicate::WasmExecEquals { export_fn, .. } => {
            eval_wasm_exec_equals(predicate, export_fn, target)
        }
        AcceptancePredicate::CompileLatencyUnderMs { budget_ms } => eval_compile_latency_under_ms(
            target,
            *budget_ms,
            enforce_no_unwrap,
            enforce_zero_unsafe,
            observed_compile,
        ),
    }
}

fn eval_cargo_check_clean(
    target: &ContractVerifyTarget,
    enforce_no_unwrap: bool,
    enforce_zero_unsafe: bool,
    observed_compile: &mut Option<(u64, bool)>,
) -> Result<PredicateOutcome, VerifierError> {
    let label = "cargo_check_clean".to_owned();
    if let Some(dir) = &target.project_dir {
        let report = verify_rust_project_with_options(
            dir,
            &RustProjectVerifyOptions {
                mode: RustCheckMode::CargoCheck,
                use_cranelift: target.use_cranelift,
                enforce_no_unwrap,
                enforce_zero_unsafe,
                clippy_deny_warnings: false,
                timeout_ms: target.timeout_ms,
            },
        )?;
        let compile_ok = report.error_count == 0 && report.passed;
        *observed_compile = Some((report.elapsed_ms, compile_ok));
        Ok(PredicateOutcome {
            predicate: label,
            passed: report.passed,
            elapsed_ms: report.elapsed_ms,
            detail: summarize_rust_report("cargo check", &report),
        })
    } else if let Some(snippet) = &target.rust_snippet {
        let timeout_ms = target.timeout_ms.unwrap_or(DEFAULT_RUSTC_TIMEOUT_MS);
        let report = verify_rust_snippet_with_timeout(
            snippet,
            enforce_no_unwrap,
            enforce_zero_unsafe,
            timeout_ms,
        )?;
        let compile_ok = report.error_count == 0 && report.passed;
        *observed_compile = Some((report.elapsed_ms, compile_ok));
        Ok(PredicateOutcome {
            predicate: label,
            passed: report.passed,
            elapsed_ms: report.elapsed_ms,
            detail: summarize_rust_report("rustc --emit=metadata", &report),
        })
    } else {
        Ok(PredicateOutcome {
            predicate: label,
            passed: false,
            elapsed_ms: 0,
            detail: "missing target: CargoCheckClean requires project_dir or rust_snippet"
                .to_owned(),
        })
    }
}

fn eval_clippy_clean(
    target: &ContractVerifyTarget,
    deny_warnings: bool,
    enforce_no_unwrap: bool,
    enforce_zero_unsafe: bool,
) -> Result<PredicateOutcome, VerifierError> {
    let label = format!("clippy_clean(deny_warnings={deny_warnings})");
    let Some(dir) = &target.project_dir else {
        return Ok(PredicateOutcome {
            predicate: label,
            passed: false,
            elapsed_ms: 0,
            detail: "missing target: ClippyClean requires project_dir".to_owned(),
        });
    };

    let report = verify_rust_project_with_options(
        dir,
        &RustProjectVerifyOptions {
            mode: RustCheckMode::CargoClippy,
            use_cranelift: target.use_cranelift,
            enforce_no_unwrap,
            enforce_zero_unsafe,
            clippy_deny_warnings: deny_warnings,
            timeout_ms: target.timeout_ms,
        },
    )?;

    let passed = report.passed && (!deny_warnings || report.warning_count == 0);
    Ok(PredicateOutcome {
        predicate: label,
        passed,
        elapsed_ms: report.elapsed_ms,
        detail: summarize_rust_report("cargo clippy", &report),
    })
}

fn eval_unit_tests_pass(
    target: &ContractVerifyTarget,
    min_tests: u32,
    enforce_no_unwrap: bool,
    enforce_zero_unsafe: bool,
) -> Result<PredicateOutcome, VerifierError> {
    let label = format!("unit_tests_pass(min_tests={min_tests})");
    let Some(dir) = &target.project_dir else {
        return Ok(PredicateOutcome {
            predicate: label,
            passed: false,
            elapsed_ms: 0,
            detail: "missing target: UnitTestsPass requires project_dir".to_owned(),
        });
    };

    let report = verify_rust_project_with_options(
        dir,
        &RustProjectVerifyOptions {
            mode: RustCheckMode::CargoTest,
            use_cranelift: target.use_cranelift,
            enforce_no_unwrap,
            enforce_zero_unsafe,
            clippy_deny_warnings: false,
            timeout_ms: target.timeout_ms,
        },
    )?;

    let observed = report.tests_passed.unwrap_or(0);
    let passed = report.passed && observed >= min_tests;
    let detail = format!(
        "{}; tests_passed={observed} (required >= {min_tests})",
        summarize_rust_report("cargo test", &report)
    );
    Ok(PredicateOutcome {
        predicate: label,
        passed,
        elapsed_ms: report.elapsed_ms,
        detail,
    })
}

fn eval_property_tests_pass(
    target: &ContractVerifyTarget,
    cases: u32,
    enforce_no_unwrap: bool,
    enforce_zero_unsafe: bool,
) -> Result<PredicateOutcome, VerifierError> {
    let label = format!("property_tests_pass(cases={cases})");
    let Some(dir) = &target.project_dir else {
        return Ok(PredicateOutcome {
            predicate: label,
            passed: false,
            elapsed_ms: 0,
            detail: "missing target: PropertyTestsPass requires project_dir".to_owned(),
        });
    };

    let cases_str = cases.to_string();
    let report = verify_rust_project_with_options_and_env(
        dir,
        &RustProjectVerifyOptions {
            mode: RustCheckMode::CargoTest,
            use_cranelift: target.use_cranelift,
            enforce_no_unwrap,
            enforce_zero_unsafe,
            clippy_deny_warnings: false,
            timeout_ms: target.timeout_ms,
        },
        &[("PROPTEST_CASES", cases_str.as_str())],
    )?;

    let observed = report.tests_passed.unwrap_or(0);
    let passed = report.passed && observed >= 1;
    let detail = format!(
        "{}; PROPTEST_CASES={cases}, tests_passed={observed}",
        summarize_rust_report("cargo test (proptest)", &report)
    );
    Ok(PredicateOutcome {
        predicate: label,
        passed,
        elapsed_ms: report.elapsed_ms,
        detail,
    })
}

fn eval_zero_unwrap_in_lib(
    target: &ContractVerifyTarget,
    enforce_zero_unsafe: bool,
) -> Result<PredicateOutcome, VerifierError> {
    let label = "zero_unwrap_in_lib".to_owned();
    let start = Instant::now();

    if let Some(dir) = &target.project_dir {
        let violations = scan_rust_project_policy(dir, true, enforce_zero_unsafe)?;
        let passed = violations.is_empty();
        let detail = if passed {
            "clean: 0 policy violations under src/".to_owned()
        } else {
            format!(
                "{} policy violation(s): {}",
                violations.len(),
                violations.join("; ")
            )
        };
        Ok(PredicateOutcome {
            predicate: label,
            passed,
            elapsed_ms: duration_to_millis(start),
            detail,
        })
    } else if let Some(snippet) = &target.rust_snippet {
        let scan = scan_rust_policy(snippet);
        let violations = scan.format_violations(true, enforce_zero_unsafe);
        let passed = !scan.ast_parse_failed && violations.is_empty();
        let detail = if scan.ast_parse_failed {
            "AST parse failed on rust_snippet; cannot certify ZeroUnwrapInLib".to_owned()
        } else if violations.is_empty() {
            "clean: 0 policy violations in rust_snippet".to_owned()
        } else {
            format!(
                "{} policy violation(s): {}",
                violations.len(),
                violations.join("; ")
            )
        };
        Ok(PredicateOutcome {
            predicate: label,
            passed,
            elapsed_ms: duration_to_millis(start),
            detail,
        })
    } else {
        Ok(PredicateOutcome {
            predicate: label,
            passed: false,
            elapsed_ms: 0,
            detail: "missing target: ZeroUnwrapInLib requires project_dir or rust_snippet"
                .to_owned(),
        })
    }
}

fn eval_wasm_exec_equals(
    predicate: &AcceptancePredicate,
    export_fn: &str,
    target: &ContractVerifyTarget,
) -> Result<PredicateOutcome, VerifierError> {
    let label = format!("wasm_exec_equals({export_fn})");
    let Some(wat_source) = &target.wat_source else {
        return Ok(PredicateOutcome {
            predicate: label,
            passed: false,
            elapsed_ms: 0,
            detail: "missing target: WasmExecEquals requires wat_source".to_owned(),
        });
    };

    let start = Instant::now();
    let req = WasmExecRequest::from_acceptance(wat_source.as_str(), predicate)?;
    let report = run_wasm_sandbox(&req)?;
    let detail = format!(
        "actual={:?}, expected={:?}, fuel={}/{}, compile_us={}, exec_us={}, trap={:?}",
        report.actual_result,
        report.expected_result,
        report.fuel_consumed,
        report.fuel_limit,
        report.compile_us,
        report.exec_us,
        report.trap_reason
    );

    Ok(PredicateOutcome {
        predicate: label,
        passed: report.passed,
        elapsed_ms: duration_to_millis(start),
        detail,
    })
}

fn eval_compile_latency_under_ms(
    target: &ContractVerifyTarget,
    budget_ms: u64,
    enforce_no_unwrap: bool,
    enforce_zero_unsafe: bool,
    observed_compile: &mut Option<(u64, bool)>,
) -> Result<PredicateOutcome, VerifierError> {
    let label = format!("compile_latency_under_ms(budget_ms={budget_ms})");

    let (measured_ms, compile_ok) = if let Some(cached) = *observed_compile {
        cached
    } else if let Some(dir) = &target.project_dir {
        let report = verify_rust_project_with_options(
            dir,
            &RustProjectVerifyOptions {
                mode: RustCheckMode::CargoCheck,
                use_cranelift: target.use_cranelift,
                enforce_no_unwrap,
                enforce_zero_unsafe,
                clippy_deny_warnings: false,
                timeout_ms: target.timeout_ms,
            },
        )?;
        let res = (report.elapsed_ms, report.error_count == 0 && report.passed);
        *observed_compile = Some(res);
        res
    } else if let Some(snippet) = &target.rust_snippet {
        let timeout_ms = target.timeout_ms.unwrap_or(DEFAULT_RUSTC_TIMEOUT_MS);
        let report = verify_rust_snippet_with_timeout(
            snippet,
            enforce_no_unwrap,
            enforce_zero_unsafe,
            timeout_ms,
        )?;
        let res = (report.elapsed_ms, report.error_count == 0 && report.passed);
        *observed_compile = Some(res);
        res
    } else {
        return Ok(PredicateOutcome {
            predicate: label,
            passed: false,
            elapsed_ms: 0,
            detail: "missing target: CompileLatencyUnderMs requires project_dir or rust_snippet"
                .to_owned(),
        });
    };

    let passed = compile_ok && measured_ms <= budget_ms;
    let detail = if !compile_ok {
        format!("compilation failed in {measured_ms}ms (budget {budget_ms}ms)")
    } else if passed {
        format!("compiled in {measured_ms}ms <= budget {budget_ms}ms")
    } else {
        format!("compiled in {measured_ms}ms > budget {budget_ms}ms")
    };

    Ok(PredicateOutcome {
        predicate: label,
        passed,
        elapsed_ms: measured_ms,
        detail,
    })
}

fn summarize_rust_report(tool: &str, report: &RustVerificationReport) -> String {
    format!(
        "{tool}: passed={}, errors={}, warnings={}, policy_violations={}",
        report.passed,
        report.error_count,
        report.warning_count,
        report.policy_violations.len()
    )
}

fn duration_to_millis(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

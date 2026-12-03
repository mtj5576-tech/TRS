//! L2 fast Rust verification, Wasmtime fuel-metered sandbox, and AlphaVerus-inspired
//! Treefinement repair search.

pub mod error;
pub mod rust_verifier;
pub mod treefinement;
pub mod wasm_sandbox;

pub use error::VerifierError;
pub use rust_verifier::{
    AciDiagnostic, PolicyScanReport, PolicyViolation, PolicyViolationKind, RustCheckMode,
    RustVerificationReport, policy_flags_from_contract, scan_rust_policy, verify_rust_project,
    verify_rust_snippet,
};
pub use treefinement::{
    CandidateInput, CandidateNode, RepairTree, TreefinementSummary, compute_artifact_hash,
};
pub use wasm_sandbox::{WasmExecReport, WasmExecRequest, run_wasm_sandbox};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_rust_snippet_passes_clean_safe_code() {
        let code = r"
pub fn safe_divide(a: i64, b: i64) -> Option<i64> {
    if b == 0 {
        None
    } else {
        Some(a / b)
    }
}

pub fn sum_slice(values: &[i64]) -> i64 {
    values.iter().copied().sum()
}
";
        let report = verify_rust_snippet(code, true, true)
            .expect("clean snippet should invoke rustc without error");

        assert!(report.passed, "expected clean snippet to pass: {report:?}");
        assert_eq!(report.mode, RustCheckMode::EmitMetadata);
        assert_eq!(report.error_count, 0);
        assert_eq!(report.policy_violations, Vec::<String>::new());
        assert_eq!(report.diagnostics, Vec::<AciDiagnostic>::new());
    }

    #[test]
    fn verify_rust_snippet_catches_borrow_checker_e0382_with_exact_code_and_line() {
        let code = r#"pub fn moved_value() -> usize {
    let text = String::from("trs");
    let moved = text;
    let _len = moved.len();
    text.len()
}
"#;
        let report = verify_rust_snippet(code, true, true)
            .expect("rustc metadata check should execute cleanly");

        assert!(!report.passed);
        assert_eq!(report.mode, RustCheckMode::EmitMetadata);
        assert_eq!(report.error_count, 1);

        let diag = report
            .diagnostics
            .iter()
            .find(|d| d.code.as_deref() == Some("E0382"))
            .expect("expected E0382 borrow-checker diagnostic");
        assert_eq!(diag.level, "error");
        assert_eq!(diag.line, Some(5));
        assert!(diag.column.is_some());
        assert!(diag.message.contains("moved"));
    }

    #[test]
    fn verify_rust_snippet_catches_type_mismatch_e0308_with_exact_code_and_line() {
        let code = r#"pub fn bad_return() -> i32 {
    let value: &str = "not an integer";
    value
}
"#;
        let report = verify_rust_snippet(code, true, true)
            .expect("rustc metadata check should execute cleanly");

        assert!(!report.passed);
        assert_eq!(report.error_count, 1);

        let diag = report
            .diagnostics
            .iter()
            .find(|d| d.code.as_deref() == Some("E0308"))
            .expect("expected E0308 type-mismatch diagnostic");
        assert_eq!(diag.level, "error");
        assert_eq!(diag.line, Some(3));
        assert!(diag.message.contains("mismatched types"));
    }

    #[test]
    fn verify_rust_snippet_catches_policy_violations_and_ignores_cfg_test_blocks() {
        let code = r#"pub fn risky(input: Option<i32>) -> i32 {
    let a = input.unwrap();
    let b = input.expect("missing value");
    let raw = &a as *const i32;
    let c = unsafe { *raw };
    a + b + c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowed_inside_tests() {
        let val = Some(42).unwrap();
        let val2 = Some(7).expect("ok in test");
        let ptr = &val as *const i32;
        let read = unsafe { *ptr };
        assert_eq!(val + val2 + read, 91);
    }
}
"#;
        let scan = scan_rust_policy(code);
        assert_eq!(scan.unwrap_lines, vec![2]);
        assert_eq!(scan.expect_lines, vec![3]);
        assert_eq!(scan.unsafe_lines, vec![5]);
        assert_eq!(scan.violations.len(), 3);

        let report = verify_rust_snippet(code, true, true)
            .expect("snippet should compile and run policy check");
        assert!(!report.passed);
        assert_eq!(report.error_count, 0);
        assert_eq!(report.policy_violations.len(), 3);
        assert!(report.policy_violations[0].contains("line 2"));
        assert!(report.policy_violations[1].contains("line 3"));
        assert!(report.policy_violations[2].contains("line 5"));

        // When policy checks are disabled, the same snippet compiles cleanly.
        let relaxed = verify_rust_snippet(code, false, false)
            .expect("relaxed snippet should pass rustc check");
        assert!(relaxed.passed);
        assert_eq!(relaxed.policy_violations, Vec::<String>::new());
    }

    #[test]
    fn policy_scanner_ignores_comments_strings_and_unwrap_or() {
        let code = r##"
// Do not call .unwrap() or unsafe { } in production code!
/* Also ignore nested /* .expect("nope") and unsafe { } */ comments */
pub fn safe_defaults(opt: Option<i32>) -> &'static str {
    let _x = opt.unwrap_or(0);
    let _y = opt.unwrap_or_default();
    let _s = "literal .unwrap() .expect( unsafe {";
    let _raw = r#"raw string .unwrap() unsafe { }"#;
    "ok"
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_unwrap_allowed() {
        let _ = Some(1).unwrap();
    }
}
"##;
        let scan = scan_rust_policy(code);
        assert_eq!(scan.unwrap_lines, Vec::<u32>::new());
        assert_eq!(scan.expect_lines, Vec::<u32>::new());
        assert_eq!(scan.unsafe_lines, Vec::<u32>::new());
        assert_eq!(scan.violations, Vec::<PolicyViolation>::new());
    }

    #[test]
    fn wasm_sandbox_runs_addition_and_factorial_and_validates_expected_output() {
        let add_wat = r#"
(module
  (func (export "add") (param i64 i64) (result i64)
    local.get 0
    local.get 1
    i64.add))
"#;
        let add_req = WasmExecRequest {
            wat_source: add_wat.to_owned(),
            export_fn: "add".to_owned(),
            args: vec![19, 23],
            expected: Some(42),
            fuel_limit: 10_000,
        };
        let add_report = run_wasm_sandbox(&add_req).expect("add WAT should execute");
        assert!(add_report.passed);
        assert_eq!(add_report.actual_result, Some(42));
        assert_eq!(add_report.expected_result, Some(42));
        assert!(add_report.fuel_consumed > 0);
        assert!(add_report.fuel_consumed <= add_report.fuel_limit);
        assert!(add_report.trap_reason.is_none());

        let fact_wat = r#"
(module
  (func $fact (export "fact") (param $n i64) (result i64)
    (local $acc i64)
    (local.set $acc (i64.const 1))
    (block $break
      (loop $continue
        (br_if $break (i64.le_s (local.get $n) (i64.const 1)))
        (local.set $acc (i64.mul (local.get $acc) (local.get $n)))
        (local.set $n (i64.sub (local.get $n) (i64.const 1)))
        (br $continue)))
    (local.get $acc)))
"#;
        let fact_req = WasmExecRequest {
            wat_source: fact_wat.to_owned(),
            export_fn: "fact".to_owned(),
            args: vec![10],
            expected: Some(3_628_800),
            fuel_limit: 50_000,
        };
        let fact_report = run_wasm_sandbox(&fact_req).expect("factorial WAT should execute");
        assert!(fact_report.passed);
        assert_eq!(fact_report.actual_result, Some(3_628_800));
        assert!(fact_report.fuel_consumed > 0);
        assert!(fact_report.trap_reason.is_none());

        // Mismatched expected output sets passed=false without returning Err.
        let mismatch_req = WasmExecRequest {
            expected: Some(999),
            ..fact_req
        };
        let mismatch_report =
            run_wasm_sandbox(&mismatch_req).expect("mismatched expectation returns Ok report");
        assert!(!mismatch_report.passed);
        assert_eq!(mismatch_report.actual_result, Some(3_628_800));
        assert_eq!(mismatch_report.expected_result, Some(999));
        assert!(mismatch_report.trap_reason.is_none());
    }

    #[test]
    fn wasm_sandbox_deterministically_traps_infinite_loop_via_fuel_exhaustion() {
        let inf_loop_wat = r#"
(module
  (func (export "spin") (result i64)
    (loop $forever
      (br $forever))
    (i64.const 0)))
"#;
        let req = WasmExecRequest {
            wat_source: inf_loop_wat.to_owned(),
            export_fn: "spin".to_owned(),
            args: vec![],
            expected: Some(0),
            fuel_limit: 1_000,
        };

        let report = run_wasm_sandbox(&req)
            .expect("fuel exhaustion trap must return deterministic Ok(WasmExecReport)");
        assert!(!report.passed);
        assert_eq!(report.actual_result, None);
        assert_eq!(report.expected_result, Some(0));
        assert_eq!(report.fuel_limit, 1_000);
        assert!(report.fuel_consumed > 0);
        let reason = report
            .trap_reason
            .as_deref()
            .expect("trap_reason must be populated on OutOfFuel");
        assert!(
            reason.contains("OutOfFuel") || reason.contains("fuel"),
            "unexpected trap_reason: {reason}"
        );
    }

    #[test]
    fn wasm_sandbox_rejects_excessive_arity_and_invalid_wat() {
        let bad_arity = WasmExecRequest {
            wat_source: "(module)".to_owned(),
            export_fn: "f".to_owned(),
            args: vec![1, 2, 3, 4, 5],
            expected: None,
            fuel_limit: 1_000,
        };
        assert!(matches!(
            run_wasm_sandbox(&bad_arity),
            Err(VerifierError::InvalidRequest { .. })
        ));

        let bad_wat = WasmExecRequest {
            wat_source: "(module (invalid syntax".to_owned(),
            export_fn: "f".to_owned(),
            args: vec![],
            expected: None,
            fuel_limit: 1_000,
        };
        assert!(matches!(
            run_wasm_sandbox(&bad_wat),
            Err(VerifierError::WasmCompile { .. })
        ));
    }

    #[test]
    fn repair_tree_backtracks_when_child_worsens_diagnostics() {
        let mut tree = RepairTree::new();
        assert!(tree.select_best_frontier().is_none());
        assert!(!tree.has_passed());

        let root_id = tree
            .record_candidate(CandidateInput {
                parent_id: None,
                round: 0,
                error_count: 2,
                warning_count: 1,
                policy_violation_count: 0,
                passed: false,
                summary: "initial draft with 2 borrow errors".to_owned(),
                artifact_hash: compute_artifact_hash("v0"),
            })
            .id;

        let improved_id = tree
            .record_candidate(CandidateInput {
                parent_id: Some(root_id),
                round: 1,
                error_count: 1,
                warning_count: 0,
                policy_violation_count: 0,
                passed: false,
                summary: "fixed first borrow error".to_owned(),
                artifact_hash: compute_artifact_hash("v1"),
            })
            .id;
        assert_eq!(tree.select_best_frontier().map(|n| n.id), Some(improved_id));

        // Regression step: child introduces 4 compiler errors -> must backtrack to `improved_id`!
        let _regressed_id = tree
            .record_candidate(CandidateInput {
                parent_id: Some(improved_id),
                round: 2,
                error_count: 4,
                warning_count: 2,
                policy_violation_count: 1,
                passed: false,
                summary: "bad refactor worsened error count".to_owned(),
                artifact_hash: compute_artifact_hash("v2-bad"),
            })
            .id;
        assert_eq!(
            tree.select_best_frontier().map(|n| n.id),
            Some(improved_id),
            "Treefinement must backtrack to lower-penalty parent when child worsens diagnostics"
        );

        // Equal-penalty tie breaks in favor of newest round.
        let tied_id = tree
            .record_candidate(CandidateInput {
                parent_id: Some(improved_id),
                round: 3,
                error_count: 1,
                warning_count: 0,
                policy_violation_count: 0,
                passed: false,
                summary: "alternative patch with equal error count".to_owned(),
                artifact_hash: compute_artifact_hash("v3-tie"),
            })
            .id;
        assert_eq!(tree.select_best_frontier().map(|n| n.id), Some(tied_id));

        // Final passing candidate wins immediately.
        let passing_id = tree
            .record_candidate(CandidateInput {
                parent_id: Some(tied_id),
                round: 4,
                error_count: 0,
                warning_count: 0,
                policy_violation_count: 0,
                passed: true,
                summary: "all checks and policies passed".to_owned(),
                artifact_hash: compute_artifact_hash("v4-pass"),
            })
            .id;

        assert!(tree.has_passed());
        assert_eq!(tree.select_best_frontier().map(|n| n.id), Some(passing_id));

        let summary = tree.summary();
        assert!(summary.passed);
        assert_eq!(summary.total_candidates, 5);
        assert_eq!(summary.max_round, 4);
        assert_eq!(summary.best_candidate_id, Some(passing_id));
        assert_eq!(summary.best_penalty_score, Some(0));
        assert_eq!(summary.regression_count, 1);
        assert_eq!(summary.backtrack_count, 1);

        let lineage_ids: Vec<usize> = tree.lineage(passing_id).into_iter().map(|n| n.id).collect();
        assert_eq!(lineage_ids, vec![root_id, improved_id, tied_id, passing_id]);
    }

    #[test]
    fn rustflags_helper_appends_cranelift_cleanly() {
        assert_eq!(rust_verifier::build_rustflags(None, false), None);
        assert_eq!(
            rust_verifier::build_rustflags(None, true).as_deref(),
            Some("-Zcodegen-backend=cranelift")
        );
        assert_eq!(
            rust_verifier::build_rustflags(Some("-C target-cpu=native"), true).as_deref(),
            Some("-C target-cpu=native -Zcodegen-backend=cranelift")
        );
        assert_eq!(
            rust_verifier::build_rustflags(Some("-Zcodegen-backend=cranelift"), true).as_deref(),
            Some("-Zcodegen-backend=cranelift")
        );
    }

    #[test]
    fn ansi_stripping_and_diagnostic_dedup_work() {
        let noisy_json = concat!(
            "{\"reason\":\"compiler-message\",\"message\":{\"level\":\"\u{1b}[31merror\u{1b}[0m\",\"message\":\"mismatched types\",\"code\":{\"code\":\"E0308\"},\"spans\":[{\"file_name\":\"src/lib.rs\",\"line_start\":10,\"column_start\":5,\"is_primary\":true,\"label\":\"expected `u64`, found `i64`\"}],\"children\":[{\"level\":\"help\",\"message\":\"try converting\",\"spans\":[{\"suggested_replacement\":\"val as u64\"}]}]}}\n",
            "{\"reason\":\"compiler-message\",\"message\":{\"level\":\"error\",\"message\":\"mismatched types\",\"code\":{\"code\":\"E0308\"},\"spans\":[{\"file_name\":\"src/lib.rs\",\"line_start\":10,\"column_start\":5,\"is_primary\":true,\"label\":\"expected `u64`, found `i64`\"}],\"children\":[{\"level\":\"help\",\"message\":\"try converting\",\"spans\":[{\"suggested_replacement\":\"val as u64\"}]}]}}\n",
            "{\"reason\":\"compiler-message\",\"message\":{\"level\":\"error\",\"message\":\"aborting due to 1 previous error\",\"code\":null,\"spans\":[],\"children\":[]}}\n"
        );
        let parsed = rust_verifier::parse_compiler_diagnostics(noisy_json, "");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].level, "error");
        assert_eq!(parsed[0].code.as_deref(), Some("E0308"));
        assert_eq!(parsed[0].file.as_deref(), Some("src/lib.rs"));
        assert_eq!(parsed[0].line, Some(10));
        assert_eq!(parsed[0].column, Some(5));
        assert_eq!(
            parsed[0].suggestion.as_deref(),
            Some("try converting: `val as u64`")
        );
    }

    #[test]
    fn wasm_sandbox_supports_four_args_and_acceptance_predicate_bridge() {
        let sum4_wat = r#"
(module
  (func (export "sum4") (param i64 i64 i64 i64) (result i64)
    local.get 0
    local.get 1
    i64.add
    local.get 2
    i64.add
    local.get 3
    i64.add))
"#;
        let predicate = trs_ir::AcceptancePredicate::WasmExecEquals {
            export_fn: "sum4".to_owned(),
            args: vec![10, 20, 30, 40],
            expected: 100,
            fuel_limit: 5_000,
        };
        let req = WasmExecRequest::from_acceptance(sum4_wat, &predicate)
            .expect("WasmExecEquals predicate should convert");
        let report = run_wasm_sandbox(&req).expect("4-arg WAT should execute");
        assert!(report.passed);
        assert_eq!(report.actual_result, Some(100));
        assert_eq!(report.expected_result, Some(100));
    }

    #[test]
    fn verify_rust_project_runs_cargo_check_on_temp_project() {
        let dir = tempfile::TempDir::new().expect("create temp project dir");
        std::fs::write(
            dir.path().join("Cargo.toml"),
            r#"[package]
name = "trs_temp_sample"
version = "0.1.0"
edition = "2024"
"#,
        )
        .expect("write Cargo.toml");
        let src_dir = dir.path().join("src");
        std::fs::create_dir(&src_dir).expect("create src dir");
        std::fs::write(
            src_dir.join("lib.rs"),
            "pub fn add(a: i64, b: i64) -> i64 { a + b }\n",
        )
        .expect("write lib.rs");

        let report = verify_rust_project(dir.path(), RustCheckMode::CargoCheck, false)
            .expect("cargo check should succeed");
        assert!(report.passed, "expected cargo check pass: {report:?}");
        assert_eq!(report.mode, RustCheckMode::CargoCheck);
        assert_eq!(report.error_count, 0);

        // Passing EmitMetadata on a directory returns InvalidRequest.
        assert!(matches!(
            verify_rust_project(dir.path(), RustCheckMode::EmitMetadata, false),
            Err(VerifierError::InvalidRequest { .. })
        ));
    }
}

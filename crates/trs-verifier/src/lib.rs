//! L2 fast Rust verification, L3 Kani/Verus formal verification, Wasmtime fuel-metered sandbox,
//! `syn` AST safety policy scanner, unified `IntentContract` acceptance runner, and
//! AlphaVerus-inspired Treefinement repair search.

pub mod acceptance;
pub mod error;
pub mod formal_verifier;
pub mod policy_ast;
pub mod rust_verifier;
pub mod treefinement;
pub mod wasm_sandbox;

pub use acceptance::{
    ContractAcceptanceReport, ContractVerifyTarget, PredicateOutcome, verify_contract_acceptance,
};
pub use error::VerifierError;
pub use formal_verifier::{
    FormalExecutionMode, FormalProver, FormalTargetSpec, FormalVerificationReport,
    FormalVerifyRequest, ProverAvailability, detect_prover_availability, generate_formal_harness,
    verify_formal,
};
pub use policy_ast::{
    PolicyScanReport, PolicyViolation, PolicyViolationKind, scan_rust_policy,
    scan_rust_project_policy,
};
pub use rust_verifier::{
    AciDiagnostic, DEFAULT_CARGO_TIMEOUT_MS, DEFAULT_RUSTC_TIMEOUT_MS, RustCheckMode,
    RustProjectVerifyOptions, RustVerificationReport, policy_flags_from_contract,
    run_command_with_timeout, verify_cranelift_supported, verify_rust_project,
    verify_rust_project_with_options, verify_rust_snippet,
};
pub use treefinement::{
    CandidateInput, CandidateNode, RepairTree, TreefinementSummary, compute_artifact_hash,
};
pub use wasm_sandbox::{
    DEFAULT_MAX_MEMORY_BYTES, DEFAULT_MAX_TABLE_ELEMENTS, WasmExecReport, WasmExecRequest,
    run_wasm_sandbox,
};

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::time::Instant;

    use trs_ir::{
        AcceptancePredicate, ContractId, CrateKind, HardConstraint, HumanAgencyLevel,
        IntentContract, NonEmptyText, SoftwareTaskKind, TargetLanguage,
    };

    use super::*;

    fn create_temp_cargo_project(lib_source: &str) -> tempfile::TempDir {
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
        std::fs::write(src_dir.join("lib.rs"), lib_source).expect("write lib.rs");
        dir
    }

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
        assert!(!scan.ast_parse_failed);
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
        assert!(!scan.ast_parse_failed);
        assert_eq!(scan.unwrap_lines, Vec::<u32>::new());
        assert_eq!(scan.expect_lines, Vec::<u32>::new());
        assert_eq!(scan.panic_lines, Vec::<u32>::new());
        assert_eq!(scan.unsafe_lines, Vec::<u32>::new());
        assert_eq!(scan.violations, Vec::<PolicyViolation>::new());
    }

    #[test]
    fn syn_ast_policy_scanner_catches_rust_2024_unsafe_and_all_panic_constructs() {
        let code = r#"
// Comments mentioning async unsafe fn, panic!("boom"), todo!(), Option::unwrap(x) are ignored.
pub const DOC: &str = "unsafe extern \"C\" {} #[unsafe(no_mangle)] . unwrap () unreachable!()";

pub async unsafe fn bad_async() {}
pub const unsafe fn bad_const() -> i32 { 1 }
pub unsafe extern "C" fn bad_extern() {}

#[unsafe(no_mangle)]
pub extern "C" fn exported_symbol() {}

unsafe extern "C" {
    fn foreign_call();
}

pub unsafe trait UnsafeMarker {
    unsafe fn touch(&self);
}

struct Holder;

unsafe impl UnsafeMarker for Holder {
    unsafe fn touch(&self) {}
}

pub fn panic_and_unwrap_variants(opt: Option<i32>, res: Result<i32, &'static str>) -> i32 {
    let _ok1 = opt.unwrap_or(0);
    let _ok2 = opt.unwrap_or_else(|| 1);
    let _ok3 = opt.unwrap_or_default();
    let a = Option::unwrap(opt);
    let b = Result::expect(res, "e");
    let c = opt . unwrap ();
    if a == 0 {
        panic!("boom");
    } else if b == 1 {
        todo!()
    } else if c == 2 {
        unimplemented!()
    } else if a < 0 {
        unreachable!()
    }
    a + b + c
}

#[cfg(test)]
mod tests {
    #[unsafe(no_mangle)]
    pub async unsafe fn allowed_in_cfg_test() {
        let _ = Option::unwrap(Some(1));
        panic!("allowed in test");
    }
}

#[test]
fn standalone_test_fn_ignored() {
    let _ = Result::<i32, &str>::expect(Ok(1), "ok in #[test]");
    todo!();
}
"#;

        let scan = scan_rust_policy(code);
        assert!(!scan.ast_parse_failed);
        assert_eq!(scan.unsafe_lines, vec![5, 6, 7, 9, 12, 16, 17, 22, 23]);
        assert_eq!(scan.unwrap_lines, vec![30, 32]);
        assert_eq!(scan.expect_lines, vec![31]);
        assert_eq!(scan.panic_lines, vec![34, 36, 38, 40]);
        assert_eq!(scan.violations.len(), 16);

        // Unparseable Rust syntax does not panic and sets ast_parse_failed = true.
        let broken = scan_rust_policy("pub fn broken( { ???");
        assert!(broken.ast_parse_failed);
        assert_eq!(broken.violations, Vec::<PolicyViolation>::new());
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
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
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
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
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
    fn wasm_sandbox_blocks_64mib_static_memory_under_16mib_store_limits() {
        // 1024 pages * 64 KiB/page = 64 MiB > DEFAULT_MAX_MEMORY_BYTES (16 MiB).
        let huge_mem_wat = r#"
(module
  (memory 1024)
  (func (export "noop") (result i64)
    (i64.const 1)))
"#;
        let req = WasmExecRequest {
            wat_source: huge_mem_wat.to_owned(),
            export_fn: "noop".to_owned(),
            args: vec![],
            expected: Some(1),
            fuel_limit: 50_000,
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
        };

        let report = run_wasm_sandbox(&req)
            .expect("memory limit violation must return structured Ok(WasmExecReport)");
        assert!(!report.passed);
        assert_eq!(report.actual_result, None);
        let reason = report
            .trap_reason
            .as_deref()
            .expect("trap_reason must be set on StoreLimits rejection");
        assert!(
            reason.contains("ResourceLimitExceeded"),
            "expected ResourceLimitExceeded trap_reason, got: {reason}"
        );
    }

    #[test]
    fn wasm_sandbox_blocks_unbounded_memory_grow_via_store_limits() {
        let grow_bomb_wat = r#"
(module
  (memory 1)
  (func (export "grow_bomb") (result i64)
    (loop $grow_loop
      (drop (memory.grow (i32.const 16)))
      (br $grow_loop))
    (i64.const 0)))
"#;
        let req = WasmExecRequest {
            wat_source: grow_bomb_wat.to_owned(),
            export_fn: "grow_bomb".to_owned(),
            args: vec![],
            expected: Some(0),
            fuel_limit: 10_000_000,
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
        };

        let report = run_wasm_sandbox(&req)
            .expect("unbounded memory.grow must be blocked cleanly via StoreLimits");
        assert!(!report.passed);
        assert_eq!(report.actual_result, None);
        let reason = report
            .trap_reason
            .as_deref()
            .expect("trap_reason must explain memory growth rejection");
        assert!(
            reason.contains("ResourceLimitExceeded"),
            "expected ResourceLimitExceeded trap_reason, got: {reason}"
        );
    }

    #[test]
    fn wasm_sandbox_reports_nonzero_split_compile_exec_and_total_timings() {
        let loop_wat = r#"
(module
  (func (export "sum_to") (param $n i64) (result i64)
    (local $acc i64)
    (block $done
      (loop $step
        (br_if $done (i64.le_s (local.get $n) (i64.const 0)))
        (local.set $acc (i64.add (local.get $acc) (local.get $n)))
        (local.set $n (i64.sub (local.get $n) (i64.const 1)))
        (br $step)))
    (local.get $acc)))
"#;
        let req = WasmExecRequest {
            wat_source: loop_wat.to_owned(),
            export_fn: "sum_to".to_owned(),
            args: vec![5_000],
            expected: Some(12_502_500),
            fuel_limit: 500_000,
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
        };

        let report = run_wasm_sandbox(&req).expect("loop WAT should execute");
        assert!(report.passed);
        assert_eq!(report.actual_result, Some(12_502_500));
        assert!(report.compile_us > 0, "expected compile_us > 0: {report:?}");
        assert!(report.exec_us > 0, "expected exec_us > 0: {report:?}");
        assert_eq!(report.elapsed_us, report.exec_us);
        assert_eq!(
            report.total_us,
            report.compile_us.saturating_add(report.exec_us)
        );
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
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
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
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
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
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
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
        let predicate = AcceptancePredicate::WasmExecEquals {
            export_fn: "sum4".to_owned(),
            args: vec![10, 20, 30, 40],
            expected: 100,
            fuel_limit: 5_000,
        };
        let req = WasmExecRequest::from_acceptance(sum4_wat, &predicate)
            .expect("WasmExecEquals predicate should convert");
        assert_eq!(req.max_memory_bytes, DEFAULT_MAX_MEMORY_BYTES);
        let report = run_wasm_sandbox(&req).expect("4-arg WAT should execute");
        assert!(report.passed);
        assert_eq!(report.actual_result, Some(100));
        assert_eq!(report.expected_result, Some(100));
    }

    #[test]
    fn verify_rust_project_runs_cargo_check_on_temp_project() {
        let dir = create_temp_cargo_project("pub fn add(a: i64, b: i64) -> i64 { a + b }\n");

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

    #[test]
    fn verify_rust_project_with_options_enforces_src_policy_and_clippy_deny_warnings() {
        // 1. Project policy violation (`todo!()` + `#[unsafe(no_mangle)]`) in `src/lib.rs`
        // must fail verification even though Cargo compiles cleanly.
        let policy_dir = create_temp_cargo_project(
            r#"
#[unsafe(no_mangle)]
pub extern "C" fn exported_bad() -> i32 {
    todo!()
}
"#,
        );
        let policy_report = verify_rust_project_with_options(
            policy_dir.path(),
            &RustProjectVerifyOptions {
                mode: RustCheckMode::CargoCheck,
                use_cranelift: false,
                enforce_no_unwrap: true,
                enforce_zero_unsafe: true,
                clippy_deny_warnings: false,
                timeout_ms: None,
            },
        )
        .expect("project verification should run cleanly");
        assert!(!policy_report.passed);
        assert_eq!(policy_report.error_count, 0);
        assert_eq!(policy_report.policy_violations.len(), 2);
        assert!(
            policy_report
                .policy_violations
                .iter()
                .any(|v| v.contains("src/lib.rs:line 2:") && v.contains("ZeroUnsafe")),
            "expected src/lib.rs unsafe attribute violation: {:?}",
            policy_report.policy_violations
        );
        assert!(
            policy_report
                .policy_violations
                .iter()
                .any(|v| v.contains("src/lib.rs:line 4:") && v.contains("NoPanicInLib")),
            "expected src/lib.rs todo! violation: {:?}",
            policy_report.policy_violations
        );

        // 2. Clippy warning fails when clippy_deny_warnings == true.
        let clippy_dir = create_temp_cargo_project(
            r"
pub fn needless_return_example(x: i64) -> i64 {
    return x + 1;
}
",
        );
        let clippy_strict = verify_rust_project_with_options(
            clippy_dir.path(),
            &RustProjectVerifyOptions {
                mode: RustCheckMode::CargoClippy,
                use_cranelift: false,
                enforce_no_unwrap: true,
                enforce_zero_unsafe: true,
                clippy_deny_warnings: true,
                timeout_ms: None,
            },
        )
        .expect("strict clippy run should execute");
        assert!(
            !clippy_strict.passed,
            "expected clippy -D warnings to fail on needless_return: {clippy_strict:?}"
        );
        assert!(clippy_strict.error_count >= 1);
    }

    #[test]
    fn verify_cranelift_supported_rejects_stable_toolchain_cleanly() {
        let version_out = Command::new("rustc")
            .arg("--version")
            .output()
            .expect("rustc --version must run");
        let version_str = String::from_utf8_lossy(&version_out.stdout);
        if !version_str.contains("nightly") {
            let err = verify_cranelift_supported()
                .expect_err("stable rustc must fail cranelift preflight");
            assert!(
                matches!(err, VerifierError::UnsupportedToolchain { ref message } if message.contains("nightly")),
                "unexpected error: {err:?}"
            );
        }
    }

    #[test]
    fn run_command_with_timeout_kills_hanging_process_deterministically() {
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"]);
            c
        } else {
            let mut c = Command::new("sleep");
            c.arg("30");
            c
        };

        let start = Instant::now();
        let res = run_command_with_timeout(&mut cmd, "hang_probe", 250);
        let elapsed = start.elapsed();

        assert!(
            matches!(
                res,
                Err(VerifierError::Timeout {
                    ref command,
                    timeout_ms: 250
                }) if command == "hang_probe"
            ),
            "expected deterministic Timeout error, got: {res:?}"
        );
        assert!(
            elapsed.as_secs() < 10,
            "timeout helper took too long to kill child: {elapsed:?}"
        );
    }

    #[test]
    fn verify_contract_acceptance_executes_multi_predicate_contract_end_to_end() {
        let project_dir = create_temp_cargo_project(
            r#"
pub fn checked_add(a: i64, b: i64) -> Option<i64> {
    a.checked_add(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_numbers_safely() {
        assert_eq!(checked_add(20, 22), Some(42));
        assert_eq!(checked_add(i64::MAX, 1), None);
    }

    #[test]
    fn observes_proptest_cases_when_configured() {
        if let Ok(cases) = std::env::var("PROPTEST_CASES") {
            assert_eq!(cases, "16");
        }
    }
}
"#,
        );
        let wat_source = r#"
(module
  (func (export "add") (param i64 i64) (result i64)
    local.get 0
    local.get 1
    i64.add))
"#;

        let contract = IntentContract {
            id: ContractId::parse("safe-add-contract").expect("valid contract id"),
            title: NonEmptyText::parse("title", "Safe checked addition kernel").expect("valid"),
            raw_intent: NonEmptyText::parse(
                "raw_intent",
                "Implement safe checked addition with unit tests and Wasm equivalence",
            )
            .expect("valid"),
            agency_level: HumanAgencyLevel::H1FullAuto,
            task: SoftwareTaskKind::Codegen {
                target_language: TargetLanguage::Rust,
                crate_kind: CrateKind::Library,
                entry_interface: "checked_add(i64, i64) -> Option<i64>".to_owned(),
            },
            constraints: vec![HardConstraint::ZeroUnsafe, HardConstraint::NoPanicInLib],
            pipeline: vec![],
            assumptions: vec![],
            acceptance: vec![
                AcceptancePredicate::CargoCheckClean,
                AcceptancePredicate::ClippyClean {
                    deny_warnings: true,
                },
                AcceptancePredicate::UnitTestsPass { min_tests: 1 },
                AcceptancePredicate::PropertyTestsPass { cases: 16 },
                AcceptancePredicate::ZeroUnwrapInLib,
                AcceptancePredicate::WasmExecEquals {
                    export_fn: "add".to_owned(),
                    args: vec![20, 22],
                    expected: 42,
                    fuel_limit: 50_000,
                },
                AcceptancePredicate::CompileLatencyUnderMs { budget_ms: 60_000 },
            ],
        };

        let target = ContractVerifyTarget {
            project_dir: Some(project_dir.path().to_path_buf()),
            rust_snippet: None,
            wat_source: Some(wat_source.to_owned()),
            use_cranelift: false,
            timeout_ms: Some(DEFAULT_CARGO_TIMEOUT_MS),
        };

        let report = verify_contract_acceptance(&contract, &target)
            .expect("multi-predicate contract verification should complete");
        assert_eq!(report.contract_id, "safe-add-contract");
        assert!(
            report.all_passed,
            "expected all acceptance predicates to pass: {report:?}"
        );
        assert_eq!(report.total_count, 7);
        assert_eq!(report.passed_count, 7);
        assert_eq!(report.outcomes.len(), 7);

        // Empty acceptance list must return all_passed == false with an explicit outcome.
        let empty_contract = IntentContract {
            acceptance: vec![],
            ..contract
        };
        let empty_report = verify_contract_acceptance(&empty_contract, &target)
            .expect("empty acceptance returns Ok report");
        assert!(!empty_report.all_passed);
        assert_eq!(empty_report.passed_count, 0);
        assert_eq!(empty_report.outcomes.len(), 1);
        assert!(!empty_report.outcomes[0].passed);
    }

    #[test]
    fn formal_verify_kani_synthesizes_harness_and_runs_bounded_fallback_on_clean_source() {
        let source = r"
pub fn safe_div(a: i64, b: i64) -> Option<i64> {
    if b == 0 {
        None
    } else {
        a.checked_div(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn respects_zero_divisor_and_exact_quotient() {
        assert_eq!(safe_div(42, 0), None);
        assert_eq!(safe_div(42, 6), Some(7));
        assert_eq!(safe_div(i64::MIN, -1), None);
    }
}
";
        let target = FormalTargetSpec {
            fn_name: "safe_div".to_owned(),
            preconditions: vec![
                "b != 0".to_owned(),
                "!(a == i64::MIN && b == -1)".to_owned(),
            ],
            postconditions: vec!["result.is_some()".to_owned()],
            invariants: vec!["b != 0".to_owned()],
        };

        let req = FormalVerifyRequest {
            prover: FormalProver::Kani,
            rust_source: source.to_owned(),
            target: target.clone(),
            enforce_zero_unsafe: true,
            enforce_no_unwrap: true,
            run_bounded_fallback: true,
        };
        let report = verify_formal(&req).expect("formal verification request should succeed");

        assert_eq!(report.prover, FormalProver::Kani);
        assert!(report.syntax_and_policy_passed);
        assert_eq!(report.diagnostics, Vec::<AciDiagnostic>::new());
        assert_eq!(report.policy_violations, Vec::<String>::new());
        assert!(report.generated_harness.contains("#[cfg(kani)]"));
        assert!(report.generated_harness.contains("mod kani_proofs"));
        assert!(report.generated_harness.contains("#![forbid(unsafe_code)]"));
        assert!(report.generated_harness.contains("#[kani::proof]"));
        assert!(report.generated_harness.contains("fn verify_safe_div()"));
        assert!(report.generated_harness.contains("kani::assume(b != 0);"));
        assert!(
            report
                .generated_harness
                .contains("assert!(result.is_some(),")
        );

        if !report.availability.installed {
            assert!(!report.formally_proven);
            assert_eq!(
                report.execution_mode,
                FormalExecutionMode::BoundedFallbackChecked
            );
            assert_eq!(report.bounded_checks_passed, Some(true));
        }

        // Without bounded fallback enabled, only harness synthesis + L2 check runs when absent.
        let req_no_fallback = FormalVerifyRequest {
            run_bounded_fallback: false,
            target,
            ..req
        };
        let report_no_fallback =
            verify_formal(&req_no_fallback).expect("syntax-only formal check should succeed");
        assert!(report_no_fallback.syntax_and_policy_passed);
        if !report_no_fallback.availability.installed {
            assert!(!report_no_fallback.formally_proven);
            assert_eq!(
                report_no_fallback.execution_mode,
                FormalExecutionMode::HarnessSynthesizedAndSyntaxChecked
            );
            assert_eq!(report_no_fallback.bounded_checks_passed, None);
        }
    }

    #[test]
    fn formal_verify_kani_bounded_fallback_reports_failing_embedded_tests() {
        let source = r"
pub fn add(a: i64, b: i64) -> i64 {
    a + b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intentionally_failing_invariant_check() {
        assert_eq!(add(2, 2), 5);
    }
}
";
        let req = FormalVerifyRequest {
            prover: FormalProver::Kani,
            rust_source: source.to_owned(),
            target: FormalTargetSpec {
                fn_name: "add".to_owned(),
                preconditions: vec![],
                postconditions: vec!["result == a + b".to_owned()],
                invariants: vec![],
            },
            enforce_zero_unsafe: true,
            enforce_no_unwrap: true,
            run_bounded_fallback: true,
        };
        let report = verify_formal(&req).expect("fallback test failure returns Ok report");
        assert!(report.syntax_and_policy_passed);
        if !report.availability.installed {
            assert!(!report.formally_proven);
            assert_eq!(
                report.execution_mode,
                FormalExecutionMode::BoundedFallbackChecked
            );
            assert_eq!(report.bounded_checks_passed, Some(false));
            assert!(
                report
                    .diagnostics
                    .iter()
                    .any(|d| d.code.as_deref() == Some("BOUNDED_TEST_FAIL"))
            );
        }
    }

    #[test]
    fn formal_verify_verus_generates_spec_and_detects_syntax_and_policy_failures() {
        let target = FormalTargetSpec {
            fn_name: "checked_inc".to_owned(),
            preconditions: vec!["x < i64::MAX".to_owned()],
            postconditions: vec!["ret == x + 1".to_owned()],
            invariants: vec!["x >= 0".to_owned()],
        };

        let buggy_type_source = r#"
pub fn checked_inc(x: i64) -> i64 {
    let wrong: &str = "not an i64";
    wrong
}
"#;
        let type_req = FormalVerifyRequest {
            prover: FormalProver::Verus,
            rust_source: buggy_type_source.to_owned(),
            target: target.clone(),
            enforce_zero_unsafe: true,
            enforce_no_unwrap: true,
            run_bounded_fallback: true,
        };
        let type_report = verify_formal(&type_req).expect("buggy source returns structured report");
        assert_eq!(type_report.prover, FormalProver::Verus);
        assert!(!type_report.syntax_and_policy_passed);
        assert!(!type_report.formally_proven);
        assert_eq!(
            type_report.execution_mode,
            FormalExecutionMode::HarnessSynthesizedAndSyntaxChecked
        );
        assert_eq!(type_report.bounded_checks_passed, None);
        assert!(
            type_report
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0308"))
        );
        assert!(type_report.generated_harness.contains("verus! {"));
        assert!(
            type_report
                .generated_harness
                .contains("// proof spec for checked_inc")
        );
        assert!(type_report.generated_harness.contains("requires"));
        assert!(type_report.generated_harness.contains("x < i64::MAX,"));
        assert!(type_report.generated_harness.contains("ensures"));
        assert!(type_report.generated_harness.contains("ret == x + 1,"));
        assert!(type_report.generated_harness.contains("assert(x >= 0);"));

        let policy_violating_source = r"
pub fn checked_inc(x: Option<i64>) -> i64 {
    let val = x.unwrap();
    let ptr = &val as *const i64;
    unsafe { *ptr + 1 }
}
";
        let policy_req = FormalVerifyRequest {
            prover: FormalProver::Verus,
            rust_source: policy_violating_source.to_owned(),
            target,
            enforce_zero_unsafe: true,
            enforce_no_unwrap: true,
            run_bounded_fallback: true,
        };
        let policy_report =
            verify_formal(&policy_req).expect("policy failure returns structured report");
        assert!(!policy_report.syntax_and_policy_passed);
        assert!(!policy_report.formally_proven);
        assert_eq!(policy_report.policy_violations.len(), 2);
        assert_eq!(policy_report.bounded_checks_passed, None);
    }

    #[test]
    fn formal_verify_honestly_reports_unproven_when_native_prover_is_absent() {
        for prover in [FormalProver::Kani, FormalProver::Verus] {
            let availability = detect_prover_availability(prover);
            assert_eq!(availability.prover, prover);
            assert_ne!(availability.install_hint, "");
            if !availability.installed {
                assert!(availability.version.is_none());
            }

            let req = FormalVerifyRequest {
                prover,
                rust_source: "pub fn identity(x: i64) -> i64 { x }\n".to_owned(),
                target: FormalTargetSpec {
                    fn_name: "identity".to_owned(),
                    preconditions: vec![],
                    postconditions: vec!["result == x".to_owned()],
                    invariants: vec![],
                },
                enforce_zero_unsafe: true,
                enforce_no_unwrap: true,
                run_bounded_fallback: false,
            };
            let report = verify_formal(&req).expect("clean source should verify");
            assert!(report.syntax_and_policy_passed);
            if !report.availability.installed {
                assert!(
                    !report.formally_proven,
                    "must never claim formally_proven=true when {prover} is absent"
                );
            }
        }

        // Empty source or empty fn_name yields InvalidRequest.
        let empty_source = FormalVerifyRequest {
            prover: FormalProver::Kani,
            rust_source: "   ".to_owned(),
            target: FormalTargetSpec {
                fn_name: "f".to_owned(),
                preconditions: vec![],
                postconditions: vec![],
                invariants: vec![],
            },
            enforce_zero_unsafe: true,
            enforce_no_unwrap: true,
            run_bounded_fallback: false,
        };
        assert!(matches!(
            verify_formal(&empty_source),
            Err(VerifierError::InvalidRequest { .. })
        ));
    }
}

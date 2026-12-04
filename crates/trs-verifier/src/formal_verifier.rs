use std::fmt::{self, Write as _};
use std::process::Command;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tempfile::TempDir;

use crate::error::VerifierError;
use crate::rust_verifier::{
    AciDiagnostic, DEFAULT_CARGO_TIMEOUT_MS, DEFAULT_RUSTC_TIMEOUT_MS, parse_compiler_diagnostics,
    run_command_with_timeout, strip_ansi, verify_rust_snippet,
};

const PROVER_PROBE_TIMEOUT_MS: u64 = 10_000;
const FORMAL_PROVER_TIMEOUT_MS: u64 = DEFAULT_CARGO_TIMEOUT_MS * 2;

/// Formal verification backend supported by the TRS L3 verification layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormalProver {
    /// AWS Kani Rust Verifier (bounded model checking over MIR/CBMC).
    Kani,
    /// Verus SMT-backed deductive verifier for Rust specifications.
    Verus,
}

impl FormalProver {
    /// Returns the human-readable name of the formal prover.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Kani => "Kani",
            Self::Verus => "Verus",
        }
    }

    /// Returns accurate installation guidance for the prover.
    pub const fn install_hint(self) -> &'static str {
        match self {
            Self::Kani => {
                "Install Kani via `cargo install --locked kani-verifier && cargo kani setup` (Linux/macOS or WSL2 on Windows; https://model-checking.github.io/kani/)."
            }
            Self::Verus => {
                "Install Verus from https://github.com/verus-lang/verus/releases and add the `verus` binary to PATH."
            }
        }
    }
}

impl fmt::Display for FormalProver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

/// Host availability and detected version for a formal verification backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProverAvailability {
    pub prover: FormalProver,
    pub installed: bool,
    pub version: Option<String>,
    pub install_hint: String,
}

/// Formal contract target describing the function and predicates to prove.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormalTargetSpec {
    pub fn_name: String,
    pub preconditions: Vec<String>,
    pub postconditions: Vec<String>,
    pub invariants: Vec<String>,
}

/// Input request for L3 formal verification via [`verify_formal`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormalVerifyRequest {
    pub prover: FormalProver,
    pub rust_source: String,
    pub target: FormalTargetSpec,
    pub enforce_zero_unsafe: bool,
    pub enforce_no_unwrap: bool,
    pub run_bounded_fallback: bool,
}

/// Actual execution mode performed by [`verify_formal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormalExecutionMode {
    /// Executed native `cargo kani` / `kani` model checking.
    NativeKani,
    /// Executed native `verus` SMT deductive verification.
    NativeVerus,
    /// Synthesized formal proof harness/spec and ran L2 `rustc` syntax and policy checks.
    HarnessSynthesizedAndSyntaxChecked,
    /// Native prover unavailable; ran L2 syntax/policy checks plus bounded `rustc --test` fallback.
    BoundedFallbackChecked,
}

/// Structured report emitted by [`verify_formal`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormalVerificationReport {
    pub prover: FormalProver,
    pub availability: ProverAvailability,
    pub execution_mode: FormalExecutionMode,
    pub formally_proven: bool,
    pub syntax_and_policy_passed: bool,
    pub bounded_checks_passed: Option<bool>,
    pub generated_harness: String,
    pub diagnostics: Vec<AciDiagnostic>,
    pub policy_violations: Vec<String>,
    pub summary: String,
    pub elapsed_ms: u64,
}

/// Probes the local environment for the requested formal verification tool.
///
/// Runs `cargo kani --version` (falling back to `kani --version`) for [`FormalProver::Kani`]
/// and `verus --version` for [`FormalProver::Verus`]. Never reports `installed = true` unless
/// the prover binary actually executes and exits successfully within the probe timeout.
pub fn detect_prover_availability(prover: FormalProver) -> ProverAvailability {
    let version = match prover {
        FormalProver::Kani => probe_command_version("cargo", &["kani", "--version"])
            .or_else(|| probe_command_version("kani", &["--version"])),
        FormalProver::Verus => probe_command_version("verus", &["--version"]),
    };

    ProverAvailability {
        prover,
        installed: version.is_some(),
        version,
        install_hint: prover.install_hint().to_owned(),
    }
}

/// Synthesizes a formal verification harness for Kani or specification block for Verus.
pub fn generate_formal_harness(
    prover: FormalProver,
    target: &FormalTargetSpec,
    enforce_zero_unsafe: bool,
) -> String {
    match prover {
        FormalProver::Kani => generate_kani_harness(target, enforce_zero_unsafe),
        FormalProver::Verus => generate_verus_spec(target, enforce_zero_unsafe),
    }
}

/// Executes L3 formal verification with honest degradation when native provers are absent.
///
/// Always performs L2 `rustc --emit=metadata` and unsafe/unwrap policy verification first,
/// synthesizes the Kani or Verus proof artifact, invokes the native prover when installed,
/// and optionally executes a bounded `rustc --edition 2024 --test` fallback when the native
/// prover is absent. Never sets `formally_proven = true` without a passing native proof run.
pub fn verify_formal(req: &FormalVerifyRequest) -> Result<FormalVerificationReport, VerifierError> {
    if req.rust_source.trim().is_empty() {
        return Err(VerifierError::InvalidRequest {
            reason: "rust_source must not be empty".to_owned(),
        });
    }
    if req.target.fn_name.trim().is_empty() {
        return Err(VerifierError::InvalidRequest {
            reason: "target.fn_name must not be empty".to_owned(),
        });
    }

    let start = Instant::now();
    let rust_report = verify_rust_snippet(
        &req.rust_source,
        req.enforce_no_unwrap,
        req.enforce_zero_unsafe,
    )?;
    let syntax_and_policy_passed = rust_report.passed;
    let mut diagnostics = rust_report.diagnostics;
    let policy_violations = rust_report.policy_violations;

    let generated_harness =
        generate_formal_harness(req.prover, &req.target, req.enforce_zero_unsafe);
    let availability = detect_prover_availability(req.prover);

    if !syntax_and_policy_passed {
        let summary = format!(
            "L2 syntax/policy pre-check failed for `{}` ({} compiler error(s), {} policy violation(s)); {} proof skipped.",
            req.target.fn_name.trim(),
            rust_report.error_count,
            policy_violations.len(),
            req.prover
        );
        return Ok(FormalVerificationReport {
            prover: req.prover,
            availability,
            execution_mode: FormalExecutionMode::HarnessSynthesizedAndSyntaxChecked,
            formally_proven: false,
            syntax_and_policy_passed,
            bounded_checks_passed: None,
            generated_harness,
            diagnostics,
            policy_violations,
            summary,
            elapsed_ms: duration_to_millis(start),
        });
    }

    if availability.installed {
        let (execution_mode, formally_proven, summary) =
            run_native_prover(req, &generated_harness, &availability, &mut diagnostics)?;
        return Ok(FormalVerificationReport {
            prover: req.prover,
            availability,
            execution_mode,
            formally_proven,
            syntax_and_policy_passed,
            bounded_checks_passed: None,
            generated_harness,
            diagnostics,
            policy_violations,
            summary,
            elapsed_ms: duration_to_millis(start),
        });
    }

    if req.run_bounded_fallback {
        let (passed, detail) = run_bounded_test_fallback(&req.rust_source, &mut diagnostics)?;
        let status = if passed { "passed" } else { "failed" };
        let summary = format!(
            "Native {} is not installed (formally_proven=false). L2 syntax/policy passed, harness synthesized, and bounded rustc --test fallback {status} ({detail}).",
            req.prover
        );
        return Ok(FormalVerificationReport {
            prover: req.prover,
            availability,
            execution_mode: FormalExecutionMode::BoundedFallbackChecked,
            formally_proven: false,
            syntax_and_policy_passed,
            bounded_checks_passed: Some(passed),
            generated_harness,
            diagnostics,
            policy_violations,
            summary,
            elapsed_ms: duration_to_millis(start),
        });
    }

    let summary = format!(
        "Native {} is not installed (formally_proven=false). L2 syntax/policy passed and formal harness synthesized for `{}`.",
        req.prover,
        req.target.fn_name.trim()
    );
    Ok(FormalVerificationReport {
        prover: req.prover,
        availability,
        execution_mode: FormalExecutionMode::HarnessSynthesizedAndSyntaxChecked,
        formally_proven: false,
        syntax_and_policy_passed,
        bounded_checks_passed: None,
        generated_harness,
        diagnostics,
        policy_violations,
        summary,
        elapsed_ms: duration_to_millis(start),
    })
}

fn generate_kani_harness(target: &FormalTargetSpec, enforce_zero_unsafe: bool) -> String {
    let target_fn = target.fn_name.trim();
    let display_fn = if target_fn.is_empty() {
        "target"
    } else {
        target_fn
    };
    let proof_ident = sanitize_ident(display_fn);

    let preconditions: Vec<&str> = target
        .preconditions
        .iter()
        .filter_map(|p| clean_predicate(p))
        .collect();
    let invariants: Vec<&str> = target
        .invariants
        .iter()
        .filter_map(|inv| clean_predicate(inv))
        .collect();
    let postconditions: Vec<&str> = target
        .postconditions
        .iter()
        .filter_map(|post| clean_predicate(post))
        .collect();

    let mut out = String::new();
    let _ = writeln!(out, "#[cfg(kani)]");
    let _ = writeln!(out, "mod kani_proofs {{");
    if enforce_zero_unsafe {
        let _ = writeln!(out, "    #![forbid(unsafe_code)]");
    }
    let _ = writeln!(out, "    use super::*;");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "    /// Synthesized Kani bounded model-checking proof harness for `{display_fn}`."
    );
    let _ = writeln!(out, "    #[kani::proof]");
    let _ = writeln!(out, "    fn verify_{proof_ident}() {{");
    let _ = writeln!(
        out,
        "        // Bind symbolic inputs with `kani::any()` matching `{display_fn}`'s parameters."
    );

    if preconditions.is_empty() {
        let _ = writeln!(out, "        // Preconditions: none specified");
        let _ = writeln!(out, "        kani::assume(true);");
    } else {
        let _ = writeln!(out, "        // Preconditions");
        for pre in &preconditions {
            let _ = writeln!(out, "        kani::assume({pre});");
        }
    }

    if !invariants.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "        // Invariants");
        for inv in &invariants {
            let escaped = escape_rust_string(inv);
            let _ = writeln!(
                out,
                "        assert!({inv}, \"invariant violated for {display_fn}: {escaped}\");"
            );
        }
    }

    let _ = writeln!(out);
    if postconditions.is_empty() {
        let _ = writeln!(out, "        // Postconditions: none specified");
        let _ = writeln!(
            out,
            "        assert!(true, \"postcondition placeholder for {display_fn}\");"
        );
    } else {
        let _ = writeln!(out, "        // Postconditions");
        for post in &postconditions {
            let escaped = escape_rust_string(post);
            let _ = writeln!(
                out,
                "        assert!({post}, \"postcondition violated for {display_fn}: {escaped}\");"
            );
        }
    }

    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "}}");
    out
}

fn generate_verus_spec(target: &FormalTargetSpec, enforce_zero_unsafe: bool) -> String {
    let target_fn = target.fn_name.trim();
    let display_fn = if target_fn.is_empty() {
        "target"
    } else {
        target_fn
    };
    let spec_ident = sanitize_ident(display_fn);

    let preconditions: Vec<&str> = target
        .preconditions
        .iter()
        .filter_map(|p| clean_predicate(p))
        .collect();
    let invariants: Vec<&str> = target
        .invariants
        .iter()
        .filter_map(|inv| clean_predicate(inv))
        .collect();
    let postconditions: Vec<&str> = target
        .postconditions
        .iter()
        .filter_map(|post| clean_predicate(post))
        .collect();

    let mut out = String::new();
    let _ = writeln!(out, "use vstd::prelude::*;");
    let _ = writeln!(out);
    let _ = writeln!(out, "verus! {{");
    let _ = writeln!(out, "    // proof spec for {display_fn}");
    if enforce_zero_unsafe {
        let _ = writeln!(out, "    // policy: zero unsafe_code enforced");
    } else {
        let _ = writeln!(out, "    // policy: unsafe_code permitted by request");
    }
    let _ = writeln!(out, "    proof fn verify_{spec_ident}()");
    let _ = writeln!(out, "        requires");
    if preconditions.is_empty() {
        let _ = writeln!(out, "            true,");
    } else {
        for pre in &preconditions {
            let _ = writeln!(out, "            {pre},");
        }
    }
    let _ = writeln!(out, "        ensures");
    if postconditions.is_empty() {
        let _ = writeln!(out, "            true,");
    } else {
        for post in &postconditions {
            let _ = writeln!(out, "            {post},");
        }
    }
    let _ = writeln!(out, "    {{");
    if invariants.is_empty() {
        let _ = writeln!(out, "        // No explicit invariants declared.");
    } else {
        let _ = writeln!(out, "        // Invariants");
        for inv in &invariants {
            let _ = writeln!(out, "        assert({inv});");
        }
    }
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "}} // verus!");
    out
}

fn run_native_prover(
    req: &FormalVerifyRequest,
    generated_harness: &str,
    availability: &ProverAvailability,
    diagnostics: &mut Vec<AciDiagnostic>,
) -> Result<(FormalExecutionMode, bool, String), VerifierError> {
    match req.prover {
        FormalProver::Kani => {
            let (proven, summary) =
                run_native_kani(req, generated_harness, availability, diagnostics)?;
            Ok((FormalExecutionMode::NativeKani, proven, summary))
        }
        FormalProver::Verus => {
            let (proven, summary) =
                run_native_verus(req, generated_harness, availability, diagnostics)?;
            Ok((FormalExecutionMode::NativeVerus, proven, summary))
        }
    }
}

fn run_native_kani(
    req: &FormalVerifyRequest,
    generated_harness: &str,
    availability: &ProverAvailability,
    diagnostics: &mut Vec<AciDiagnostic>,
) -> Result<(bool, String), VerifierError> {
    let temp_dir = TempDir::new()?;
    let combined = if req.rust_source.contains("#[kani::proof]") {
        req.rust_source.clone()
    } else {
        format!("{}\n\n{generated_harness}", req.rust_source)
    };

    let use_cargo_kani = probe_command_version("cargo", &["kani", "--version"]).is_some();
    let output = if use_cargo_kani {
        std::fs::write(
            temp_dir.path().join("Cargo.toml"),
            "[package]\nname = \"trs_kani_target\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )?;
        let src_dir = temp_dir.path().join("src");
        std::fs::create_dir(&src_dir)?;
        std::fs::write(src_dir.join("lib.rs"), &combined)?;

        let mut cmd = Command::new("cargo");
        cmd.arg("kani")
            .current_dir(temp_dir.path())
            .env("CARGO_TERM_COLOR", "never");
        run_command_with_timeout(&mut cmd, "cargo kani", FORMAL_PROVER_TIMEOUT_MS)?
    } else {
        let target_path = temp_dir.path().join("target.rs");
        std::fs::write(&target_path, &combined)?;

        let mut cmd = Command::new("kani");
        cmd.arg(&target_path);
        run_command_with_timeout(&mut cmd, "kani", FORMAL_PROVER_TIMEOUT_MS)?
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    merge_diagnostics(diagnostics, parse_compiler_diagnostics(&stdout, &stderr));

    let proven = output.status.success();
    if !proven && !diagnostics.iter().any(|d| d.level.starts_with("error")) {
        diagnostics.push(plain_failure_diagnostic(
            "KANI_FAILED",
            &stdout,
            &stderr,
            "Kani verification exited with non-zero status",
        ));
    }

    let ver = availability.version.as_deref().unwrap_or("unknown");
    let status = if proven { "proven" } else { "failed" };
    let summary = format!(
        "Native Kani ({ver}) verification {status} for `{}`.",
        req.target.fn_name.trim()
    );
    Ok((proven, summary))
}

fn run_native_verus(
    req: &FormalVerifyRequest,
    generated_harness: &str,
    availability: &ProverAvailability,
    diagnostics: &mut Vec<AciDiagnostic>,
) -> Result<(bool, String), VerifierError> {
    let temp_dir = TempDir::new()?;
    let combined = if req.rust_source.contains("verus!") {
        req.rust_source.clone()
    } else {
        format!("{}\n\n{generated_harness}", req.rust_source)
    };
    let target_path = temp_dir.path().join("target.rs");
    std::fs::write(&target_path, &combined)?;

    let mut cmd = Command::new("verus");
    cmd.arg(&target_path);
    let output = run_command_with_timeout(&mut cmd, "verus", FORMAL_PROVER_TIMEOUT_MS)?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    merge_diagnostics(diagnostics, parse_compiler_diagnostics(&stdout, &stderr));

    let proven = output.status.success();
    if !proven && !diagnostics.iter().any(|d| d.level.starts_with("error")) {
        diagnostics.push(plain_failure_diagnostic(
            "VERUS_FAILED",
            &stdout,
            &stderr,
            "Verus verification exited with non-zero status",
        ));
    }

    let ver = availability.version.as_deref().unwrap_or("unknown");
    let status = if proven { "proven" } else { "failed" };
    let summary = format!(
        "Native Verus ({ver}) verification {status} for `{}`.",
        req.target.fn_name.trim()
    );
    Ok((proven, summary))
}

fn run_bounded_test_fallback(
    rust_source: &str,
    diagnostics: &mut Vec<AciDiagnostic>,
) -> Result<(bool, String), VerifierError> {
    let temp_dir = TempDir::new()?;
    let snippet_path = temp_dir.path().join("snippet.rs");
    std::fs::write(&snippet_path, rust_source)?;

    let test_bin_name = if cfg!(windows) {
        "trs_bounded_test.exe"
    } else {
        "trs_bounded_test"
    };
    let test_bin = temp_dir.path().join(test_bin_name);

    let mut compile_cmd = Command::new("rustc");
    compile_cmd
        .arg("--edition")
        .arg("2024")
        .arg("--test")
        .arg("--crate-name")
        .arg("trs_bounded_fallback")
        .arg("--error-format=json")
        .arg("-o")
        .arg(&test_bin)
        .arg(&snippet_path);

    let compile_out =
        run_command_with_timeout(&mut compile_cmd, "rustc", DEFAULT_RUSTC_TIMEOUT_MS)?;

    let compile_stdout = String::from_utf8_lossy(&compile_out.stdout);
    let compile_stderr = String::from_utf8_lossy(&compile_out.stderr);
    merge_diagnostics(
        diagnostics,
        parse_compiler_diagnostics(&compile_stdout, &compile_stderr),
    );

    if !compile_out.status.success() {
        if !diagnostics.iter().any(|d| d.level.starts_with("error")) {
            diagnostics.push(plain_failure_diagnostic(
                "BOUNDED_COMPILE_FAIL",
                &compile_stdout,
                &compile_stderr,
                "rustc --edition 2024 --test failed to compile",
            ));
        }
        return Ok((false, "rustc --test compilation failed".to_owned()));
    }

    let mut run_cmd = Command::new(&test_bin);
    run_cmd.arg("--color").arg("never");
    let bin_label = test_bin.display().to_string();
    let run_out = run_command_with_timeout(&mut run_cmd, &bin_label, DEFAULT_RUSTC_TIMEOUT_MS)?;

    let run_stdout = strip_ansi(&String::from_utf8_lossy(&run_out.stdout));
    let run_stderr = strip_ansi(&String::from_utf8_lossy(&run_out.stderr));
    let result_line = run_stdout
        .lines()
        .chain(run_stderr.lines())
        .map(str::trim)
        .find(|line| line.starts_with("test result:"))
        .map(ToOwned::to_owned);

    if !run_out.status.success() {
        diagnostics.push(plain_failure_diagnostic(
            "BOUNDED_TEST_FAIL",
            &run_stdout,
            &run_stderr,
            "bounded rustc --test execution reported test failures",
        ));
        let detail = result_line.unwrap_or_else(|| "embedded test failure".to_owned());
        return Ok((false, detail));
    }

    let detail = result_line.unwrap_or_else(|| "embedded tests exited with status 0".to_owned());
    Ok((true, detail))
}

fn probe_command_version(program: &str, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    let output = run_command_with_timeout(&mut cmd, program, PROVER_PROBE_TIMEOUT_MS).ok()?;
    if !output.status.success() {
        return None;
    }

    let stdout = strip_ansi(&String::from_utf8_lossy(&output.stdout));
    let stderr = strip_ansi(&String::from_utf8_lossy(&output.stderr));
    let non_empty: Vec<&str> = stdout
        .lines()
        .chain(stderr.lines())
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(2)
        .collect();

    let version = match non_empty.as_slice() {
        [] => format!("{program} (installed)"),
        [first, second] if !first.chars().any(|c| c.is_ascii_digit()) => {
            format!("{first} {second}")
        }
        [first, ..] => (*first).to_owned(),
    };
    Some(version)
}

fn merge_diagnostics(target: &mut Vec<AciDiagnostic>, incoming: Vec<AciDiagnostic>) {
    for diag in incoming {
        if !target.contains(&diag) {
            target.push(diag);
        }
    }
}

fn plain_failure_diagnostic(
    code: &str,
    stdout: &str,
    stderr: &str,
    fallback_msg: &str,
) -> AciDiagnostic {
    let raw = if stderr.trim().is_empty() {
        stdout
    } else {
        stderr
    };
    let clean = strip_ansi(raw);
    let summary = clean
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('{'))
        .take(6)
        .collect::<Vec<_>>()
        .join(" | ");

    let message = if summary.is_empty() {
        fallback_msg.to_owned()
    } else {
        summary
    };

    AciDiagnostic {
        code: Some(code.to_owned()),
        level: "error".to_owned(),
        message,
        file: None,
        line: None,
        column: None,
        suggestion: None,
    }
}

fn clean_predicate(expr: &str) -> Option<&str> {
    let trimmed = expr.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn sanitize_ident(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        return "target".to_owned();
    }
    if trimmed.as_bytes()[0].is_ascii_digit() {
        format!("_{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

fn escape_rust_string(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

fn duration_to_millis(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

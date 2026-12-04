use std::collections::HashSet;
use std::io::Read as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tempfile::TempDir;
use trs_ir::{AcceptancePredicate, HardConstraint, IntentContract};

use crate::error::VerifierError;
pub use crate::policy_ast::{
    PolicyScanReport, PolicyViolation, PolicyViolationKind, scan_rust_policy,
    scan_rust_project_policy,
};

/// Default timeout for standalone `rustc` invocations (30 seconds).
pub const DEFAULT_RUSTC_TIMEOUT_MS: u64 = 30_000;

/// Default timeout for Cargo verification invocations (60 seconds).
pub const DEFAULT_CARGO_TIMEOUT_MS: u64 = 60_000;

const CRANELIFT_PROBE_TIMEOUT_MS: u64 = 10_000;

const fn default_true() -> bool {
    true
}

/// Rust verification execution mode for the L2 high-SNR compiler verifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RustCheckMode {
    /// Runs `rustc --edition 2024 --crate-type lib --emit=metadata --error-format=json`
    /// directly on a single snippet, bypassing LLVM codegen and Cargo overhead.
    EmitMetadata,
    /// Runs `cargo check --message-format=json` inside a Cargo project directory.
    CargoCheck,
    /// Runs `cargo clippy --all-targets --message-format=json` inside a Cargo project directory.
    CargoClippy,
    /// Runs `cargo test --message-format=json` inside a Cargo project directory.
    CargoTest,
}

/// High-SNR Agent-Computer Interface (ACI) compiler diagnostic stripped of ANSI noise.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AciDiagnostic {
    pub code: Option<String>,
    pub level: String,
    pub message: String,
    pub file: Option<String>,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub suggestion: Option<String>,
}

/// Structured options controlling project-level Rust verification via
/// [`verify_rust_project_with_options`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct RustProjectVerifyOptions {
    pub mode: RustCheckMode,
    #[serde(default)]
    pub use_cranelift: bool,
    #[serde(default = "default_true")]
    pub enforce_no_unwrap: bool,
    #[serde(default = "default_true")]
    pub enforce_zero_unsafe: bool,
    #[serde(default)]
    pub clippy_deny_warnings: bool,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// Structured verification result produced by [`verify_rust_snippet`],
/// [`verify_rust_project`], or [`verify_rust_project_with_options`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RustVerificationReport {
    pub passed: bool,
    pub mode: RustCheckMode,
    pub error_count: usize,
    pub warning_count: usize,
    pub diagnostics: Vec<AciDiagnostic>,
    pub policy_violations: Vec<String>,
    pub elapsed_ms: u64,
    #[serde(default)]
    pub tests_passed: Option<u32>,
}

/// Derives `(enforce_no_unwrap, enforce_zero_unsafe)` policy flags from a [`trs_ir::IntentContract`].
pub fn policy_flags_from_contract(contract: &IntentContract) -> (bool, bool) {
    let enforce_no_unwrap = contract
        .acceptance
        .iter()
        .any(|p| matches!(p, AcceptancePredicate::ZeroUnwrapInLib))
        || contract
            .constraints
            .iter()
            .any(|c| matches!(c, HardConstraint::NoPanicInLib));
    let enforce_zero_unsafe = contract
        .constraints
        .iter()
        .any(|c| matches!(c, HardConstraint::ZeroUnsafe));
    (enforce_no_unwrap, enforce_zero_unsafe)
}

/// Spawns a subprocess with piped `stdout` and `stderr`, drains both streams concurrently on
/// background reader threads to prevent OS pipe buffer deadlocks, and terminates the process
/// with [`VerifierError::Timeout`] if it exceeds `timeout_ms`.
pub fn run_command_with_timeout(
    cmd: &mut Command,
    command_label: &str,
    timeout_ms: u64,
) -> Result<Output, VerifierError> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|source| VerifierError::CommandSpawn {
        program: command_label.to_owned(),
        source,
    })?;

    let stdout_handle = child.stdout.take().map(|mut reader| {
        std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
            let mut buf = Vec::new();
            reader.read_to_end(&mut buf)?;
            Ok(buf)
        })
    });
    let stderr_handle = child.stderr.take().map(|mut reader| {
        std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
            let mut buf = Vec::new();
            reader.read_to_end(&mut buf)?;
            Ok(buf)
        })
    });

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let poll_interval = Duration::from_millis(10);

    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        let now = Instant::now();
        if now >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(VerifierError::Timeout {
                command: command_label.to_owned(),
                timeout_ms,
            });
        }
        let remaining = deadline.saturating_duration_since(now);
        std::thread::sleep(remaining.min(poll_interval));
    };

    let stdout = join_pipe_reader(stdout_handle, "stdout")?;
    let stderr = join_pipe_reader(stderr_handle, "stderr")?;

    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn join_pipe_reader(
    handle: Option<std::thread::JoinHandle<std::io::Result<Vec<u8>>>>,
    stream_name: &str,
) -> Result<Vec<u8>, VerifierError> {
    let Some(handle) = handle else {
        return Ok(Vec::new());
    };
    match handle.join() {
        Ok(Ok(bytes)) => Ok(bytes),
        Ok(Err(err)) => Err(VerifierError::Io(err)),
        Err(_) => Err(VerifierError::Io(std::io::Error::other(format!(
            "{stream_name} reader thread panicked"
        )))),
    }
}

/// Preflight check ensuring the active `rustc` toolchain is a nightly compiler capable of
/// accepting `-Zcodegen-backend=cranelift` (with `rustc-codegen-cranelift-preview`).
pub fn verify_cranelift_supported() -> Result<(), VerifierError> {
    verify_cranelift_supported_in(None)
}

fn verify_cranelift_supported_in(working_dir: Option<&Path>) -> Result<(), VerifierError> {
    let mut cmd = Command::new("rustc");
    cmd.arg("--version");
    if let Some(dir) = working_dir {
        cmd.current_dir(dir);
    }

    let output = run_command_with_timeout(&mut cmd, "rustc", CRANELIFT_PROBE_TIMEOUT_MS)?;
    let stdout = strip_ansi(&String::from_utf8_lossy(&output.stdout));
    let version = stdout.trim();

    if output.status.success() && version.contains("nightly") {
        Ok(())
    } else {
        let reported = if version.is_empty() {
            "unknown".to_owned()
        } else {
            version.to_owned()
        };
        Err(VerifierError::UnsupportedToolchain {
            message: format!(
                "Cranelift codegen backend (`-Zcodegen-backend=cranelift`) requires a nightly Rust toolchain with the `rustc-codegen-cranelift-preview` component; active toolchain is `{reported}`"
            ),
        })
    }
}

/// Verifies a single Rust library snippet using fast `rustc --emit=metadata` plus AST policy scanning.
pub fn verify_rust_snippet(
    source: &str,
    enforce_no_unwrap: bool,
    enforce_zero_unsafe: bool,
) -> Result<RustVerificationReport, VerifierError> {
    verify_rust_snippet_with_timeout(
        source,
        enforce_no_unwrap,
        enforce_zero_unsafe,
        DEFAULT_RUSTC_TIMEOUT_MS,
    )
}

pub(crate) fn verify_rust_snippet_with_timeout(
    source: &str,
    enforce_no_unwrap: bool,
    enforce_zero_unsafe: bool,
    timeout_ms: u64,
) -> Result<RustVerificationReport, VerifierError> {
    let start = Instant::now();

    let scan_report = scan_rust_policy(source);
    let policy_violations = scan_report.format_violations(enforce_no_unwrap, enforce_zero_unsafe);

    let temp_dir = TempDir::new()?;
    let snippet_path = temp_dir.path().join("snippet.rs");
    std::fs::write(&snippet_path, source)?;

    let mut cmd = Command::new("rustc");
    cmd.arg("--edition")
        .arg("2024")
        .arg("--crate-type")
        .arg("lib")
        .arg("--crate-name")
        .arg("trs_snippet")
        .arg("--emit=metadata")
        .arg("--error-format=json")
        .arg("--out-dir")
        .arg(temp_dir.path())
        .arg(&snippet_path);

    let output = run_command_with_timeout(&mut cmd, "rustc", timeout_ms)?;

    let elapsed_ms = duration_to_millis(start);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    let mut diagnostics = parse_compiler_diagnostics(&stdout, &stderr);
    let (mut error_count, warning_count) = count_diagnostics(&diagnostics);

    if !output.status.success() && error_count == 0 {
        diagnostics.push(fallback_failure_diagnostic(&stdout, &stderr, "rustc"));
        error_count = 1;
    }

    let passed = output.status.success() && error_count == 0 && policy_violations.is_empty();

    Ok(RustVerificationReport {
        passed,
        mode: RustCheckMode::EmitMetadata,
        error_count,
        warning_count,
        diagnostics,
        policy_violations,
        elapsed_ms,
        tests_passed: None,
    })
}

/// Verifies a Rust project directory (or standalone `.rs` file for [`RustCheckMode::EmitMetadata`])
/// with default safety policy enforcement (`enforce_no_unwrap: true`, `enforce_zero_unsafe: true`,
/// `clippy_deny_warnings: false`, `timeout_ms: None`).
pub fn verify_rust_project(
    project_dir: &Path,
    mode: RustCheckMode,
    use_cranelift: bool,
) -> Result<RustVerificationReport, VerifierError> {
    verify_rust_project_with_options(
        project_dir,
        &RustProjectVerifyOptions {
            mode,
            use_cranelift,
            enforce_no_unwrap: true,
            enforce_zero_unsafe: true,
            clippy_deny_warnings: false,
            timeout_ms: None,
        },
    )
}

/// Verifies a Rust project directory (or standalone `.rs` file for [`RustCheckMode::EmitMetadata`])
/// using explicit policy, Clippy, Cranelift, and timeout options.
pub fn verify_rust_project_with_options(
    project_dir: &Path,
    options: &RustProjectVerifyOptions,
) -> Result<RustVerificationReport, VerifierError> {
    verify_rust_project_with_options_and_env(project_dir, options, &[])
}

pub(crate) fn verify_rust_project_with_options_and_env(
    project_dir: &Path,
    options: &RustProjectVerifyOptions,
    extra_env: &[(&str, &str)],
) -> Result<RustVerificationReport, VerifierError> {
    if !project_dir.exists() {
        return Err(VerifierError::InvalidRequest {
            reason: format!("path does not exist: {}", project_dir.display()),
        });
    }

    if options.mode == RustCheckMode::EmitMetadata {
        return verify_metadata_path(
            project_dir,
            options.enforce_no_unwrap,
            options.enforce_zero_unsafe,
            options.timeout_ms.unwrap_or(DEFAULT_RUSTC_TIMEOUT_MS),
        );
    }

    if !project_dir.is_dir() {
        return Err(VerifierError::InvalidRequest {
            reason: format!(
                "Cargo verification mode {:?} requires a project directory, got: {}",
                options.mode,
                project_dir.display()
            ),
        });
    }

    if options.use_cranelift {
        verify_cranelift_supported_in(Some(project_dir))?;
    }

    let start = Instant::now();
    let policy_violations = scan_rust_project_policy(
        project_dir,
        options.enforce_no_unwrap,
        options.enforce_zero_unsafe,
    )?;

    let mut cmd = Command::new("cargo");
    cmd.current_dir(project_dir)
        .env("CARGO_TERM_COLOR", "never");

    for (key, val) in extra_env {
        cmd.env(key, val);
    }

    match options.mode {
        RustCheckMode::CargoCheck => {
            cmd.args(["check", "--message-format=json"]);
        }
        RustCheckMode::CargoClippy => {
            cmd.args(["clippy", "--all-targets", "--message-format=json"]);
            if options.clippy_deny_warnings {
                cmd.args(["--", "-D", "warnings"]);
            }
        }
        RustCheckMode::CargoTest => {
            cmd.args(["test", "--message-format=json"]);
        }
        RustCheckMode::EmitMetadata => {
            return Err(VerifierError::InvalidRequest {
                reason: "EmitMetadata mode should be dispatched via rustc".to_owned(),
            });
        }
    }

    let existing_rustflags = std::env::var("RUSTFLAGS").ok();
    if let Some(flags) = build_rustflags(existing_rustflags.as_deref(), options.use_cranelift) {
        cmd.env("RUSTFLAGS", flags);
    }

    let timeout_ms = options.timeout_ms.unwrap_or(DEFAULT_CARGO_TIMEOUT_MS);
    let output = run_command_with_timeout(&mut cmd, "cargo", timeout_ms)?;

    let elapsed_ms = duration_to_millis(start);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    let mut diagnostics = parse_compiler_diagnostics(&stdout, &stderr);
    let (mut error_count, warning_count) = count_diagnostics(&diagnostics);

    if !output.status.success() && error_count == 0 {
        diagnostics.push(fallback_failure_diagnostic(&stdout, &stderr, "cargo"));
        error_count = 1;
    }

    let tests_passed = (options.mode == RustCheckMode::CargoTest)
        .then(|| parse_cargo_test_passed_count(&stdout, &stderr));

    let passed = output.status.success() && error_count == 0 && policy_violations.is_empty();

    Ok(RustVerificationReport {
        passed,
        mode: options.mode,
        error_count,
        warning_count,
        diagnostics,
        policy_violations,
        elapsed_ms,
        tests_passed,
    })
}

fn verify_metadata_path(
    path: &Path,
    enforce_no_unwrap: bool,
    enforce_zero_unsafe: bool,
    timeout_ms: u64,
) -> Result<RustVerificationReport, VerifierError> {
    if !path.is_file() {
        return Err(VerifierError::InvalidRequest {
            reason: "EmitMetadata requires a single Rust source file or verify_rust_snippet; use CargoCheck, CargoClippy, or CargoTest for a Cargo project directory".to_owned(),
        });
    }

    let start = Instant::now();
    let policy_violations = if enforce_no_unwrap || enforce_zero_unsafe {
        let source = std::fs::read_to_string(path)?;
        scan_rust_policy(&source).format_violations(enforce_no_unwrap, enforce_zero_unsafe)
    } else {
        Vec::new()
    };

    let temp_dir = TempDir::new()?;

    let mut cmd = Command::new("rustc");
    cmd.arg("--edition")
        .arg("2024")
        .arg("--crate-type")
        .arg("lib")
        .arg("--crate-name")
        .arg("trs_file")
        .arg("--emit=metadata")
        .arg("--error-format=json")
        .arg("--out-dir")
        .arg(temp_dir.path())
        .arg(path);

    let output = run_command_with_timeout(&mut cmd, "rustc", timeout_ms)?;

    let elapsed_ms = duration_to_millis(start);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    let mut diagnostics = parse_compiler_diagnostics(&stdout, &stderr);
    let (mut error_count, warning_count) = count_diagnostics(&diagnostics);

    if !output.status.success() && error_count == 0 {
        diagnostics.push(fallback_failure_diagnostic(&stdout, &stderr, "rustc"));
        error_count = 1;
    }

    let passed = output.status.success() && error_count == 0 && policy_violations.is_empty();

    Ok(RustVerificationReport {
        passed,
        mode: RustCheckMode::EmitMetadata,
        error_count,
        warning_count,
        diagnostics,
        policy_violations,
        elapsed_ms,
        tests_passed: None,
    })
}

pub(crate) fn parse_cargo_test_passed_count(stdout: &str, stderr: &str) -> u32 {
    let mut total = 0u32;
    for line in stdout.lines().chain(stderr.lines()) {
        let clean = strip_ansi(line);
        let trimmed = clean.trim();
        if let Some(after_ok) = trimmed
            .strip_prefix("test result:")
            .and_then(|rest| rest.trim_start().strip_prefix("ok."))
        {
            let mut parts = after_ok.split_whitespace();
            if let (Some(count_str), Some(label)) = (parts.next(), parts.next())
                && label.starts_with("passed")
                && let Ok(count) = count_str.parse::<u32>()
            {
                total = total.saturating_add(count);
            }
        }
    }
    total
}

pub(crate) fn build_rustflags(existing: Option<&str>, use_cranelift: bool) -> Option<String> {
    const CRANELIFT_FLAG: &str = "-Zcodegen-backend=cranelift";
    if !use_cranelift {
        return None;
    }
    match existing.map(str::trim).filter(|s| !s.is_empty()) {
        Some(flags) if flags.contains(CRANELIFT_FLAG) => Some(flags.to_owned()),
        Some(flags) => Some(format!("{flags} {CRANELIFT_FLAG}")),
        None => Some(CRANELIFT_FLAG.to_owned()),
    }
}

fn duration_to_millis(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn count_diagnostics(diagnostics: &[AciDiagnostic]) -> (usize, usize) {
    let mut errors = 0usize;
    let mut warnings = 0usize;
    for diag in diagnostics {
        if diag.level.starts_with("error") {
            errors += 1;
        } else if diag.level == "warning" {
            warnings += 1;
        }
    }
    (errors, warnings)
}

fn fallback_failure_diagnostic(stdout: &str, stderr: &str, tool: &str) -> AciDiagnostic {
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
        .take(4)
        .collect::<Vec<_>>()
        .join(" | ");

    let message = if summary.is_empty() {
        format!("{tool} exited with non-zero status without structured JSON diagnostics")
    } else {
        summary
    };

    AciDiagnostic {
        code: None,
        level: "error".to_owned(),
        message,
        file: None,
        line: None,
        column: None,
        suggestion: None,
    }
}

/// Parses `rustc` and `cargo --message-format=json` output streams into deduplicated,
/// ANSI-stripped [`AciDiagnostic`] entries.
pub(crate) fn parse_compiler_diagnostics(stdout: &str, stderr: &str) -> Vec<AciDiagnostic> {
    let mut seen = HashSet::new();
    let mut diagnostics = Vec::new();

    for line in stdout.lines().chain(stderr.lines()) {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        let diag_obj = if value.get("reason").and_then(Value::as_str) == Some("compiler-message") {
            value.get("message")
        } else if value.get("level").and_then(Value::as_str).is_some()
            && value.get("message").and_then(Value::as_str).is_some()
        {
            Some(&value)
        } else {
            None
        };

        if let Some(obj) = diag_obj
            && let Some(diag) = extract_aci_diagnostic(obj)
            && seen.insert(diag.clone())
        {
            diagnostics.push(diag);
        }
    }

    diagnostics
}

fn extract_aci_diagnostic(obj: &Value) -> Option<AciDiagnostic> {
    let raw_level = obj.get("level")?.as_str()?;
    let level = strip_ansi(raw_level).trim().to_owned();

    if !level.starts_with("error") && level != "warning" {
        return None;
    }

    let raw_message = obj.get("message")?.as_str()?;
    let base_message = strip_ansi(raw_message).trim().to_owned();
    let spans = obj.get("spans").and_then(Value::as_array);
    let code = obj
        .get("code")
        .and_then(|c| c.get("code"))
        .and_then(Value::as_str)
        .map(|s| strip_ansi(s).trim().to_owned())
        .filter(|s| !s.is_empty());

    if is_summary_noise(&base_message, code.as_deref(), spans) {
        return None;
    }

    let primary_span = spans.and_then(|list| {
        list.iter()
            .find(|span| span.get("is_primary").and_then(Value::as_bool) == Some(true))
            .or_else(|| list.first())
    });

    let file = primary_span
        .and_then(|s| s.get("file_name"))
        .and_then(Value::as_str)
        .map(|f| strip_ansi(f).trim().to_owned());
    let line = primary_span
        .and_then(|s| s.get("line_start"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok());
    let column = primary_span
        .and_then(|s| s.get("column_start"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok());

    let primary_label = primary_span
        .and_then(|s| s.get("label"))
        .and_then(Value::as_str)
        .map(|l| strip_ansi(l).trim().to_owned())
        .filter(|l| !l.is_empty());

    let message = match primary_label {
        Some(label) if !base_message.contains(&label) => format!("{base_message}: {label}"),
        _ => base_message,
    };

    let suggestion = extract_suggestion(obj);

    Some(AciDiagnostic {
        code,
        level,
        message,
        file,
        line,
        column,
        suggestion,
    })
}

fn is_summary_noise(message: &str, code: Option<&str>, spans: Option<&Vec<Value>>) -> bool {
    if message.starts_with("aborting due to ") {
        return true;
    }
    let has_spans = spans.is_some_and(|list| !list.is_empty());
    !has_spans
        && code.is_none()
        && (message.ends_with("warning emitted")
            || message.ends_with("warnings emitted")
            || message.starts_with("could not compile "))
}

fn extract_suggestion(obj: &Value) -> Option<String> {
    if let Some(spans) = obj.get("spans").and_then(Value::as_array) {
        for span in spans {
            if let Some(replacement) = span
                .get("suggested_replacement")
                .and_then(Value::as_str)
                .map(|s| strip_ansi(s).trim().to_owned())
                .filter(|s| !s.is_empty())
            {
                return Some(replacement);
            }
        }
    }

    let children = obj.get("children").and_then(Value::as_array)?;
    for child in children {
        let child_msg = child
            .get("message")
            .and_then(Value::as_str)
            .map(|s| strip_ansi(s).trim().to_owned())
            .filter(|s| !s.is_empty());

        if let Some(spans) = child.get("spans").and_then(Value::as_array) {
            for span in spans {
                if let Some(replacement) = span
                    .get("suggested_replacement")
                    .and_then(Value::as_str)
                    .map(|s| strip_ansi(s).trim().to_owned())
                    .filter(|s| !s.is_empty())
                {
                    return Some(match child_msg {
                        Some(msg) => format!("{msg}: `{replacement}`"),
                        None => replacement,
                    });
                }
            }
        }
    }

    for child in children {
        if child.get("level").and_then(Value::as_str) == Some("help")
            && let Some(msg) = child
                .get("message")
                .and_then(Value::as_str)
                .map(|s| strip_ansi(s).trim().to_owned())
                .filter(|s| !s.is_empty())
        {
            return Some(msg);
        }
    }

    None
}

/// Strips ANSI CSI/OSC terminal escape sequences from compiler text.
pub(crate) fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch != '\x1b' {
            out.push(ch);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(c) = chars.next() {
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            Some(_) => {
                chars.next();
            }
            None => break,
        }
    }

    out
}

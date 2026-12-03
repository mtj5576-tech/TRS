use std::collections::HashSet;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tempfile::TempDir;
use trs_ir::{AcceptancePredicate, HardConstraint, IntentContract};

use crate::error::VerifierError;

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

/// Category of static Rust safety policy violation detected in non-test code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyViolationKind {
    UnwrapCall,
    ExpectCall,
    UnsafeCode,
}

/// A single static safety policy violation with 1-based line number and source excerpt.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PolicyViolation {
    pub kind: PolicyViolationKind,
    pub line: u32,
    pub snippet: String,
}

/// Result of scanning Rust source for non-test `.unwrap()`, `.expect(`, and `unsafe` usage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyScanReport {
    pub unwrap_lines: Vec<u32>,
    pub expect_lines: Vec<u32>,
    pub unsafe_lines: Vec<u32>,
    pub violations: Vec<PolicyViolation>,
}

impl PolicyScanReport {
    /// Returns `true` if any non-test `.unwrap()` or `.expect(` call was detected.
    pub fn has_unwrap_or_expect(&self) -> bool {
        !self.unwrap_lines.is_empty() || !self.expect_lines.is_empty()
    }

    /// Returns `true` if any non-test `unsafe` construct was detected.
    pub fn has_unsafe(&self) -> bool {
        !self.unsafe_lines.is_empty()
    }

    /// Formats policy violations according to the active enforcement flags.
    pub fn format_violations(
        &self,
        enforce_no_unwrap: bool,
        enforce_zero_unsafe: bool,
    ) -> Vec<String> {
        let mut messages = Vec::new();
        for violation in &self.violations {
            match violation.kind {
                PolicyViolationKind::UnwrapCall if enforce_no_unwrap => {
                    messages.push(format!(
                        "line {}: forbidden `.unwrap()` in non-test code (ZeroUnwrapInLib): {}",
                        violation.line, violation.snippet
                    ));
                }
                PolicyViolationKind::ExpectCall if enforce_no_unwrap => {
                    messages.push(format!(
                        "line {}: forbidden `.expect(...)` in non-test code (ZeroUnwrapInLib): {}",
                        violation.line, violation.snippet
                    ));
                }
                PolicyViolationKind::UnsafeCode if enforce_zero_unsafe => {
                    messages.push(format!(
                        "line {}: forbidden `unsafe` in non-test code (ZeroUnsafe): {}",
                        violation.line, violation.snippet
                    ));
                }
                _ => {}
            }
        }
        messages
    }
}

/// Structured verification result produced by [`verify_rust_snippet`] or [`verify_rust_project`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RustVerificationReport {
    pub passed: bool,
    pub mode: RustCheckMode,
    pub error_count: usize,
    pub warning_count: usize,
    pub diagnostics: Vec<AciDiagnostic>,
    pub policy_violations: Vec<String>,
    pub elapsed_ms: u64,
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

/// Statically scans Rust source for non-test `.unwrap()`, `.expect(`, and `unsafe` occurrences,
/// skipping comments, string literals, and `#[cfg(test)]` / `#[test]` blocks.
pub fn scan_rust_policy(source: &str) -> PolicyScanReport {
    let mut scanner = PolicyScanner::new(source);
    scanner.scan();
    scanner.into_report()
}

/// Verifies a single Rust library snippet using fast `rustc --emit=metadata` plus static policy scanning.
pub fn verify_rust_snippet(
    source: &str,
    enforce_no_unwrap: bool,
    enforce_zero_unsafe: bool,
) -> Result<RustVerificationReport, VerifierError> {
    let start = Instant::now();

    let scan_report = scan_rust_policy(source);
    let policy_violations = scan_report.format_violations(enforce_no_unwrap, enforce_zero_unsafe);

    let temp_dir = TempDir::new()?;
    let snippet_path = temp_dir.path().join("snippet.rs");
    std::fs::write(&snippet_path, source)?;

    let output = Command::new("rustc")
        .arg("--edition")
        .arg("2024")
        .arg("--crate-type")
        .arg("lib")
        .arg("--crate-name")
        .arg("trs_snippet")
        .arg("--emit=metadata")
        .arg("--error-format=json")
        .arg("--out-dir")
        .arg(temp_dir.path())
        .arg(&snippet_path)
        .output()
        .map_err(|source_err| VerifierError::CommandSpawn {
            program: "rustc".to_owned(),
            source: source_err,
        })?;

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
    })
}

/// Verifies a Rust project directory (or standalone `.rs` file for [`RustCheckMode::EmitMetadata`]).
///
/// When `use_cranelift` is `true`, sets `RUSTFLAGS` to include `-Zcodegen-backend=cranelift`
/// as an opt-in acceleration toggle.
pub fn verify_rust_project(
    project_dir: &Path,
    mode: RustCheckMode,
    use_cranelift: bool,
) -> Result<RustVerificationReport, VerifierError> {
    if !project_dir.exists() {
        return Err(VerifierError::InvalidRequest {
            reason: format!("path does not exist: {}", project_dir.display()),
        });
    }

    if mode == RustCheckMode::EmitMetadata {
        return verify_metadata_path(project_dir);
    }

    if !project_dir.is_dir() {
        return Err(VerifierError::InvalidRequest {
            reason: format!(
                "Cargo verification mode {mode:?} requires a project directory, got: {}",
                project_dir.display()
            ),
        });
    }

    let start = Instant::now();
    let mut cmd = Command::new("cargo");
    cmd.current_dir(project_dir)
        .env("CARGO_TERM_COLOR", "never");

    match mode {
        RustCheckMode::CargoCheck => {
            cmd.args(["check", "--message-format=json"]);
        }
        RustCheckMode::CargoClippy => {
            cmd.args(["clippy", "--all-targets", "--message-format=json"]);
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
    if let Some(flags) = build_rustflags(existing_rustflags.as_deref(), use_cranelift) {
        cmd.env("RUSTFLAGS", flags);
    }

    let output = cmd
        .output()
        .map_err(|source_err| VerifierError::CommandSpawn {
            program: "cargo".to_owned(),
            source: source_err,
        })?;

    let elapsed_ms = duration_to_millis(start);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    let mut diagnostics = parse_compiler_diagnostics(&stdout, &stderr);
    let (mut error_count, warning_count) = count_diagnostics(&diagnostics);

    if !output.status.success() && error_count == 0 {
        diagnostics.push(fallback_failure_diagnostic(&stdout, &stderr, "cargo"));
        error_count = 1;
    }

    let passed = output.status.success() && error_count == 0;

    Ok(RustVerificationReport {
        passed,
        mode,
        error_count,
        warning_count,
        diagnostics,
        policy_violations: Vec::new(),
        elapsed_ms,
    })
}

fn verify_metadata_path(path: &Path) -> Result<RustVerificationReport, VerifierError> {
    if !path.is_file() {
        return Err(VerifierError::InvalidRequest {
            reason: "EmitMetadata requires a single Rust source file or verify_rust_snippet; use CargoCheck, CargoClippy, or CargoTest for a Cargo project directory".to_owned(),
        });
    }

    let start = Instant::now();
    let temp_dir = TempDir::new()?;

    let output = Command::new("rustc")
        .arg("--edition")
        .arg("2024")
        .arg("--crate-type")
        .arg("lib")
        .arg("--crate-name")
        .arg("trs_file")
        .arg("--emit=metadata")
        .arg("--error-format=json")
        .arg("--out-dir")
        .arg(temp_dir.path())
        .arg(path)
        .output()
        .map_err(|source_err| VerifierError::CommandSpawn {
            program: "rustc".to_owned(),
            source: source_err,
        })?;

    let elapsed_ms = duration_to_millis(start);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    let mut diagnostics = parse_compiler_diagnostics(&stdout, &stderr);
    let (mut error_count, warning_count) = count_diagnostics(&diagnostics);

    if !output.status.success() && error_count == 0 {
        diagnostics.push(fallback_failure_diagnostic(&stdout, &stderr, "rustc"));
        error_count = 1;
    }

    let passed = output.status.success() && error_count == 0;

    Ok(RustVerificationReport {
        passed,
        mode: RustCheckMode::EmitMetadata,
        error_count,
        warning_count,
        diagnostics,
        policy_violations: Vec::new(),
        elapsed_ms,
    })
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrevToken {
    Other,
    Dot,
    DotUnwrap { line: u32 },
    DotExpect { line: u32 },
    Unsafe { line: u32 },
}

struct PolicyScanner<'a> {
    source: &'a str,
    bytes: &'a [u8],
    lines: Vec<&'a str>,
    pos: usize,
    line: u32,
    brace_depth: usize,
    pending_test_attr: bool,
    test_block_depth: Option<usize>,
    prev: PrevToken,
    violations: Vec<PolicyViolation>,
}

impl<'a> PolicyScanner<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            bytes: source.as_bytes(),
            lines: source.lines().collect(),
            pos: 0,
            line: 1,
            brace_depth: 0,
            pending_test_attr: false,
            test_block_depth: None,
            prev: PrevToken::Other,
            violations: Vec::new(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.pos
            .checked_add(offset)
            .and_then(|idx| self.bytes.get(idx).copied())
    }

    fn advance(&mut self) -> Option<u8> {
        let byte = self.bytes.get(self.pos).copied()?;
        self.pos += 1;
        if byte == b'\n' {
            self.line = self.line.saturating_add(1);
        }
        Some(byte)
    }

    fn in_test_code(&self) -> bool {
        self.test_block_depth.is_some()
    }

    fn record_violation(&mut self, kind: PolicyViolationKind, line: u32) {
        if self.in_test_code() {
            return;
        }
        let snippet = line
            .checked_sub(1)
            .and_then(|idx| usize::try_from(idx).ok())
            .and_then(|idx| self.lines.get(idx).copied())
            .map_or_else(String::new, |s| s.trim().to_owned());

        self.violations.push(PolicyViolation {
            kind,
            line,
            snippet,
        });
    }

    fn scan(&mut self) {
        while let Some(byte) = self.peek() {
            if byte.is_ascii_whitespace() {
                self.advance();
                continue;
            }
            if byte == b'/' && self.peek_at(1) == Some(b'/') {
                self.skip_line_comment();
                continue;
            }
            if byte == b'/' && self.peek_at(1) == Some(b'*') {
                self.skip_block_comment();
                continue;
            }
            if self.try_skip_string_literal() {
                self.prev = PrevToken::Other;
                continue;
            }
            if byte == b'\'' {
                self.skip_char_or_lifetime();
                self.prev = PrevToken::Other;
                continue;
            }
            if byte == b'#' && (self.peek_at(1) == Some(b'[') || self.peek_at(1) == Some(b'!')) {
                self.consume_attribute();
                self.prev = PrevToken::Other;
                continue;
            }
            if is_ident_start(byte) {
                self.handle_identifier();
                continue;
            }
            self.handle_punctuation(byte);
        }
    }

    fn handle_identifier(&mut self) {
        let ident_line = self.line;
        if self.peek() == Some(b'r') && self.peek_at(1) == Some(b'#') {
            self.advance();
            self.advance();
            while self.peek().is_some_and(is_ident_continue) {
                self.advance();
            }
            self.prev = PrevToken::Other;
            return;
        }

        let start = self.pos;
        while self.peek().is_some_and(is_ident_continue) {
            self.advance();
        }
        let ident = self.source.get(start..self.pos).unwrap_or("");

        match self.prev {
            PrevToken::Unsafe { line } if matches!(ident, "fn" | "impl" | "trait" | "extern") => {
                self.record_violation(PolicyViolationKind::UnsafeCode, line);
                self.prev = PrevToken::Other;
            }
            PrevToken::Dot if ident == "unwrap" => {
                self.prev = PrevToken::DotUnwrap { line: ident_line };
            }
            PrevToken::Dot if ident == "expect" => {
                self.prev = PrevToken::DotExpect { line: ident_line };
            }
            _ if ident == "unsafe" => {
                self.prev = PrevToken::Unsafe { line: ident_line };
            }
            _ => {
                self.prev = PrevToken::Other;
            }
        }
    }

    fn handle_punctuation(&mut self, byte: u8) {
        match byte {
            b'.' => {
                self.advance();
                if self.peek() == Some(b'.') {
                    while self.peek() == Some(b'.') || self.peek() == Some(b'=') {
                        self.advance();
                    }
                    self.prev = PrevToken::Other;
                } else {
                    self.prev = PrevToken::Dot;
                }
            }
            b'(' => {
                self.advance();
                match self.prev {
                    PrevToken::DotUnwrap { line } => {
                        self.record_violation(PolicyViolationKind::UnwrapCall, line);
                    }
                    PrevToken::DotExpect { line } => {
                        self.record_violation(PolicyViolationKind::ExpectCall, line);
                    }
                    _ => {}
                }
                self.prev = PrevToken::Other;
            }
            b'{' => {
                self.advance();
                if let PrevToken::Unsafe { line } = self.prev {
                    self.record_violation(PolicyViolationKind::UnsafeCode, line);
                }
                if self.test_block_depth.is_none() && self.pending_test_attr {
                    self.test_block_depth = Some(self.brace_depth);
                    self.pending_test_attr = false;
                }
                self.brace_depth = self.brace_depth.saturating_add(1);
                self.prev = PrevToken::Other;
            }
            b'}' => {
                self.advance();
                self.brace_depth = self.brace_depth.saturating_sub(1);
                if self.test_block_depth == Some(self.brace_depth) {
                    self.test_block_depth = None;
                }
                self.prev = PrevToken::Other;
            }
            b';' => {
                self.advance();
                if self.test_block_depth.is_none() {
                    self.pending_test_attr = false;
                }
                self.prev = PrevToken::Other;
            }
            _ => {
                self.advance();
                self.prev = PrevToken::Other;
            }
        }
    }

    fn skip_line_comment(&mut self) {
        while let Some(b) = self.advance() {
            if b == b'\n' {
                break;
            }
        }
    }

    fn skip_block_comment(&mut self) {
        self.advance();
        self.advance();
        let mut depth = 1usize;
        while depth > 0 {
            let Some(b) = self.peek() else {
                break;
            };
            if b == b'/' && self.peek_at(1) == Some(b'*') {
                self.advance();
                self.advance();
                depth += 1;
            } else if b == b'*' && self.peek_at(1) == Some(b'/') {
                self.advance();
                self.advance();
                depth -= 1;
            } else {
                self.advance();
            }
        }
    }

    fn try_skip_string_literal(&mut self) -> bool {
        let Some(first) = self.peek() else {
            return false;
        };

        if first == b'"' {
            self.skip_quoted_string();
            return true;
        }

        if matches!(first, b'b' | b'c') && self.peek_at(1) == Some(b'"') {
            self.advance();
            self.skip_quoted_string();
            return true;
        }

        if first == b'b' && self.peek_at(1) == Some(b'\'') {
            self.advance();
            self.skip_char_or_lifetime();
            return true;
        }

        let raw_prefix_len = if first == b'r' {
            Some(1usize)
        } else if matches!(first, b'b' | b'c') && self.peek_at(1) == Some(b'r') {
            Some(2usize)
        } else {
            None
        };

        if let Some(prefix_len) = raw_prefix_len {
            let mut hashes = 0usize;
            while self.peek_at(prefix_len + hashes) == Some(b'#') {
                hashes += 1;
            }
            if self.peek_at(prefix_len + hashes) == Some(b'"') {
                for _ in 0..=(prefix_len + hashes) {
                    self.advance();
                }
                self.skip_raw_string_body(hashes);
                return true;
            }
        }

        false
    }

    fn skip_quoted_string(&mut self) {
        self.advance();
        while let Some(b) = self.advance() {
            if b == b'\\' {
                self.advance();
            } else if b == b'"' {
                break;
            }
        }
    }

    fn skip_raw_string_body(&mut self, hashes: usize) {
        while let Some(b) = self.advance() {
            if b == b'"' {
                let mut matched = 0usize;
                while matched < hashes && self.peek_at(matched) == Some(b'#') {
                    matched += 1;
                }
                if matched == hashes {
                    for _ in 0..hashes {
                        self.advance();
                    }
                    break;
                }
            }
        }
    }

    fn skip_char_or_lifetime(&mut self) {
        self.advance();
        if self.peek() == Some(b'\\') {
            self.advance();
            while let Some(b) = self.advance() {
                if b == b'\'' || b == b'\n' {
                    break;
                }
            }
            return;
        }

        if let Some(rest) = self.source.get(self.pos..) {
            let mut chars = rest.chars();
            if let Some(first_ch) = chars.next()
                && first_ch != '\n'
                && first_ch != '\''
                && chars.next() == Some('\'')
            {
                for _ in 0..=first_ch.len_utf8() {
                    self.advance();
                }
                return;
            }
        }

        while self.peek().is_some_and(is_ident_continue) {
            self.advance();
        }
    }

    fn consume_attribute(&mut self) {
        self.advance();
        let is_inner = self.peek() == Some(b'!');
        if is_inner {
            self.advance();
        }
        if self.peek() != Some(b'[') {
            return;
        }
        self.advance();

        let content_start = self.pos;
        let mut bracket_depth = 1usize;
        let mut content_end = self.pos;

        while bracket_depth > 0 {
            let Some(b) = self.peek() else {
                content_end = self.pos;
                break;
            };
            if b == b'"' {
                self.skip_quoted_string();
                continue;
            }
            if b == b'/' && self.peek_at(1) == Some(b'/') {
                self.skip_line_comment();
                continue;
            }
            if b == b'/' && self.peek_at(1) == Some(b'*') {
                self.skip_block_comment();
                continue;
            }
            if b == b'[' {
                bracket_depth += 1;
                self.advance();
            } else if b == b']' {
                bracket_depth -= 1;
                if bracket_depth == 0 {
                    content_end = self.pos;
                }
                self.advance();
            } else {
                self.advance();
            }
        }

        if !is_inner
            && let Some(raw_inner) = self.source.get(content_start..content_end)
            && is_test_attribute(raw_inner)
        {
            self.pending_test_attr = true;
        }
    }

    fn into_report(self) -> PolicyScanReport {
        let mut unwrap_lines = Vec::new();
        let mut expect_lines = Vec::new();
        let mut unsafe_lines = Vec::new();

        for v in &self.violations {
            match v.kind {
                PolicyViolationKind::UnwrapCall => unwrap_lines.push(v.line),
                PolicyViolationKind::ExpectCall => expect_lines.push(v.line),
                PolicyViolationKind::UnsafeCode => unsafe_lines.push(v.line),
            }
        }

        PolicyScanReport {
            unwrap_lines,
            expect_lines,
            unsafe_lines,
            violations: self.violations,
        }
    }
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn is_test_attribute(raw: &str) -> bool {
    let compact: String = raw.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if compact == "cfg(test)" || compact == "test" || compact.ends_with("::test") {
        return true;
    }
    if compact.starts_with("cfg(all(")
        && (compact.contains("(test,") || compact.contains(",test,") || compact.contains(",test)"))
    {
        return true;
    }
    false
}

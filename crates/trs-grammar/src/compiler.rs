use std::fmt::Write as _;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use llguidance::api::TopLevelGrammar;
use llguidance::toktrie::{ApproximateTokEnv, TokenId};
use llguidance::{JsonCompileOptions, Matcher, ParserFactory};
use serde::{Deserialize, Serialize};
use trs_ir::{HardConstraint, IntentContract, SoftwareTaskKind, TargetLanguage, TargetRuntime};

use crate::error::GrammarError;

/// Supported L0 token-level grammar formats compiled by `llguidance`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrammarFormat {
    /// JSON Schema constraining serialized `IntentContract` payloads.
    JsonSchema,
    /// Contract-tailored Lark grammar constraining structured TRS deliverable envelopes.
    TrsContractLark,
}

/// Artifact emitted after compiling and validating an L0 grammar with `llguidance`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompiledGrammarArtifact {
    pub format: GrammarFormat,
    pub grammar_source: String,
    pub llguidance_validated: bool,
    pub compile_time_us: u64,
    pub bytes_len: usize,
}

/// Deterministic validation outcome from stepping candidate text through `llguidance`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrammarCheckResult {
    pub accepted: bool,
    pub stopped_at_byte: Option<usize>,
    pub compile_time_us: u64,
    pub check_time_us: u64,
    pub diagnostic: Option<String>,
}

static BYTE_PARSER_FACTORY: OnceLock<Result<ParserFactory, String>> = OnceLock::new();

fn byte_parser_factory() -> Result<&'static ParserFactory, GrammarError> {
    let cached = BYTE_PARSER_FACTORY.get_or_init(|| {
        let tok_env = ApproximateTokEnv::single_byte_env();
        let mut factory = ParserFactory::new_simple(&tok_env).map_err(|err| err.to_string())?;
        factory.quiet();
        Ok(factory)
    });

    cached
        .as_ref()
        .map_err(|message| GrammarError::GrammarCompile {
            message: message.clone(),
        })
}

fn duration_to_us(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

fn build_intent_schema_value() -> Result<serde_json::Value, GrammarError> {
    let mut schema = IntentContract::json_schema_value()?;
    let options = JsonCompileOptions {
        coerce_one_of: true,
        lenient: true,
        ..JsonCompileOptions::default()
    };
    let options_value = serde_json::to_value(&options)?;
    let root_object = schema
        .as_object_mut()
        .ok_or_else(|| GrammarError::GrammarCompile {
            message: "generated IntentContract JSON Schema root is not a JSON object".to_owned(),
        })?;
    root_object.insert("x-guidance".to_owned(), options_value);
    Ok(schema)
}

/// Generates the JSON Schema for [`IntentContract`] and validates full compilation through
/// `llguidance`.
pub fn compile_intent_schema_grammar() -> Result<CompiledGrammarArtifact, GrammarError> {
    let factory = byte_parser_factory()?;

    let compile_start = Instant::now();
    let schema = build_intent_schema_value()?;
    let grammar_source = serde_json::to_string_pretty(&schema)?;
    let top_level = TopLevelGrammar::from_json_schema(schema);

    let _parser = factory
        .create_parser(top_level)
        .map_err(|err| GrammarError::GrammarCompile {
            message: err.to_string(),
        })?;
    let compile_time_us = duration_to_us(compile_start.elapsed());
    let bytes_len = grammar_source.len();

    Ok(CompiledGrammarArtifact {
        format: GrammarFormat::JsonSchema,
        grammar_source,
        llguidance_validated: true,
        compile_time_us,
        bytes_len,
    })
}

/// Emits a compact, contract-tailored Lark grammar constraining TRS deliverable output and
/// validates full compilation through `llguidance`.
pub fn compile_contract_lark_grammar(
    contract: &IntentContract,
) -> Result<CompiledGrammarArtifact, GrammarError> {
    let factory = byte_parser_factory()?;

    let compile_start = Instant::now();
    let grammar_source = render_contract_lark_grammar(contract);
    let top_level = TopLevelGrammar::from_lark(grammar_source.clone());

    let _parser = factory
        .create_parser(top_level)
        .map_err(|err| GrammarError::GrammarCompile {
            message: err.to_string(),
        })?;
    let compile_time_us = duration_to_us(compile_start.elapsed());
    let bytes_len = grammar_source.len();

    Ok(CompiledGrammarArtifact {
        format: GrammarFormat::TrsContractLark,
        grammar_source,
        llguidance_validated: true,
        compile_time_us,
        bytes_len,
    })
}

/// Compiles `lark_grammar` with `llguidance` and deterministically steps `candidate_text` bytes
/// through the constraint parser.
pub fn validate_text_with_lark(
    lark_grammar: &str,
    candidate_text: &str,
) -> Result<GrammarCheckResult, GrammarError> {
    let top_level = TopLevelGrammar::from_lark(lark_grammar.to_owned());
    validate_with_grammar(top_level, candidate_text)
}

/// Validates `json_text` against the compiled [`IntentContract`] JSON Schema grammar through
/// `llguidance`.
pub fn validate_json_with_intent_schema(
    json_text: &str,
) -> Result<GrammarCheckResult, GrammarError> {
    let schema = build_intent_schema_value()?;
    let top_level = TopLevelGrammar::from_json_schema(schema);
    validate_with_grammar(top_level, json_text)
}

fn validate_with_grammar(
    grammar: TopLevelGrammar,
    candidate_text: &str,
) -> Result<GrammarCheckResult, GrammarError> {
    let factory = byte_parser_factory()?;

    let compile_start = Instant::now();
    let parser = factory
        .create_parser(grammar)
        .map_err(|err| GrammarError::GrammarCompile {
            message: err.to_string(),
        })?;
    let compile_time_us = duration_to_us(compile_start.elapsed());

    let check_start = Instant::now();
    let mut matcher = Matcher::new(Ok(parser));
    if let Some(message) = matcher.get_error() {
        return Err(GrammarError::Validation { message });
    }

    let tokens: Vec<TokenId> = candidate_text.bytes().map(u32::from).collect();
    let consumed = matcher
        .try_consume_tokens(&tokens)
        .map_err(|err| GrammarError::Validation {
            message: err.to_string(),
        })?;

    if consumed < tokens.len() {
        let check_time_us = duration_to_us(check_start.elapsed());
        let diagnostic = format_rejection_diagnostic(candidate_text, consumed);
        return Ok(GrammarCheckResult {
            accepted: false,
            stopped_at_byte: Some(consumed),
            compile_time_us,
            check_time_us,
            diagnostic: Some(diagnostic),
        });
    }

    let accepting = matcher
        .is_accepting()
        .map_err(|err| GrammarError::Validation {
            message: err.to_string(),
        })?;
    let check_time_us = duration_to_us(check_start.elapsed());

    if accepting {
        Ok(GrammarCheckResult {
            accepted: true,
            stopped_at_byte: None,
            compile_time_us,
            check_time_us,
            diagnostic: None,
        })
    } else {
        Ok(GrammarCheckResult {
            accepted: false,
            stopped_at_byte: Some(candidate_text.len()),
            compile_time_us,
            check_time_us,
            diagnostic: Some(format!(
                "unexpected end of input at byte offset {}: grammar is not in an accepting state",
                candidate_text.len()
            )),
        })
    }
}

fn format_rejection_diagnostic(text: &str, byte_offset: usize) -> String {
    let preview = safe_preview(text, byte_offset);
    match text.as_bytes().get(byte_offset) {
        Some(byte) => format!(
            "grammar rejected input at byte offset {byte_offset} (byte 0x{byte:02x}, near {preview:?})"
        ),
        None => format!("grammar rejected input at byte offset {byte_offset}"),
    }
}

fn safe_preview(text: &str, byte_offset: usize) -> String {
    let mut start = byte_offset.saturating_sub(12).min(text.len());
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = byte_offset.saturating_add(16).min(text.len());
    while end < text.len() && !text.is_char_boundary(end) {
        end += 1;
    }
    text.get(start..end).unwrap_or_default().to_owned()
}

fn render_contract_lark_grammar(contract: &IntentContract) -> String {
    let task_kind = task_kind_label(&contract.task);
    let target_lang = target_language_label(&contract.task);
    let fence_lang = fence_language_label(target_lang);
    let has_zero_unsafe = contract
        .constraints
        .iter()
        .any(|c| matches!(c, HardConstraint::ZeroUnsafe));
    let has_no_panic = contract
        .constraints
        .iter()
        .any(|c| matches!(c, HardConstraint::NoPanicInLib));
    let constraint_keywords = collect_constraint_keywords(&contract.constraints);

    let mut out = String::with_capacity(1024);
    let _ = writeln!(
        out,
        "start: header contract_line task_line target_line constraints_line signature_line deliverable_block footer"
    );
    let _ = writeln!(out, r#"header: "@trs_deliverable" NL"#);
    let _ = writeln!(out, r#"contract_line: "contract: " CONTRACT_ID NL"#);
    let _ = writeln!(out, r#"task_line: "task_kind: " TASK_KIND NL"#);
    let _ = writeln!(out, r#"target_line: "target_language: " TARGET_LANG NL"#);

    if constraint_keywords.is_empty() {
        let _ = writeln!(out, r#"constraints_line: "constraints: []" NL"#);
    } else {
        let _ = writeln!(
            out,
            r#"constraints_line: "constraints: [" constraint_list "]" NL"#
        );
        let _ = writeln!(
            out,
            r#"constraint_list: CONSTRAINT_KW (", " CONSTRAINT_KW)*"#
        );
    }

    let _ = writeln!(out, r#"signature_line: "signature: " SIGNATURE NL"#);
    let _ = writeln!(
        out,
        r#"deliverable_block: "````" FENCE_LANG NL code_lines "````" NL"#
    );
    let _ = writeln!(out, "code_lines: CODE_LINE+");
    let _ = writeln!(out, r#"footer: "@end_trs_deliverable" NL?"#);
    let _ = writeln!(out);

    let _ = writeln!(out, r"NL: /\r?\n/");
    let _ = writeln!(
        out,
        r#"CONTRACT_ID: "{}""#,
        escape_lark_literal(contract.id.as_str())
    );
    let _ = writeln!(out, r#"TASK_KIND: "{task_kind}""#);
    let _ = writeln!(out, r#"TARGET_LANG: "{target_lang}""#);
    let _ = writeln!(out, r#"FENCE_LANG: "{fence_lang}""#);

    if !constraint_keywords.is_empty() {
        let rendered_keywords = constraint_keywords
            .iter()
            .map(|kw| format!(r#""{}""#, escape_lark_literal(kw)))
            .collect::<Vec<_>>()
            .join(" | ");
        let _ = writeln!(out, "CONSTRAINT_KW: {rendered_keywords}");
    }

    let signature_regex = match (target_lang, has_zero_unsafe) {
        ("rust", true) => {
            r"/pub (async )?(fn|struct|enum|trait|type) [a-zA-Z_][a-zA-Z0-9_]*[^\r\n]*/"
        }
        ("rust", false) => {
            r"/pub (unsafe )?(async )?(fn|struct|enum|trait|type) [a-zA-Z_][a-zA-Z0-9_]*[^\r\n]*/"
        }
        ("wasm_wat", _) => r#"/\(export "[^"\r\n]+" \(func \$[a-zA-Z0-9_.-]+[^\r\n]*\)\)/"#,
        _ => r"/(export|world|interface) [a-zA-Z][a-zA-Z0-9_-]*[^\r\n]*/",
    };
    let _ = writeln!(out, "SIGNATURE: {signature_regex}");

    let _ = writeln!(
        out,
        r"RAW_CODE_LINE: /([^\r\n`][^\r\n]*|`([^\r\n`][^\r\n]*)?|`{{2}}([^\r\n`][^\r\n]*)?|`{{3}}([^\r\n`][^\r\n]*)?)?\r?\n/"
    );

    let mut code_line_terms = vec!["RAW_CODE_LINE"];
    if target_lang == "rust" && (has_zero_unsafe || has_no_panic) {
        let _ = writeln!(out, r"COMMENT_LINE: /[ \t]*\/\/[^\r\n]*\r?\n/");
    }
    if target_lang == "rust" && has_zero_unsafe {
        let _ = writeln!(
            out,
            r"FORBID_UNSAFE: ~COMMENT_LINE & /(([^\r\n]*[^a-zA-Z0-9_\r\n])?unsafe([ \t]*\{{[^\r\n]*|[ \t]+(async|const|extern|fn|trait|impl)([^a-zA-Z0-9_\r\n][^\r\n]*)?)|[^\r\n]*#[ \t]*!?[ \t]*\[[ \t]*unsafe[ \t]*\([^\r\n]*)\r?\n/"
        );
        code_line_terms.push("~FORBID_UNSAFE");
    }
    if target_lang == "rust" && has_no_panic {
        let _ = writeln!(
            out,
            r"FORBID_PANIC: ~COMMENT_LINE & /([^\r\n]*\.[ \t]*(unwrap|expect)[ \t]*\([^\r\n]*|([^\r\n]*[^a-zA-Z0-9_\r\n])?(Option|Result)[ \t]*::[ \t]*(unwrap|expect)([^a-zA-Z0-9_\r\n][^\r\n]*)?|([^\r\n]*[^a-zA-Z0-9_\r\n])?(panic|todo|unimplemented|unreachable)[ \t]*![^\r\n]*)\r?\n/"
        );
        code_line_terms.push("~FORBID_PANIC");
    }
    let _ = writeln!(out, "CODE_LINE: {}", code_line_terms.join(" & "));

    out
}

const fn task_kind_label(task: &SoftwareTaskKind) -> &'static str {
    match task {
        SoftwareTaskKind::Refactor { .. } => "refactor",
        SoftwareTaskKind::Codegen { .. } => "codegen",
        SoftwareTaskKind::AlgorithmSynthesis { .. } => "algorithm_synthesis",
    }
}

const fn target_language_label(task: &SoftwareTaskKind) -> &'static str {
    match task {
        SoftwareTaskKind::Refactor {
            target_language, ..
        }
        | SoftwareTaskKind::Codegen {
            target_language, ..
        } => match target_language {
            TargetLanguage::Rust => "rust",
            TargetLanguage::WasmWat => "wasm_wat",
            TargetLanguage::WasmComponent => "wasm_component",
        },
        SoftwareTaskKind::AlgorithmSynthesis { target_runtime, .. } => match target_runtime {
            TargetRuntime::NativeRust => "rust",
            TargetRuntime::WasmtimeSandbox { .. } => "wasm_wat",
        },
    }
}

const fn fence_language_label(target_lang: &str) -> &'static str {
    match target_lang.as_bytes() {
        b"rust" => "rust",
        b"wasm_wat" => "wat",
        _ => "wit",
    }
}

fn collect_constraint_keywords(constraints: &[HardConstraint]) -> Vec<String> {
    let mut keywords = Vec::new();
    for constraint in constraints {
        let kw = match constraint {
            HardConstraint::ZeroUnsafe => "zero_unsafe".to_owned(),
            HardConstraint::AllowUnsafeFfiOnly => "allow_unsafe_ffi_only".to_owned(),
            HardConstraint::NoPanicInLib => "no_panic_in_lib".to_owned(),
            HardConstraint::NoHeapAlloc => "no_heap_alloc".to_owned(),
            HardConstraint::DynamicCollectionsRequired => "dynamic_collections_required".to_owned(),
            HardConstraint::ZeroCopyBorrowing => "zero_copy_borrowing".to_owned(),
            HardConstraint::SharedMutableAcrossThreads => {
                "shared_mutable_across_threads".to_owned()
            }
            HardConstraint::SingleThreadedOnly => "single_threaded_only".to_owned(),
            HardConstraint::ParallelExecutionRequired => "parallel_execution_required".to_owned(),
            HardConstraint::DeterministicOutput => "deterministic_output".to_owned(),
            HardConstraint::PreservePublicAbi => "preserve_public_abi".to_owned(),
            HardConstraint::BreakingAbiAllowed => "breaking_abi_allowed".to_owned(),
            HardConstraint::MaxBinarySizeKb { .. } => "max_binary_size_kb".to_owned(),
            HardConstraint::MaxLatencyMs { .. } => "max_latency_ms".to_owned(),
            HardConstraint::MinThroughputOpsPerSec { .. } => {
                "min_throughput_ops_per_sec".to_owned()
            }
            HardConstraint::MaxDependencies { .. } => "max_dependencies".to_owned(),
            HardConstraint::Custom { key, .. } => {
                let trimmed = key.trim();
                if trimmed.is_empty() {
                    "custom".to_owned()
                } else {
                    format!("custom:{trimmed}")
                }
            }
        };
        if !keywords.contains(&kw) {
            keywords.push(kw);
        }
    }
    keywords
}

fn escape_lark_literal(raw: &str) -> String {
    let mut escaped = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => escaped.push_str(r"\\"),
            '"' => escaped.push_str(r#"\""#),
            '\n' => escaped.push_str(r"\n"),
            '\r' => escaped.push_str(r"\r"),
            '\t' => escaped.push_str(r"\t"),
            other => escaped.push(other),
        }
    }
    escaped
}

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::IrError;
use crate::types::IntentContract;

/// Result of Schema-Aligned Parsing (SAP), recording every automatic recovery step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SapParseReport {
    pub contract: IntentContract,
    pub repairs_applied: Vec<String>,
    pub clean_json: String,
}

/// Parses messy LLM/Agent output into a validated `IntentContract` using BAML-inspired
/// Schema-Aligned Parsing (SAP): markdown extraction, comment stripping, trailing comma
/// removal, single-quote normalization, and fuzzy enum/alias alignment.
pub fn parse_contract_sap(raw_input: &str) -> Result<SapParseReport, IrError> {
    let mut repairs = Vec::new();

    let extracted = extract_json_block(raw_input, &mut repairs);
    let no_comments = strip_json_comments(&extracted, &mut repairs);
    let normalized_quotes = repair_single_quoted_strings(&no_comments, &mut repairs);
    let no_trailing = strip_trailing_commas(&normalized_quotes, &mut repairs);

    let mut value: Value =
        serde_json::from_str(&no_trailing).map_err(|err| IrError::SapParseFailed {
            message: err.to_string(),
            repairs_attempted: repairs.clone(),
        })?;

    normalize_contract_aliases(&mut value, &mut repairs);

    let clean_json = serde_json::to_string_pretty(&value)?;
    let contract: IntentContract =
        serde_json::from_value(value).map_err(|err| IrError::SapParseFailed {
            message: err.to_string(),
            repairs_attempted: repairs.clone(),
        })?;

    Ok(SapParseReport {
        contract,
        repairs_applied: repairs,
        clean_json,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuoteState {
    None,
    Double,
    Single,
}

struct FencedBlock<'a> {
    info: &'a str,
    body: &'a str,
}

fn extract_json_block(raw: &str, repairs: &mut Vec<String>) -> String {
    let trimmed = raw.trim();

    if let Some(fenced) = extract_preferred_fenced_block(trimmed) {
        repairs.push("extracted JSON payload from markdown code fence".to_owned());
        return fenced.to_owned();
    }

    if let Some((start, end)) = extract_balanced_object(trimmed) {
        if start > 0 || end + 1 < trimmed.len() {
            repairs.push("trimmed surrounding prose outside root JSON object".to_owned());
        }
        return trimmed[start..=end].to_owned();
    }

    trimmed.to_owned()
}

fn extract_preferred_fenced_block(trimmed: &str) -> Option<&str> {
    let mut blocks = Vec::new();
    let mut cursor = 0;

    while let Some(rel_open) = trimmed[cursor..].find("```") {
        let open_end = cursor + rel_open + 3;
        let remaining = &trimmed[open_end..];
        let Some(rel_close) = remaining.find("```") else {
            break;
        };
        let inside = &remaining[..rel_close];
        let (info, body) = match inside.find('\n') {
            Some(nl) => (inside[..nl].trim(), inside[nl + 1..].trim()),
            None => ("", inside.trim()),
        };
        blocks.push(FencedBlock { info, body });
        cursor = open_end + rel_close + 3;
    }

    let is_json_fence = |info: &str| {
        info.split_whitespace().next().is_some_and(|tag| {
            tag.eq_ignore_ascii_case("json") || tag.eq_ignore_ascii_case("jsonc")
        })
    };

    blocks
        .iter()
        .find(|block| is_json_fence(block.info) && block.body.starts_with('{'))
        .or_else(|| blocks.iter().find(|block| is_json_fence(block.info)))
        .or_else(|| blocks.iter().find(|block| block.body.starts_with('{')))
        .map(|block| block.body)
}

fn extract_balanced_object(input: &str) -> Option<(usize, usize)> {
    let mut iter = input.char_indices().peekable();
    let mut quote = QuoteState::None;
    let mut escaped = false;
    let mut in_line_comment = false;
    let mut in_block_comment = false;
    let mut depth: usize = 0;
    let mut start_idx: Option<usize> = None;

    while let Some((idx, c)) = iter.next() {
        if in_line_comment {
            if c == '\n' {
                in_line_comment = false;
            }
            continue;
        }
        if in_block_comment {
            if c == '*' && iter.peek().is_some_and(|(_, next)| *next == '/') {
                let _ = iter.next();
                in_block_comment = false;
            }
            continue;
        }
        if quote != QuoteState::None {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if (quote == QuoteState::Double && c == '"')
                || (quote == QuoteState::Single && c == '\'')
            {
                quote = QuoteState::None;
            }
            continue;
        }

        match c {
            '/' if iter.peek().is_some_and(|(_, next)| *next == '/') => {
                let _ = iter.next();
                in_line_comment = true;
            }
            '/' if iter.peek().is_some_and(|(_, next)| *next == '*') => {
                let _ = iter.next();
                in_block_comment = true;
            }
            '"' => quote = QuoteState::Double,
            '\'' => quote = QuoteState::Single,
            '{' => {
                if depth == 0 {
                    start_idx = Some(idx);
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    return start_idx.map(|start| (start, idx));
                }
            }
            _ => {}
        }
    }

    None
}

fn strip_json_comments(input: &str, repairs: &mut Vec<String>) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut quote = QuoteState::None;
    let mut escaped = false;
    let mut removed = false;

    while i < chars.len() {
        let c = chars[i];
        if quote != QuoteState::None {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if (quote == QuoteState::Double && c == '"')
                || (quote == QuoteState::Single && c == '\'')
            {
                quote = QuoteState::None;
            }
            i += 1;
            continue;
        }

        if c == '"' {
            quote = QuoteState::Double;
            out.push(c);
            i += 1;
            continue;
        }

        if c == '\'' {
            quote = QuoteState::Single;
            out.push(c);
            i += 1;
            continue;
        }

        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            removed = true;
            i += 2;
            while i < chars.len() && chars[i] != '\n' && chars[i] != '\r' {
                i += 1;
            }
            continue;
        }

        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            removed = true;
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            continue;
        }

        out.push(c);
        i += 1;
    }

    if removed {
        repairs.push("stripped JSONC line/block comments".to_owned());
    }
    out
}

fn strip_trailing_commas(input: &str, repairs: &mut Vec<String>) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    let mut quote = QuoteState::None;
    let mut escaped = false;
    let mut removed = false;

    while i < chars.len() {
        let c = chars[i];
        if quote != QuoteState::None {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if (quote == QuoteState::Double && c == '"')
                || (quote == QuoteState::Single && c == '\'')
            {
                quote = QuoteState::None;
            }
            i += 1;
            continue;
        }

        if c == '"' {
            quote = QuoteState::Double;
            out.push(c);
            i += 1;
            continue;
        }

        if c == '\'' {
            quote = QuoteState::Single;
            out.push(c);
            i += 1;
            continue;
        }

        if c == ',' {
            let mut look = i + 1;
            while look < chars.len() && chars[look].is_whitespace() {
                look += 1;
            }
            if look < chars.len() && (chars[look] == '}' || chars[look] == ']') {
                removed = true;
                i += 1;
                continue;
            }
        }

        out.push(c);
        i += 1;
    }

    if removed {
        repairs.push("removed trailing commas before closing delimiters".to_owned());
    }
    out
}

fn repair_single_quoted_strings(input: &str, repairs: &mut Vec<String>) -> String {
    if serde_json::from_str::<Value>(input).is_ok() || !input.contains('\'') {
        return input.to_owned();
    }

    let mut out = String::with_capacity(input.len());
    let mut quote = QuoteState::None;
    let mut escaped = false;
    let mut changed = false;

    for c in input.chars() {
        match quote {
            QuoteState::Double => {
                out.push(c);
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    quote = QuoteState::None;
                }
            }
            QuoteState::Single => {
                if escaped {
                    match c {
                        '\'' => out.push('\''),
                        '\\' => out.push_str(r"\\"),
                        '"' => out.push_str(r#"\""#),
                        other => {
                            out.push('\\');
                            out.push(other);
                        }
                    }
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '\'' {
                    quote = QuoteState::None;
                    out.push('"');
                } else if c == '"' {
                    out.push_str(r#"\""#);
                } else {
                    out.push(c);
                }
            }
            QuoteState::None => {
                if c == '"' {
                    quote = QuoteState::Double;
                    out.push(c);
                } else if c == '\'' {
                    quote = QuoteState::Single;
                    changed = true;
                    out.push('"');
                } else {
                    out.push(c);
                }
            }
        }
    }

    if quote == QuoteState::Single && escaped {
        out.push('\\');
    }

    if changed {
        repairs.push("converted single-quoted JSON strings to double quotes".to_owned());
    }
    out
}

fn normalize_contract_aliases(value: &mut Value, repairs: &mut Vec<String>) {
    let Some(obj) = value.as_object_mut() else {
        return;
    };

    if let Some(agency) = obj.get_mut("agency_level")
        && let Some(raw) = agency.as_str()
    {
        let canonical = match raw.to_ascii_lowercase().as_str() {
            "h1" | "auto" | "full_auto" => Some("h1_full_auto"),
            "h2" | "confirm_high_risk" => Some("h2_confirm_high_risk"),
            "h3" | "partner" | "equal_partner" => Some("h3_equal_partner"),
            "h4" | "co_design" => Some("h4_co_design"),
            "h5" | "human_led" => Some("h5_human_led"),
            _ => None,
        };
        if let Some(mapped) = canonical
            && mapped != raw
        {
            repairs.push(format!("normalized agency_level '{raw}' -> '{mapped}'"));
            *agency = Value::String(mapped.to_owned());
        }
    }

    if let Some(task) = obj.get_mut("task").and_then(Value::as_object_mut) {
        normalize_language_field(task, "source_language", repairs);
        normalize_language_field(task, "target_language", repairs);

        if let Some(crate_kind) = task.get_mut("crate_kind")
            && let Some(raw) = crate_kind.as_str()
        {
            let canonical = match raw.to_ascii_lowercase().as_str() {
                "lib" | "library" => Some("library"),
                "bin" | "binary" | "cli" => Some("binary"),
                "wasm" | "wasm_sandbox" => Some("wasm_sandbox"),
                _ => None,
            };
            if let Some(mapped) = canonical
                && mapped != raw
            {
                repairs.push(format!("normalized crate_kind '{raw}' -> '{mapped}'"));
                *crate_kind = Value::String(mapped.to_owned());
            }
        }
    }
}

fn normalize_language_field(
    obj: &mut serde_json::Map<String, Value>,
    field: &str,
    repairs: &mut Vec<String>,
) {
    let Some(entry) = obj.get_mut(field) else {
        return;
    };
    let Some(raw) = entry.as_str() else {
        return;
    };
    let canonical = match raw.to_ascii_lowercase().as_str() {
        "rs" | "rust" => Some("rust"),
        "py" | "python" => Some("python"),
        "ts" | "typescript" | "js" => Some("type_script"),
        "c" => Some("c"),
        "c++" | "cpp" => Some("cpp"),
        "go" | "golang" => Some("go"),
        "java" => Some("java"),
        "wat" | "wasm" | "wasm_wat" => Some("wasm_wat"),
        "wasm_component" | "wit" => Some("wasm_component"),
        _ => None,
    };
    if let Some(mapped) = canonical
        && mapped != raw
    {
        repairs.push(format!("normalized {field} '{raw}' -> '{mapped}'"));
        *entry = Value::String(mapped.to_owned());
    }
}

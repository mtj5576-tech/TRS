use std::collections::HashSet;
use std::fmt::Write as _;

use crate::types::{IntentContract, SoftwareTaskKind};

const MAX_TYPE_RECURSION_DEPTH: usize = 16;

/// Exports an `IntentContract` into a WebAssembly Interface Types (WIT) contract skeleton
/// suitable for Wasmtime Component Model sandboxing and polyglot agent interfaces.
pub fn export_wit_contract(contract: &IntentContract) -> String {
    let pkg_name = sanitize_wit_ident(contract.id.as_str(), "trs");
    let mut out = String::new();
    let _ = writeln!(out, "package trs:{pkg_name}@0.1.0;");
    let _ = writeln!(out);
    let _ = writeln!(out, "interface contract {{");
    let _ = writeln!(out, "    record verification-result {{");
    let _ = writeln!(out, "        passed: bool,");
    let _ = writeln!(out, "        summary: string,");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out);

    match &contract.task {
        SoftwareTaskKind::Refactor { target_modules, .. } => {
            emit_refactor_interface(&mut out, target_modules);
        }
        SoftwareTaskKind::Codegen {
            entry_interface, ..
        } => {
            emit_codegen_interface(&mut out, entry_interface);
        }
        SoftwareTaskKind::AlgorithmSynthesis {
            input_signature,
            output_signature,
            ..
        } => {
            emit_algorithm_interface(&mut out, input_signature, output_signature);
        }
    }

    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
    let _ = writeln!(out, "world {pkg_name}-sandbox {{");
    let _ = writeln!(out, "    export contract;");
    let _ = writeln!(out, "}}");
    out
}

fn emit_refactor_interface(out: &mut String, target_modules: &[String]) {
    let clean_modules: Vec<String> = target_modules
        .iter()
        .map(|m| sanitize_wit_comment(m))
        .filter(|m| !m.is_empty())
        .collect();
    if clean_modules.is_empty() {
        let _ = writeln!(out, "    /// Behavior-preserving refactored entrypoint.");
    } else {
        let _ = writeln!(
            out,
            "    /// Behavior-preserving refactored entrypoint ({} modules: {}).",
            clean_modules.len(),
            clean_modules.join(", ")
        );
    }
    let _ = writeln!(
        out,
        "    execute-refactored: func(payload: string) -> result<string, string>;"
    );
}

fn emit_codegen_interface(out: &mut String, entry_interface: &str) {
    let clean_entry = sanitize_wit_comment(entry_interface);
    if let Some(sig) = parse_fn_signature(&clean_entry) {
        let fn_name = sanitize_wit_ident(&sig.name, "fn");
        let params = format_wit_params(&parse_wit_params(&sig.params));
        let _ = writeln!(out, "    /// Codegen entrypoint: {clean_entry}");
        match sig.ret.as_deref().and_then(map_return_type_to_wit) {
            Some(ret_ty) => {
                let _ = writeln!(out, "    {fn_name}: func({params}) -> {ret_ty};");
            }
            None => {
                let _ = writeln!(out, "    {fn_name}: func({params});");
            }
        }
    } else {
        let fn_name = sanitize_wit_ident(&clean_entry, "fn");
        let _ = writeln!(out, "    /// Codegen entrypoint: {clean_entry}");
        let _ = writeln!(
            out,
            "    {fn_name}: func(input: string) -> result<string, string>;"
        );
    }
}

fn emit_algorithm_interface(out: &mut String, input_signature: &str, output_signature: &str) {
    let clean_in = sanitize_wit_comment(input_signature);
    let clean_out = sanitize_wit_comment(output_signature);
    let _ = writeln!(
        out,
        "    /// Synthesized algorithm: ({clean_in}) -> {clean_out}"
    );
    let params = format_wit_params(&parse_wit_params(&clean_in));
    match map_return_type_to_wit(&clean_out) {
        Some(ret_ty) => {
            let _ = writeln!(out, "    compute: func({params}) -> {ret_ty};");
        }
        None => {
            let _ = writeln!(out, "    compute: func({params});");
        }
    }
}

struct ParsedFnSignature {
    name: String,
    params: String,
    ret: Option<String>,
}

fn parse_fn_signature(clean: &str) -> Option<ParsedFnSignature> {
    let rest = strip_fn_qualifiers(clean);
    let open_paren = rest.find('(')?;
    let close_paren = find_matching_paren(rest, open_paren)?;
    let prefix = rest[..open_paren].trim();
    if prefix.is_empty() {
        return None;
    }

    // Strip optional generic parameter list `<...>` attached to the function name.
    let prefix_without_generics = match prefix.find('<') {
        Some(lt) => prefix[..lt].trim(),
        None => prefix,
    };

    let raw_name = prefix_without_generics.split_whitespace().last()?;
    if raw_name.is_empty() || raw_name == "fn" || raw_name == "pub" {
        return None;
    }

    let params = rest[open_paren + 1..close_paren].trim().to_owned();
    let tail = rest[close_paren + 1..].trim();
    let return_type = tail.strip_prefix("->").map(|r| {
        let trimmed = r.trim();
        trimmed
            .split_once(" where ")
            .map_or(trimmed, |(before, _)| before.trim())
            .trim_end_matches(['{', ';'])
            .trim()
            .to_owned()
    });

    Some(ParsedFnSignature {
        name: raw_name.to_owned(),
        params,
        ret: return_type,
    })
}

fn strip_fn_qualifiers(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(after_pub) = s.strip_prefix("pub") {
            let trimmed = after_pub.trim_start();
            if trimmed.starts_with('(')
                && let Some(close) = find_matching_paren(trimmed, 0)
            {
                s = &trimmed[close + 1..];
                continue;
            }
            if after_pub.starts_with(char::is_whitespace) {
                s = trimmed;
                continue;
            }
        }
        if let Some(after_extern) = s.strip_prefix("extern")
            && after_extern.starts_with(char::is_whitespace)
        {
            let trimmed = after_extern.trim_start();
            if let Some(after_quote) = trimmed.strip_prefix('"')
                && let Some(end_quote) = after_quote.find('"')
            {
                s = &after_quote[end_quote + 1..];
                continue;
            }
            s = trimmed;
            continue;
        }
        let mut stripped_kw = false;
        for kw in ["async", "const", "unsafe", "fn"] {
            if let Some(after_kw) = s.strip_prefix(kw)
                && after_kw.starts_with(char::is_whitespace)
            {
                s = after_kw.trim_start();
                stripped_kw = true;
                break;
            }
        }
        if !stripped_kw {
            break;
        }
    }
    s
}

fn find_matching_paren(s: &str, open_idx: usize) -> Option<usize> {
    let mut depth: usize = 0;
    for (offset, ch) in s[open_idx..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(open_idx + offset);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_wit_params(raw_signature: &str) -> Vec<(String, String)> {
    let trimmed = strip_outer_matching_parens(raw_signature.trim());
    if trimmed.is_empty() || is_unit_type(trimmed) {
        return Vec::new();
    }

    let parts = split_top_level_commas(trimmed);
    let single_part = parts.len() == 1;
    let mut used_names = HashSet::with_capacity(parts.len());
    let mut params = Vec::with_capacity(parts.len());

    for (idx, part) in parts.into_iter().enumerate() {
        let part = part.trim();
        if part.is_empty() || is_unit_type(part) {
            continue;
        }

        let (base_name, raw_ty) = if let Some((name, ty)) = split_param_name_and_type(part) {
            let name = name.strip_prefix("mut ").unwrap_or(name).trim();
            (sanitize_wit_ident(name, "arg"), ty)
        } else {
            let default_name = if single_part {
                "input".to_owned()
            } else {
                format!("arg{idx}")
            };
            (default_name, part)
        };

        let unique_name = deduplicate_name(&base_name, idx, &mut used_names);
        let wit_ty = map_type_to_wit(raw_ty, 0);
        params.push((unique_name, wit_ty));
    }

    params
}

fn format_wit_params(params: &[(String, String)]) -> String {
    params
        .iter()
        .map(|(name, ty)| format!("{name}: {ty}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn deduplicate_name(base: &str, idx: usize, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_owned()) {
        return base.to_owned();
    }
    let mut candidate = format!("{base}-{idx}");
    let mut suffix = idx;
    while !used.insert(candidate.clone()) {
        suffix += 1;
        candidate = format!("{base}-{suffix}");
    }
    candidate
}

fn split_param_name_and_type(part: &str) -> Option<(&str, &str)> {
    let mut angle_depth: usize = 0;
    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;
    let bytes = part.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        match bytes[i] {
            b'<' => angle_depth += 1,
            b'>' => angle_depth = angle_depth.saturating_sub(1),
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b':' if angle_depth == 0 && paren_depth == 0 && bracket_depth == 0 => {
                if bytes.get(i + 1) == Some(&b':') {
                    i += 2;
                    continue;
                }
                let name = part[..i].trim();
                let ty = part[i + 1..].trim();
                if !name.is_empty() && !ty.is_empty() {
                    return Some((name, ty));
                }
                return None;
            }
            _ => {}
        }
        i += 1;
    }

    None
}

fn map_return_type_to_wit(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || is_unit_type(trimmed) {
        None
    } else {
        Some(map_type_to_wit(trimmed, 0))
    }
}

fn map_type_to_wit(raw: &str, depth: usize) -> String {
    if depth >= MAX_TYPE_RECURSION_DEPTH {
        return "string".to_owned();
    }

    let cleaned = strip_leading_refs_and_lifetimes(raw.trim());
    if cleaned.is_empty() || is_unit_type(cleaned) {
        return "string".to_owned();
    }

    // Slice or fixed-size array syntax: `[T]` or `[T; N]`.
    if let Some(inner) = cleaned.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        let elem = split_top_level_semicolon(inner).map_or(inner.trim(), |(ty, _)| ty.trim());
        return format!("list<{}>", map_type_to_wit(elem, depth + 1));
    }

    // Tuple syntax: `(A, B, ...)`.
    if cleaned.starts_with('(') && find_matching_paren(cleaned, 0) == Some(cleaned.len() - 1) {
        let inner = cleaned[1..cleaned.len() - 1].trim();
        let elems = split_top_level_commas(inner);
        return match elems.as_slice() {
            [] => "string".to_owned(),
            [single] => map_type_to_wit(single, depth + 1),
            many => {
                let mapped: Vec<String> = many
                    .iter()
                    .map(|item| map_type_to_wit(item, depth + 1))
                    .collect();
                format!("tuple<{}>", mapped.join(", "))
            }
        };
    }

    // Strip Rust module path prefix before any generic `<...>` (e.g. `std::vec::Vec<T>`).
    let unqualified = strip_module_path_prefix(cleaned);

    // Generic containers: `Vec<T>`, `list<T>`, `Option<T>`, `Result<T, E>`, `tuple<...>`.
    if let Some((head, inner)) = split_generic_type(unqualified) {
        return map_generic_type_to_wit(head, inner, depth);
    }

    match unqualified.to_ascii_lowercase().as_str() {
        "i8" | "s8" => "s8".to_owned(),
        "i16" | "s16" => "s16".to_owned(),
        "i32" | "s32" => "s32".to_owned(),
        "i64" | "s64" | "isize" => "s64".to_owned(),
        "u8" => "u8".to_owned(),
        "u16" => "u16".to_owned(),
        "u32" => "u32".to_owned(),
        "u64" | "usize" => "u64".to_owned(),
        "f32" => "f32".to_owned(),
        "f64" => "f64".to_owned(),
        "bool" => "bool".to_owned(),
        "char" => "char".to_owned(),
        // `str`, `string`, `String`, and unrecognized domain types map safely to WIT `string`.
        _ => "string".to_owned(),
    }
}

fn map_generic_type_to_wit(head: &str, inner: &str, depth: usize) -> String {
    match head.to_ascii_lowercase().as_str() {
        "vec" | "list" | "vecdeque" => {
            format!("list<{}>", map_type_to_wit(inner, depth + 1))
        }
        "option" => format!("option<{}>", map_type_to_wit(inner, depth + 1)),
        "result" => map_result_generic(inner, depth),
        "tuple" => {
            let elems = split_top_level_commas(inner);
            match elems.as_slice() {
                [] => "string".to_owned(),
                [single] => map_type_to_wit(single, depth + 1),
                many => {
                    let mapped: Vec<String> = many
                        .iter()
                        .map(|item| map_type_to_wit(item, depth + 1))
                        .collect();
                    format!("tuple<{}>", mapped.join(", "))
                }
            }
        }
        "box" | "arc" | "rc" => map_type_to_wit(inner, depth + 1),
        "cow" => {
            let args = split_top_level_commas(inner);
            args.last()
                .map_or_else(|| "string".to_owned(), |ty| map_type_to_wit(ty, depth + 1))
        }
        _ => "string".to_owned(),
    }
}

fn map_result_generic(inner: &str, depth: usize) -> String {
    let args = split_top_level_commas(inner);
    match args.as_slice() {
        [] => "result".to_owned(),
        [ok_ty] => {
            if is_unit_type(ok_ty) {
                "result<_, string>".to_owned()
            } else {
                format!("result<{}, string>", map_type_to_wit(ok_ty, depth + 1))
            }
        }
        [ok_ty, err_ty, ..] => match (is_unit_type(ok_ty), is_unit_type(err_ty)) {
            (true, true) => "result".to_owned(),
            (true, false) => format!("result<_, {}>", map_type_to_wit(err_ty, depth + 1)),
            (false, true) => format!("result<{}>", map_type_to_wit(ok_ty, depth + 1)),
            (false, false) => format!(
                "result<{}, {}>",
                map_type_to_wit(ok_ty, depth + 1),
                map_type_to_wit(err_ty, depth + 1)
            ),
        },
    }
}

fn strip_leading_refs_and_lifetimes(mut s: &str) -> &str {
    loop {
        s = s.trim();
        if let Some(rest) = s.strip_prefix('&') {
            s = rest.trim_start();
            if let Some(after_tick) = s.strip_prefix('\'') {
                let end = after_tick
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(after_tick.len());
                s = after_tick[end..].trim_start();
            }
            if let Some(after_mut) = s.strip_prefix("mut")
                && after_mut.starts_with(|c: char| c.is_whitespace() || c == '[' || c == '(')
            {
                s = after_mut.trim_start();
            }
            continue;
        }
        break;
    }
    s
}

fn strip_module_path_prefix(s: &str) -> &str {
    let head_end = s.find('<').unwrap_or(s.len());
    let head = &s[..head_end];
    match head.rfind("::") {
        Some(sep) => &s[sep + 2..],
        None => s,
    }
}

fn split_generic_type(s: &str) -> Option<(&str, &str)> {
    let open = s.find('<')?;
    if !s.ends_with('>') {
        return None;
    }
    let mut depth: usize = 0;
    for (offset, ch) in s[open..].char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    if open + offset + 1 == s.len() {
                        return Some((s[..open].trim(), s[open + 1..s.len() - 1].trim()));
                    }
                    return None;
                }
            }
            _ => {}
        }
    }
    None
}

fn strip_outer_matching_parens(mut s: &str) -> &str {
    while s.starts_with('(') && find_matching_paren(s, 0) == Some(s.len() - 1) {
        s = s[1..s.len() - 1].trim();
    }
    s
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut angle_depth: usize = 0;
    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;
    let mut start = 0;

    for (idx, ch) in s.char_indices() {
        match ch {
            '<' => angle_depth += 1,
            '>' => angle_depth = angle_depth.saturating_sub(1),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            ',' if angle_depth == 0 && paren_depth == 0 && bracket_depth == 0 => {
                let piece = s[start..idx].trim();
                if !piece.is_empty() {
                    parts.push(piece);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }

    let tail = s[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn split_top_level_semicolon(s: &str) -> Option<(&str, &str)> {
    let mut angle_depth: usize = 0;
    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;
    for (idx, ch) in s.char_indices() {
        match ch {
            '<' => angle_depth += 1,
            '>' => angle_depth = angle_depth.saturating_sub(1),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            ';' if angle_depth == 0 && paren_depth == 0 && bracket_depth == 0 => {
                return Some((&s[..idx], &s[idx + 1..]));
            }
            _ => {}
        }
    }
    None
}

fn is_unit_type(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed == "()" || trimmed == "_" || trimmed.eq_ignore_ascii_case("unit")
}

/// Strips `\r`, `\n`, ASCII control characters, and Unicode line separators so user-supplied
/// strings cannot break out of a WIT `///` comment line or inject WIT syntax.
fn sanitize_wit_comment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = true;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() || matches!(ch, '\u{2028}' | '\u{2029}') {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out.trim_end().to_owned()
}

fn sanitize_wit_ident(raw: &str, fallback_prefix: &str) -> String {
    let mut ident = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_control() || ch.is_control() {
            continue;
        }
        if ch.is_ascii_alphanumeric() {
            ident.push(ch.to_ascii_lowercase());
        } else if (ch == '-' || ch == '_' || ch == ' ') && !ident.ends_with('-') {
            ident.push('-');
        }
    }
    let trimmed = ident.trim_matches('-');
    if trimmed.is_empty() || trimmed.as_bytes()[0].is_ascii_digit() || is_wit_keyword(trimmed) {
        if trimmed.is_empty() {
            format!("{fallback_prefix}-item")
        } else {
            format!("{fallback_prefix}-{trimmed}")
        }
    } else {
        trimmed.to_owned()
    }
}

fn is_wit_keyword(ident: &str) -> bool {
    matches!(
        ident,
        "use"
            | "type"
            | "func"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "s8"
            | "s16"
            | "s32"
            | "s64"
            | "f32"
            | "f64"
            | "char"
            | "record"
            | "resource"
            | "own"
            | "borrow"
            | "flags"
            | "variant"
            | "enum"
            | "bool"
            | "string"
            | "option"
            | "result"
            | "future"
            | "stream"
            | "list"
            | "tuple"
            | "as"
            | "from"
            | "static"
            | "interface"
            | "world"
            | "import"
            | "export"
            | "package"
            | "include"
            | "with"
    )
}

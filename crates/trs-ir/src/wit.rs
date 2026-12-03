use std::fmt::Write as _;

use crate::types::{IntentContract, SoftwareTaskKind};

/// Exports an `IntentContract` into a WebAssembly Interface Types (WIT) contract skeleton
/// suitable for Wasmtime Component Model sandboxing and polyglot agent interfaces.
pub fn export_wit_contract(contract: &IntentContract) -> String {
    let pkg_name = sanitize_wit_ident(contract.id.as_str());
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
            let _ = writeln!(
                out,
                "    /// Behavior-preserving refactored entrypoint ({} modules).",
                target_modules.len()
            );
            let _ = writeln!(
                out,
                "    execute-refactored: func(payload: string) -> result<string, string>;"
            );
        }
        SoftwareTaskKind::Codegen {
            entry_interface, ..
        } => {
            let fn_name = sanitize_wit_ident(entry_interface);
            let _ = writeln!(
                out,
                "    {fn_name}: func(input: string) -> result<string, string>;"
            );
        }
        SoftwareTaskKind::AlgorithmSynthesis {
            input_signature,
            output_signature,
            ..
        } => {
            let _ = writeln!(
                out,
                "    /// Synthesized algorithm: ({input_signature}) -> {output_signature}"
            );
            let _ = writeln!(
                out,
                "    compute: func(input: list<s64>) -> result<s64, string>;"
            );
        }
    }

    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
    let _ = writeln!(out, "world {pkg_name}-sandbox {{");
    let _ = writeln!(out, "    export contract;");
    let _ = writeln!(out, "}}");
    out
}

fn sanitize_wit_ident(raw: &str) -> String {
    let mut ident = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            ident.push(ch.to_ascii_lowercase());
        } else if (ch == '-' || ch == '_' || ch == ' ') && !ident.ends_with('-') {
            ident.push('-');
        }
    }
    let trimmed = ident.trim_matches('-');
    if trimmed.is_empty() || trimmed.as_bytes()[0].is_ascii_digit() {
        format!("trs-{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

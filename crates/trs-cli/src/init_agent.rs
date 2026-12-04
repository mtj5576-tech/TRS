use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use clap::ValueEnum;
use serde::Serialize;
use serde_json::json;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AgentTarget {
    Antigravity,
    ClaudeCode,
    Codex,
    All,
}

#[derive(Debug, Serialize)]
pub struct InitAgentReport {
    pub target: String,
    pub trs_binary: String,
    pub files_written: Vec<String>,
}

pub fn init_agent_configs(target: AgentTarget, output_dir: &Path) -> Result<InitAgentReport> {
    let trs_bin =
        std::env::current_exe().map_or_else(|_| "trs".to_owned(), |p| p.display().to_string());
    init_agent_configs_with_binary(target, output_dir, &trs_bin)
}

pub fn init_agent_configs_with_binary(
    target: AgentTarget,
    output_dir: &Path,
    trs_bin: &str,
) -> Result<InitAgentReport> {
    let mut written = Vec::new();

    if matches!(target, AgentTarget::Antigravity | AgentTarget::All) {
        let dir = output_dir.join("antigravity");
        fs::create_dir_all(&dir)?;
        let mcp_path = dir.join("mcp_config.json");
        let payload = json!({
            "mcpServers": {
                "trs-intent-compiler": {
                    "command": trs_bin,
                    "args": ["mcp"],
                    "env": {
                        "TRS_EXPERIENCE_LOG": ".trs/experience.jsonl"
                    }
                }
            }
        });
        let content = format!("{}\n", serde_json::to_string_pretty(&payload)?);
        fs::write(&mcp_path, content)
            .with_context(|| format!("failed to write {}", mcp_path.display()))?;
        written.push(mcp_path.display().to_string());
    }

    if matches!(target, AgentTarget::ClaudeCode | AgentTarget::All) {
        let dir = output_dir.join("claude-code");
        fs::create_dir_all(&dir)?;
        let mcp_path = dir.join(".mcp.json");
        let payload = json!({
            "mcpServers": {
                "trs-intent-compiler": {
                    "type": "stdio",
                    "command": trs_bin,
                    "args": ["mcp"],
                    "env": {
                        "TRS_EXPERIENCE_LOG": ".trs/experience.jsonl"
                    }
                }
            }
        });
        let content = format!("{}\n", serde_json::to_string_pretty(&payload)?);
        fs::write(&mcp_path, content)
            .with_context(|| format!("failed to write {}", mcp_path.display()))?;
        written.push(mcp_path.display().to_string());
    }

    if matches!(target, AgentTarget::Codex | AgentTarget::All) {
        let dir = output_dir.join("codex");
        fs::create_dir_all(&dir)?;
        let toml_path = dir.join("config.trs.toml");
        let escaped_bin = format_toml_basic_string(trs_bin);
        let content = format!(
            "[mcp_servers.trs-intent-compiler]\ncommand = {escaped_bin}\nargs = [\"mcp\"]\n\n[mcp_servers.trs-intent-compiler.env]\nTRS_EXPERIENCE_LOG = \".trs/experience.jsonl\"\n"
        );
        fs::write(&toml_path, content)
            .with_context(|| format!("failed to write {}", toml_path.display()))?;
        written.push(toml_path.display().to_string());
    }

    Ok(InitAgentReport {
        target: format!("{target:?}").to_ascii_lowercase(),
        trs_binary: trs_bin.to_owned(),
        files_written: written,
    })
}

/// Encodes an arbitrary UTF-8 string as a valid TOML v1.0 basic string literal.
pub fn format_toml_basic_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str(r"\\"),
            '"' => out.push_str(r#"\""#),
            '\n' => out.push_str(r"\n"),
            '\r' => out.push_str(r"\r"),
            '\t' => out.push_str(r"\t"),
            '\u{08}' => out.push_str(r"\b"),
            '\u{0C}' => out.push_str(r"\f"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", u32::from(c));
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

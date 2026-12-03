use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use clap::ValueEnum;
use serde::Serialize;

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
    let escaped_bin = trs_bin.replace('\\', "\\\\");
    let mut written = Vec::new();

    if matches!(target, AgentTarget::Antigravity | AgentTarget::All) {
        let dir = output_dir.join("antigravity");
        fs::create_dir_all(&dir)?;
        let mcp_path = dir.join("mcp_config.json");
        let content = format!(
            "{{\n  \"mcpServers\": {{\n    \"trs-intent-compiler\": {{\n      \"command\": \"{escaped_bin}\",\n      \"args\": [\"mcp\"],\n      \"env\": {{\n        \"TRS_EXPERIENCE_LOG\": \".trs/experience.jsonl\"\n      }}\n    }}\n  }}\n}}\n"
        );
        fs::write(&mcp_path, content)
            .with_context(|| format!("failed to write {}", mcp_path.display()))?;
        written.push(mcp_path.display().to_string());
    }

    if matches!(target, AgentTarget::ClaudeCode | AgentTarget::All) {
        let dir = output_dir.join("claude-code");
        fs::create_dir_all(&dir)?;
        let mcp_path = dir.join(".mcp.json");
        let content = format!(
            "{{\n  \"mcpServers\": {{\n    \"trs-intent-compiler\": {{\n      \"type\": \"stdio\",\n      \"command\": \"{escaped_bin}\",\n      \"args\": [\"mcp\"],\n      \"env\": {{\n        \"TRS_EXPERIENCE_LOG\": \".trs/experience.jsonl\"\n      }}\n    }}\n  }}\n}}\n"
        );
        fs::write(&mcp_path, content)
            .with_context(|| format!("failed to write {}", mcp_path.display()))?;
        written.push(mcp_path.display().to_string());
    }

    if matches!(target, AgentTarget::Codex | AgentTarget::All) {
        let dir = output_dir.join("codex");
        fs::create_dir_all(&dir)?;
        let toml_path = dir.join("config.trs.toml");
        let content = format!(
            "[mcp_servers.trs-intent-compiler]\ncommand = \"{escaped_bin}\"\nargs = [\"mcp\"]\n\n[mcp_servers.trs-intent-compiler.env]\nTRS_EXPERIENCE_LOG = \".trs/experience.jsonl\"\n"
        );
        fs::write(&toml_path, content)
            .with_context(|| format!("failed to write {}", toml_path.display()))?;
        written.push(toml_path.display().to_string());
    }

    Ok(InitAgentReport {
        target: format!("{target:?}").to_ascii_lowercase(),
        trs_binary: trs_bin,
        files_written: written,
    })
}

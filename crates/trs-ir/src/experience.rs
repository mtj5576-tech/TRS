use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::IrError;

/// Structured trajectory record stored in JSONL for offline RSI translator evolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExperienceRecord {
    pub contract_id: String,
    pub task_kind: String,
    pub sap_repairs_count: usize,
    pub unconfirmed_assumptions: usize,
    pub conflicts_detected: usize,
    pub verification_rounds: u32,
    pub passed: bool,
    pub elapsed_ms: u64,
    pub lessons: Vec<String>,
}

/// Appends one `ExperienceRecord` line to a JSONL archive file.
pub fn append_experience(path: &Path, record: &ExperienceRecord) -> Result<(), std::io::Error> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let line = serde_json::to_string(record).map_err(std::io::Error::other)?;
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{line}")?;
    Ok(())
}

/// Loads all recorded experience trajectories from a JSONL archive file.
pub fn load_experiences(path: &Path) -> Result<Vec<ExperienceRecord>, IrError> {
    let content = std::fs::read_to_string(path).map_err(|err| IrError::SapParseFailed {
        message: format!("failed to read experience archive: {err}"),
        repairs_attempted: Vec::new(),
    })?;
    let mut out = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let rec: ExperienceRecord = serde_json::from_str(trimmed)?;
        out.push(rec);
    }
    Ok(out)
}

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Args, Subcommand};
use serde_json::{Value, json};
use trs_verifier::{CandidateInput, RepairTree, compute_artifact_hash};

#[derive(Debug, Args)]
pub struct TreefinementArgs {
    /// JSON file storing the persistent `RepairTree` state across repair turns.
    #[arg(long, default_value = ".trs/repair_tree.json")]
    pub state: PathBuf,

    #[command(subcommand)]
    pub action: TreefinementAction,
}

#[derive(Debug, Subcommand)]
pub enum TreefinementAction {
    /// Record a candidate verification outcome and return frontier/backtracking guidance.
    Record {
        #[arg(long)]
        parent_id: Option<usize>,
        #[arg(long, default_value_t = 1)]
        round: u32,
        #[arg(long, default_value_t = 0)]
        errors: usize,
        #[arg(long, default_value_t = 0)]
        warnings: usize,
        #[arg(long, default_value_t = 0)]
        policy_violations: usize,
        #[arg(long, default_value_t = false)]
        passed: bool,
        #[arg(long, default_value = "")]
        summary: String,
        #[arg(long)]
        artifact_file: Option<PathBuf>,
    },
    /// Return the optimal frontier candidate to expand next.
    Frontier,
    /// Print full search summary and all recorded nodes.
    Summary,
    /// Reset the state file to an empty repair tree.
    Reset,
}

pub fn execute_treefinement(args: &TreefinementArgs) -> Result<Value> {
    match &args.action {
        TreefinementAction::Reset => {
            if args.state.exists() {
                fs::remove_file(&args.state)
                    .with_context(|| format!("failed to remove {}", args.state.display()))?;
            }
            Ok(json!({ "state": args.state.display().to_string(), "reset": true }))
        }
        TreefinementAction::Frontier => {
            let tree = load_tree(&args.state)?;
            Ok(json!({
                "best_frontier": tree.select_best_frontier(),
                "summary": tree.summary()
            }))
        }
        TreefinementAction::Summary => {
            let tree = load_tree(&args.state)?;
            Ok(json!({
                "summary": tree.summary(),
                "nodes": tree.nodes()
            }))
        }
        TreefinementAction::Record {
            parent_id,
            round,
            errors,
            warnings,
            policy_violations,
            passed,
            summary,
            artifact_file,
        } => {
            let mut tree = load_tree(&args.state)?;
            let artifact_src = match artifact_file {
                Some(path) => fs::read_to_string(path)
                    .with_context(|| format!("failed to read {}", path.display()))?,
                None => summary.clone(),
            };
            let recorded = tree
                .record_candidate(CandidateInput {
                    parent_id: *parent_id,
                    round: *round,
                    error_count: *errors,
                    warning_count: *warnings,
                    policy_violation_count: *policy_violations,
                    passed: *passed,
                    summary: summary.clone(),
                    artifact_hash: compute_artifact_hash(&artifact_src),
                })
                .clone();
            save_tree(&args.state, &tree)?;
            let best = tree.select_best_frontier().cloned();
            let should_backtrack = best.as_ref().is_some_and(|b| b.id != recorded.id);
            Ok(json!({
                "recorded": recorded,
                "best_frontier": best,
                "should_backtrack": should_backtrack,
                "summary": tree.summary()
            }))
        }
    }
}

fn load_tree(path: &Path) -> Result<RepairTree> {
    if !path.exists() {
        return Ok(RepairTree::new());
    }
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read repair tree {}", path.display()))?;
    let tree: RepairTree = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse repair tree {}", path.display()))?;
    Ok(tree)
}

fn save_tree(path: &Path, tree: &RepairTree) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let serialized = format!("{}\n", serde_json::to_string_pretty(tree)?);
    fs::write(path, serialized)
        .with_context(|| format!("failed to write repair tree {}", path.display()))?;
    Ok(())
}

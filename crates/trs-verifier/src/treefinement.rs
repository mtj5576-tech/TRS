use std::cmp::Reverse;

use serde::{Deserialize, Serialize};

use crate::rust_verifier::RustVerificationReport;

/// Input payload for recording a new candidate node into a [`RepairTree`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateInput {
    pub parent_id: Option<usize>,
    pub round: u32,
    pub error_count: usize,
    pub warning_count: usize,
    pub policy_violation_count: usize,
    pub passed: bool,
    pub summary: String,
    pub artifact_hash: String,
}

/// A single candidate node in an AlphaVerus-inspired Treefinement repair search tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateNode {
    pub id: usize,
    pub parent_id: Option<usize>,
    pub round: u32,
    pub error_count: usize,
    pub warning_count: usize,
    pub policy_violation_count: usize,
    pub passed: bool,
    pub summary: String,
    pub artifact_hash: String,
}

impl CandidateNode {
    /// Computes the monotonic penalty score for frontier selection.
    ///
    /// Lower scores are strictly better. Passing candidates always score lower than failing
    /// candidates; among failing candidates, compiler errors outweigh policy violations, which
    /// outweigh warnings.
    pub const fn penalty_score(&self) -> usize {
        let failed_base: usize = if self.passed { 0 } else { 1_000 };
        let error_penalty = self.error_count.saturating_mul(100);
        let policy_penalty = self.policy_violation_count.saturating_mul(50);
        failed_base
            .saturating_add(error_penalty)
            .saturating_add(policy_penalty)
            .saturating_add(self.warning_count)
    }
}

/// Compact summary of a [`RepairTree`] search trajectory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreefinementSummary {
    pub total_candidates: usize,
    pub max_round: u32,
    pub passed: bool,
    pub best_candidate_id: Option<usize>,
    pub best_penalty_score: Option<usize>,
    pub backtrack_count: usize,
    pub regression_count: usize,
    pub best_summary: Option<String>,
}

/// AlphaVerus-inspired Treefinement repair search state tracker with automatic backtracking.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepairTree {
    nodes: Vec<CandidateNode>,
}

impl RepairTree {
    /// Creates an empty repair search tree.
    pub fn new() -> Self {
        Self { nodes: Vec::new() }
    }

    /// Records a verified candidate into the search tree and returns the stored [`CandidateNode`].
    pub fn record_candidate(&mut self, input: CandidateInput) -> &CandidateNode {
        let id = self.nodes.len();
        let node = CandidateNode {
            id,
            parent_id: input.parent_id,
            round: input.round,
            error_count: input.error_count,
            warning_count: input.warning_count,
            policy_violation_count: input.policy_violation_count,
            passed: input.passed,
            summary: input.summary,
            artifact_hash: input.artifact_hash,
        };
        self.nodes.push(node);
        &self.nodes[id]
    }

    /// Convenience helper to record a [`RustVerificationReport`] directly into the search tree.
    pub fn record_rust_report(
        &mut self,
        parent_id: Option<usize>,
        round: u32,
        report: &RustVerificationReport,
        summary: impl Into<String>,
        artifact_source: &str,
    ) -> &CandidateNode {
        self.record_candidate(CandidateInput {
            parent_id,
            round,
            error_count: report.error_count,
            warning_count: report.warning_count,
            policy_violation_count: report.policy_violations.len(),
            passed: report.passed,
            summary: summary.into(),
            artifact_hash: compute_artifact_hash(artifact_source),
        })
    }

    /// Selects the optimal candidate frontier to expand next.
    ///
    /// Chooses the node with the lowest [`CandidateNode::penalty_score`], breaking ties by newest
    /// `round` and then newest `id`. If a repair step worsens diagnostics, selection automatically
    /// backtracks to the superior ancestor or sibling candidate.
    pub fn select_best_frontier(&self) -> Option<&CandidateNode> {
        self.nodes
            .iter()
            .min_by_key(|node| (node.penalty_score(), Reverse(node.round), Reverse(node.id)))
    }

    /// Returns `true` if any recorded candidate passed all verification gates.
    pub fn has_passed(&self) -> bool {
        self.nodes.iter().any(|node| node.passed)
    }

    /// Returns all recorded candidate nodes in insertion order.
    pub fn nodes(&self) -> &[CandidateNode] {
        &self.nodes
    }

    /// Looks up a candidate node by its identifier.
    pub fn get(&self, id: usize) -> Option<&CandidateNode> {
        self.nodes.get(id)
    }

    /// Returns the ancestry chain from the root down to the candidate `id`.
    pub fn lineage(&self, id: usize) -> Vec<&CandidateNode> {
        let mut chain = Vec::new();
        let mut cursor = Some(id);
        let max_steps = self.nodes.len();
        let mut steps = 0;

        while let Some(node_id) = cursor {
            if steps >= max_steps {
                break;
            }
            let Some(node) = self.nodes.get(node_id) else {
                break;
            };
            chain.push(node);
            cursor = node.parent_id;
            steps += 1;
        }

        chain.reverse();
        chain
    }

    /// Produces a compact [`TreefinementSummary`] of search progress, regressions, and backtracks.
    pub fn summary(&self) -> TreefinementSummary {
        let best = self.select_best_frontier();
        let max_round = self.nodes.iter().map(|node| node.round).max().unwrap_or(0);

        let mut backtrack_count = 0usize;
        let mut regression_count = 0usize;

        for node in &self.nodes {
            if let Some(parent_id) = node.parent_id {
                if node.id > 0 && parent_id.saturating_add(1) != node.id {
                    backtrack_count += 1;
                }
                if let Some(parent) = self.nodes.get(parent_id)
                    && node.penalty_score() > parent.penalty_score()
                {
                    regression_count += 1;
                }
            }
        }

        TreefinementSummary {
            total_candidates: self.nodes.len(),
            max_round,
            passed: self.has_passed(),
            best_candidate_id: best.map(|node| node.id),
            best_penalty_score: best.map(CandidateNode::penalty_score),
            backtrack_count,
            regression_count,
            best_summary: best.map(|node| node.summary.clone()),
        }
    }
}

/// Computes a deterministic 64-bit FNV-1a hex digest for candidate artifact deduplication.
pub fn compute_artifact_hash(artifact: &str) -> String {
    const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;

    let mut hash = FNV_OFFSET_BASIS;
    for byte in artifact.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    format!("{hash:016x}")
}

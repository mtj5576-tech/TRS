use serde::{Deserialize, Serialize};

use crate::types::{
    AssumptionImpact, AssumptionStatus, CrateKind, ExplicitAssumption, HardConstraint,
    HumanAgencyLevel, IntentContract, SoftwareTaskKind, SourceLanguage,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClarificationQuestion {
    pub assumption_id: String,
    pub field: String,
    pub impact: AssumptionImpact,
    pub prompt: String,
    pub default_inferred: String,
    pub options: Vec<String>,
}

/// Astrogator-style underspecification report isolating implicit assumptions (p \ s).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssumptionsReport {
    pub contract_id: String,
    pub agency_level: HumanAgencyLevel,
    pub total_assumptions: usize,
    pub blocking_questions: Vec<ClarificationQuestion>,
    pub detected_gaps: Vec<ExplicitAssumption>,
    pub can_proceed_automatically: bool,
}

/// Inspects an `IntentContract` for missing specifications and evaluates whether
/// human confirmation is required according to `HumanAgencyLevel`.
pub fn check_assumptions(contract: &IntentContract) -> AssumptionsReport {
    let detected_gaps: Vec<ExplicitAssumption> = detect_underspecified_gaps(contract)
        .into_iter()
        .filter(|gap| {
            !contract
                .assumptions
                .iter()
                .any(|existing| existing.id == gap.id || existing.field == gap.field)
        })
        .collect();

    let mut all_unconfirmed: Vec<&ExplicitAssumption> = contract
        .assumptions
        .iter()
        .filter(|a| matches!(a.status, AssumptionStatus::Unconfirmed))
        .collect();
    all_unconfirmed.extend(detected_gaps.iter());

    let threshold = blocking_threshold(contract.agency_level);
    let blocking_questions: Vec<ClarificationQuestion> = all_unconfirmed
        .into_iter()
        .filter(|item| item.impact >= threshold)
        .map(|item| ClarificationQuestion {
            assumption_id: item.id.clone(),
            field: item.field.clone(),
            impact: item.impact,
            prompt: format!(
                "Confirm '{}' (default: '{}'): {}",
                item.field, item.inferred_value, item.rationale
            ),
            default_inferred: item.inferred_value.clone(),
            options: item.options.clone(),
        })
        .collect();

    let total_assumptions = contract.assumptions.len() + detected_gaps.len();
    let can_proceed_automatically = blocking_questions.is_empty();

    AssumptionsReport {
        contract_id: contract.id.as_str().to_owned(),
        agency_level: contract.agency_level,
        total_assumptions,
        blocking_questions,
        detected_gaps,
        can_proceed_automatically,
    }
}

fn detect_underspecified_gaps(contract: &IntentContract) -> Vec<ExplicitAssumption> {
    let mut detected = Vec::new();
    check_missing_verifier(contract, &mut detected);
    check_unsafe_and_panic_policies(contract, &mut detected);
    check_abi_and_concurrency(contract, &mut detected);
    detected
}

fn check_missing_verifier(contract: &IntentContract, detected: &mut Vec<ExplicitAssumption>) {
    if contract.acceptance.is_empty() {
        detected.push(ExplicitAssumption {
            id: "gap-missing-verifier".to_owned(),
            field: "acceptance".to_owned(),
            inferred_value: "cargo_check_clean + unit_tests_pass".to_owned(),
            rationale: "No deterministic acceptance predicate was specified; TRS requires an objective environment verifier.".to_owned(),
            impact: AssumptionImpact::Critical,
            status: AssumptionStatus::Unconfirmed,
            options: vec![
                "cargo_check_clean + unit_tests_pass".to_owned(),
                "cargo_check_clean + clippy_clean + property_tests_pass".to_owned(),
                "wasm_exec_equals".to_owned(),
            ],
        });
    }
}

fn check_unsafe_and_panic_policies(
    contract: &IntentContract,
    detected: &mut Vec<ExplicitAssumption>,
) {
    let has_unsafe_policy = contract.constraints.iter().any(|c| {
        matches!(
            c,
            HardConstraint::ZeroUnsafe | HardConstraint::AllowUnsafeFfiOnly
        )
    });
    if !has_unsafe_policy {
        let impact = match &contract.task {
            SoftwareTaskKind::Refactor {
                source_language: SourceLanguage::C | SourceLanguage::Cpp,
                ..
            } => AssumptionImpact::High,
            _ => AssumptionImpact::Medium,
        };
        detected.push(ExplicitAssumption {
            id: "gap-unsafe-policy".to_owned(),
            field: "constraints.unsafe_policy".to_owned(),
            inferred_value: "zero_unsafe".to_owned(),
            rationale: "Safety boundary for unsafe blocks is underspecified in natural language."
                .to_owned(),
            impact,
            status: AssumptionStatus::Unconfirmed,
            options: vec!["zero_unsafe".to_owned(), "allow_unsafe_ffi_only".to_owned()],
        });
    }

    let is_library = matches!(
        &contract.task,
        SoftwareTaskKind::Codegen {
            crate_kind: CrateKind::Library,
            ..
        } | SoftwareTaskKind::Refactor { .. }
    );
    let has_panic_policy = contract
        .constraints
        .iter()
        .any(|c| matches!(c, HardConstraint::NoPanicInLib));
    if is_library && !has_panic_policy {
        detected.push(ExplicitAssumption {
            id: "gap-panic-policy".to_owned(),
            field: "constraints.panic_policy".to_owned(),
            inferred_value: "no_panic_in_lib".to_owned(),
            rationale: "Library error handling policy (Result vs panic/unwrap) was not explicitly declared.".to_owned(),
            impact: AssumptionImpact::High,
            status: AssumptionStatus::Unconfirmed,
            options: vec![
                "no_panic_in_lib (all failures via Result)".to_owned(),
                "allow_expect_on_internal_invariants".to_owned(),
            ],
        });
    }
}

fn check_abi_and_concurrency(contract: &IntentContract, detected: &mut Vec<ExplicitAssumption>) {
    if let SoftwareTaskKind::Refactor { .. } = &contract.task {
        let has_abi_policy = contract.constraints.iter().any(|c| {
            matches!(
                c,
                HardConstraint::PreservePublicAbi | HardConstraint::BreakingAbiAllowed
            )
        });
        if !has_abi_policy {
            detected.push(ExplicitAssumption {
                id: "gap-abi-compat".to_owned(),
                field: "constraints.abi_compatibility".to_owned(),
                inferred_value: "preserve_public_abi".to_owned(),
                rationale:
                    "Refactoring request did not state whether public API/ABI signatures may break."
                        .to_owned(),
                impact: AssumptionImpact::High,
                status: AssumptionStatus::Unconfirmed,
                options: vec![
                    "preserve_public_abi".to_owned(),
                    "breaking_abi_allowed (greenfield simplification)".to_owned(),
                ],
            });
        }
    }

    let has_perf_budget = contract.constraints.iter().any(|c| {
        matches!(
            c,
            HardConstraint::MaxLatencyMs { .. } | HardConstraint::MinThroughputOpsPerSec { .. }
        )
    });
    let has_thread_policy = contract.constraints.iter().any(|c| {
        matches!(
            c,
            HardConstraint::SingleThreadedOnly | HardConstraint::ParallelExecutionRequired
        )
    });
    if has_perf_budget && !has_thread_policy {
        detected.push(ExplicitAssumption {
            id: "gap-concurrency-model".to_owned(),
            field: "constraints.concurrency_model".to_owned(),
            inferred_value: "single_threaded_only".to_owned(),
            rationale: "Performance target was given without specifying concurrency or threading constraints.".to_owned(),
            impact: AssumptionImpact::Medium,
            status: AssumptionStatus::Unconfirmed,
            options: vec![
                "single_threaded_only".to_owned(),
                "parallel_execution_required".to_owned(),
            ],
        });
    }
}

const fn blocking_threshold(level: HumanAgencyLevel) -> AssumptionImpact {
    match level {
        HumanAgencyLevel::H1FullAuto => AssumptionImpact::Critical,
        HumanAgencyLevel::H2ConfirmHighRisk => AssumptionImpact::High,
        HumanAgencyLevel::H3EqualPartner => AssumptionImpact::Medium,
        HumanAgencyLevel::H4CoDesign | HumanAgencyLevel::H5HumanLed => AssumptionImpact::Low,
    }
}

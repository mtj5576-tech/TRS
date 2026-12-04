//! L1 Salsa incremental query kernel and Egglog equality saturation engine.

pub mod egglog_rules;
pub mod error;
pub mod salsa_db;

pub use egglog_rules::{
    AnalysisReport, ConflictSeverity, PipelineSimplification, SemanticConflict, analyze_contract,
};
pub use error::EngineError;
pub use salsa_db::{IncrementalTrsSession, SessionAnalysis};

#[cfg(test)]
mod tests {
    use trs_ir::{
        AcceptancePredicate, ContractId, CrateKind, HardConstraint, HumanAgencyLevel,
        IntentContract, IrError, NonEmptyText, PipelineStep, SoftwareTaskKind, TargetLanguage,
    };

    use super::*;

    fn sample_contract(
        constraints: Vec<HardConstraint>,
        pipeline: Vec<PipelineStep>,
    ) -> IntentContract {
        IntentContract {
            id: ContractId::parse("trs-engine-test").expect("valid contract id"),
            title: NonEmptyText::parse("title", "TRS Engine Verification Contract")
                .expect("valid title"),
            raw_intent: NonEmptyText::parse(
                "raw_intent",
                "Validate L1 Egglog conflict detection and pipeline simplification",
            )
            .expect("valid intent"),
            agency_level: HumanAgencyLevel::H2ConfirmHighRisk,
            task: SoftwareTaskKind::Codegen {
                target_language: TargetLanguage::Rust,
                crate_kind: CrateKind::Library,
                entry_interface: "pub fn run(input: &[u8]) -> Result<Vec<u8>, Error>".to_owned(),
            },
            constraints,
            pipeline,
            assumptions: vec![],
            acceptance: vec![
                AcceptancePredicate::CargoCheckClean,
                AcceptancePredicate::UnitTestsPass { min_tests: 1 },
            ],
        }
    }

    #[test]
    fn clean_contract_produces_zero_conflicts() {
        let contract = sample_contract(
            vec![
                HardConstraint::ZeroUnsafe,
                HardConstraint::NoPanicInLib,
                HardConstraint::DeterministicOutput,
                HardConstraint::MaxDependencies { limit: 3 },
                HardConstraint::ParallelExecutionRequired,
            ],
            vec![
                PipelineStep::ParseInput {
                    format: "json".to_owned(),
                },
                PipelineStep::ValidateSchema,
                PipelineStep::NormalizeData,
                PipelineStep::VerifyContract,
            ],
        );

        let report = analyze_contract(&contract).expect("egglog analysis should succeed");
        assert_eq!(report.contract_id, "trs-engine-test");
        assert_eq!(report.conflicts, Vec::<SemanticConflict>::new());
        assert!(!report.has_blocking_conflicts);
        assert_eq!(report.simplification.original_steps, 4);
        assert_eq!(report.simplification.simplified_steps, 4);
        assert_eq!(report.simplification.steps_eliminated, 0);
        assert_eq!(report.simplification.rules_applied, Vec::<String>::new());
    }

    #[test]
    fn detects_every_contradiction_pair_individually() {
        let cases: Vec<(Vec<HardConstraint>, &str, ConflictSeverity, bool)> = vec![
            (
                vec![
                    HardConstraint::NoHeapAlloc,
                    HardConstraint::DynamicCollectionsRequired,
                ],
                "no-alloc-vs-dynamic-collections",
                ConflictSeverity::Error,
                true,
            ),
            (
                vec![
                    HardConstraint::SingleThreadedOnly,
                    HardConstraint::ParallelExecutionRequired,
                ],
                "single-thread-vs-parallel",
                ConflictSeverity::Error,
                true,
            ),
            (
                vec![
                    HardConstraint::PreservePublicAbi,
                    HardConstraint::BreakingAbiAllowed,
                ],
                "abi-preserve-vs-break",
                ConflictSeverity::Error,
                true,
            ),
            (
                vec![
                    HardConstraint::ZeroUnsafe,
                    HardConstraint::AllowUnsafeFfiOnly,
                ],
                "unsafe-policy-conflict",
                ConflictSeverity::Error,
                true,
            ),
            (
                vec![
                    HardConstraint::ZeroCopyBorrowing,
                    HardConstraint::SharedMutableAcrossThreads,
                ],
                "zero-copy-vs-shared-mut",
                ConflictSeverity::Warning,
                false,
            ),
            (
                vec![
                    HardConstraint::MaxDependencies { limit: 0 },
                    HardConstraint::ParallelExecutionRequired,
                ],
                "zero-deps-limits-parallel",
                ConflictSeverity::Warning,
                false,
            ),
        ];

        for (constraints, expected_code, expected_severity, expected_blocking) in cases {
            let contract = sample_contract(constraints, vec![]);
            let report = analyze_contract(&contract).expect("egglog analysis should succeed");
            assert_eq!(
                report.has_blocking_conflicts, expected_blocking,
                "unexpected blocking flag for {expected_code}"
            );
            assert_eq!(
                report.conflicts.len(),
                1,
                "expected exactly 1 conflict for {expected_code}, got {:?}",
                report.conflicts
            );
            let conflict = &report.conflicts[0];
            assert_eq!(conflict.code, expected_code);
            assert_eq!(conflict.severity, expected_severity);
            assert_eq!(conflict.involved_constraints.len(), 2);
            assert_ne!(conflict.message, "");
        }
    }

    #[test]
    fn detects_all_six_conflicts_together_and_deduplicates_hard_constraints() {
        let contract = sample_contract(
            vec![
                HardConstraint::NoHeapAlloc,
                HardConstraint::NoHeapAlloc,
                HardConstraint::DynamicCollectionsRequired,
                HardConstraint::SingleThreadedOnly,
                HardConstraint::ParallelExecutionRequired,
                HardConstraint::PreservePublicAbi,
                HardConstraint::BreakingAbiAllowed,
                HardConstraint::ZeroUnsafe,
                HardConstraint::ZeroUnsafe,
                HardConstraint::AllowUnsafeFfiOnly,
                HardConstraint::ZeroCopyBorrowing,
                HardConstraint::SharedMutableAcrossThreads,
                HardConstraint::MaxDependencies { limit: 0 },
            ],
            vec![],
        );

        let report = analyze_contract(&contract).expect("egglog analysis should succeed");
        assert!(report.has_blocking_conflicts);
        assert_eq!(report.conflicts.len(), 6);

        let codes: Vec<&str> = report.conflicts.iter().map(|c| c.code.as_str()).collect();
        assert_eq!(
            codes,
            vec![
                "abi-preserve-vs-break",
                "no-alloc-vs-dynamic-collections",
                "single-thread-vs-parallel",
                "unsafe-policy-conflict",
                "zero-copy-vs-shared-mut",
                "zero-deps-limits-parallel",
            ]
        );
        assert!(
            report
                .simplification
                .rules_applied
                .contains(&"deduplicate-hard-constraints".to_owned())
        );
    }

    #[test]
    fn nonzero_max_dependencies_does_not_conflict_with_parallelism() {
        let contract = sample_contract(
            vec![
                HardConstraint::MaxDependencies { limit: 1 },
                HardConstraint::ParallelExecutionRequired,
            ],
            vec![],
        );

        let report = analyze_contract(&contract).expect("egglog analysis should succeed");
        assert_eq!(report.conflicts, Vec::<SemanticConflict>::new());
        assert!(!report.has_blocking_conflicts);
    }

    #[test]
    fn simplifies_redundant_adjacent_idempotent_pipeline_steps() {
        let contract = sample_contract(
            vec![HardConstraint::ZeroUnsafe],
            vec![
                PipelineStep::ParseInput {
                    format: "csv".to_owned(),
                },
                PipelineStep::ValidateSchema,
                PipelineStep::ValidateSchema,
                PipelineStep::ValidateSchema,
                PipelineStep::NormalizeData,
                PipelineStep::NormalizeData,
                PipelineStep::Transform {
                    name: "trim_whitespace".to_owned(),
                    idempotent: true,
                },
                PipelineStep::Transform {
                    name: "trim_whitespace".to_owned(),
                    idempotent: true,
                },
                PipelineStep::Transform {
                    name: "lowercase".to_owned(),
                    idempotent: true,
                },
                PipelineStep::Transform {
                    name: "append_checksum".to_owned(),
                    idempotent: false,
                },
                PipelineStep::Transform {
                    name: "append_checksum".to_owned(),
                    idempotent: false,
                },
                PipelineStep::CacheResult,
                PipelineStep::ValidateSchema,
                PipelineStep::SerializeOutput {
                    format: "json".to_owned(),
                },
                PipelineStep::VerifyContract,
            ],
        );

        let report = analyze_contract(&contract).expect("egglog simplification should succeed");
        let simp = &report.simplification;

        assert_eq!(simp.original_steps, 15);
        assert_eq!(simp.simplified_steps, 11);
        assert_eq!(simp.steps_eliminated, 4);
        assert_eq!(
            simp.simplified_pipeline,
            vec![
                PipelineStep::ParseInput {
                    format: "csv".to_owned(),
                },
                PipelineStep::ValidateSchema,
                PipelineStep::NormalizeData,
                PipelineStep::Transform {
                    name: "trim_whitespace".to_owned(),
                    idempotent: true,
                },
                PipelineStep::Transform {
                    name: "lowercase".to_owned(),
                    idempotent: true,
                },
                PipelineStep::Transform {
                    name: "append_checksum".to_owned(),
                    idempotent: false,
                },
                PipelineStep::Transform {
                    name: "append_checksum".to_owned(),
                    idempotent: false,
                },
                PipelineStep::CacheResult,
                PipelineStep::ValidateSchema,
                PipelineStep::SerializeOutput {
                    format: "json".to_owned(),
                },
                PipelineStep::VerifyContract,
            ]
        );
        assert_eq!(
            simp.rules_applied,
            vec![
                "collapse-adjacent-idempotent-transform",
                "collapse-adjacent-normalize-data",
                "collapse-adjacent-validate-schema",
            ]
        );
    }

    #[test]
    fn preserves_non_adjacent_duplicates_and_mixed_idempotency() {
        let contract = sample_contract(
            vec![],
            vec![
                PipelineStep::ValidateSchema,
                PipelineStep::NormalizeData,
                PipelineStep::ValidateSchema,
                PipelineStep::Transform {
                    name: "rewrite".to_owned(),
                    idempotent: true,
                },
                PipelineStep::Transform {
                    name: "rewrite".to_owned(),
                    idempotent: false,
                },
            ],
        );

        let report = analyze_contract(&contract).expect("egglog analysis should succeed");
        assert_eq!(report.simplification.original_steps, 5);
        assert_eq!(report.simplification.simplified_steps, 5);
        assert_eq!(report.simplification.steps_eliminated, 0);
        assert_eq!(report.simplification.simplified_pipeline, contract.pipeline);
        assert_eq!(report.simplification.rules_applied, Vec::<String>::new());
    }

    #[test]
    fn escapes_special_characters_losslessly_through_egglog() {
        let special = "fmt \"quoted\" \\slash\\\n\tline2";
        let contract = sample_contract(
            vec![HardConstraint::Custom {
                key: "k\"1\\a".to_owned(),
                value: "v\n\t2".to_owned(),
            }],
            vec![
                PipelineStep::ParseInput {
                    format: special.to_owned(),
                },
                PipelineStep::Transform {
                    name: special.to_owned(),
                    idempotent: true,
                },
                PipelineStep::Transform {
                    name: special.to_owned(),
                    idempotent: true,
                },
                PipelineStep::SerializeOutput {
                    format: special.to_owned(),
                },
            ],
        );

        let report = analyze_contract(&contract).expect("special chars should round-trip cleanly");
        assert_eq!(report.simplification.original_steps, 4);
        assert_eq!(report.simplification.simplified_steps, 3);
        assert_eq!(report.simplification.steps_eliminated, 1);
        assert_eq!(
            report.simplification.simplified_pipeline[0],
            PipelineStep::ParseInput {
                format: special.to_owned(),
            }
        );
        assert_eq!(
            report.simplification.simplified_pipeline[1],
            PipelineStep::Transform {
                name: special.to_owned(),
                idempotent: true,
            }
        );
        assert_eq!(
            report.simplification.simplified_pipeline[2],
            PipelineStep::SerializeOutput {
                format: special.to_owned(),
            }
        );
    }

    #[test]
    fn incremental_session_memoizes_repeats_and_recomputes_on_edits() {
        let mut session = IncrementalTrsSession::new();
        assert_eq!(session.recomputation_count(), 0);
        assert!(matches!(
            session.analyze_current(),
            Err(EngineError::Query(_))
        ));
        assert_eq!(session.recomputation_count(), 0);

        let raw_v1 = r#"
```json
{
  // messy agent output repaired by SAP
  "id": "incremental-demo",
  "title": "Build deterministic parser",
  "raw_intent": "Parse CSV safely with zero unsafe code",
  "agency_level": "h2",
  "task": {
    "kind": "codegen",
    "target_language": "rs",
    "crate_kind": "lib",
    "entry_interface": "pub fn parse(src: &str) -> Result<Vec<String>, Error>",
  },
  "constraints": [
    { "kind": "zero_unsafe" },
    { "kind": "no_panic_in_lib" },
  ],
  "pipeline": [
    { "step": "validate_schema" },
    { "step": "validate_schema" },
  ],
  "acceptance": [
    { "predicate": "cargo_check_clean" },
  ],
}
```
"#
        .to_owned();

        session.set_raw_contract(raw_v1);

        let first = session
            .analyze_current()
            .expect("v1 should analyze cleanly");
        assert_eq!(session.recomputation_count(), 1);
        assert_ne!(first.sap_repairs, Vec::<String>::new());
        assert!(first.assumptions.can_proceed_automatically);
        assert!(!first.analysis.has_blocking_conflicts);
        assert_eq!(first.analysis.simplification.steps_eliminated, 1);

        // Repeat calls on unchanged input must hit Salsa's memo cache without re-running Egglog.
        let second = session.analyze_current().expect("cached v1 should succeed");
        let third = session.analyze_current().expect("cached v1 should succeed");
        assert_eq!(session.recomputation_count(), 1);
        assert_eq!(first, second);
        assert_eq!(second, third);

        // Semantic edit introduces a hard contradiction -> Egglog must re-run.
        let raw_v2 = r#"
{
  "id": "incremental-demo",
  "title": "Build deterministic parser",
  "raw_intent": "Parse CSV safely with zero unsafe code",
  "agency_level": "h2_confirm_high_risk",
  "task": {
    "kind": "codegen",
    "target_language": "rust",
    "crate_kind": "library",
    "entry_interface": "pub fn parse(src: &str) -> Result<Vec<String>, Error>"
  },
  "constraints": [
    { "kind": "zero_unsafe" },
    { "kind": "no_panic_in_lib" },
    { "kind": "no_heap_alloc" },
    { "kind": "dynamic_collections_required" }
  ],
  "pipeline": [
    { "step": "validate_schema" }
  ],
  "acceptance": [
    { "predicate": "cargo_check_clean" }
  ]
}
"#
        .to_owned();

        session.set_raw_contract(raw_v2);
        let updated = session.analyze_current().expect("v2 should analyze");
        assert_eq!(session.recomputation_count(), 2);
        assert!(updated.analysis.has_blocking_conflicts);
        assert_eq!(updated.analysis.conflicts.len(), 1);
        assert_eq!(
            updated.analysis.conflicts[0].code,
            "no-alloc-vs-dynamic-collections"
        );

        // Repeat call after edit hits cache again.
        let updated_cached = session.analyze_current().expect("cached v2 should succeed");
        assert_eq!(session.recomputation_count(), 2);
        assert_eq!(updated, updated_cached);
    }

    #[test]
    fn incremental_session_backdates_cosmetic_edits_without_rerunning_egglog() {
        let mut session = IncrementalTrsSession::new();
        let raw_clean = serde_json::to_string_pretty(&sample_contract(
            vec![
                HardConstraint::ZeroUnsafe,
                HardConstraint::NoPanicInLib,
                HardConstraint::NoHeapAlloc,
                HardConstraint::DynamicCollectionsRequired,
            ],
            vec![PipelineStep::ValidateSchema],
        ))
        .expect("contract serializes");

        session.set_raw_contract(raw_clean.clone());
        let initial = session.analyze_current().expect("initial analysis");
        assert_eq!(session.recomputation_count(), 1);
        assert_eq!(initial.sap_repairs, Vec::<String>::new());

        // Cosmetic JSONC comment edit yields the identical IntentContract -> Salsa backdating
        // avoids re-executing Egglog while updating SAP repair telemetry.
        let raw_cosmetic = raw_clean.replacen('{', "{\n  // cosmetic comment", 1);
        session.set_raw_contract(raw_cosmetic);
        let backdated = session
            .analyze_current()
            .expect("cosmetic edit should analyze via backdating");
        assert_eq!(session.recomputation_count(), 1);
        assert!(
            backdated
                .sap_repairs
                .iter()
                .any(|repair| repair.contains("comment"))
        );
        assert_eq!(backdated.analysis, initial.analysis);
    }

    #[test]
    fn incremental_session_surfaces_sap_parse_errors_without_running_egglog() {
        let mut session = IncrementalTrsSession::default();
        session.set_raw_contract("{ definitely not valid json".to_owned());

        let err = session
            .analyze_current()
            .expect_err("malformed contract must return SapParseFailed");
        assert!(matches!(
            err,
            EngineError::Ir(IrError::SapParseFailed { .. })
        ));
        assert_eq!(session.recomputation_count(), 0);
    }

    #[test]
    fn report_types_round_trip_via_serde_json() {
        let mut session = IncrementalTrsSession::new();
        let contract = sample_contract(
            vec![
                HardConstraint::ZeroUnsafe,
                HardConstraint::NoPanicInLib,
                HardConstraint::ZeroCopyBorrowing,
                HardConstraint::SharedMutableAcrossThreads,
            ],
            vec![
                PipelineStep::NormalizeData,
                PipelineStep::NormalizeData,
                PipelineStep::VerifyContract,
            ],
        );
        let raw = serde_json::to_string(&contract).expect("contract serializes");
        session.set_raw_contract(raw);

        let result = session.analyze_current().expect("analysis succeeds");
        let encoded = serde_json::to_string(&result).expect("SessionAnalysis serializes");
        let decoded: SessionAnalysis =
            serde_json::from_str(&encoded).expect("SessionAnalysis deserializes");
        assert_eq!(decoded, result);
    }

    #[test]
    fn analysis_report_equality_ignores_non_deterministic_elapsed_us() {
        let contract = sample_contract(
            vec![HardConstraint::ZeroUnsafe, HardConstraint::NoPanicInLib],
            vec![
                PipelineStep::ValidateSchema,
                PipelineStep::ValidateSchema,
                PipelineStep::VerifyContract,
            ],
        );

        let mut report_a = analyze_contract(&contract).expect("first analysis should succeed");
        let mut report_b = report_a.clone();
        report_a.elapsed_us = 12;
        report_b.elapsed_us = 999_999;

        assert_eq!(report_a, report_b);

        // Changing any semantic field must make the reports unequal.
        let mut different = report_a.clone();
        different.has_blocking_conflicts = true;
        assert_ne!(report_a, different);
    }

    #[test]
    fn crlf_strings_round_trip_losslessly_through_egglog() {
        let crlf_payload = "row1\r\nrow2\r\n\"quoted\"\\slash\t\r";
        let contract = sample_contract(
            vec![HardConstraint::Custom {
                key: "crlf\r\nkey".to_owned(),
                value: crlf_payload.to_owned(),
            }],
            vec![
                PipelineStep::ParseInput {
                    format: crlf_payload.to_owned(),
                },
                PipelineStep::Transform {
                    name: crlf_payload.to_owned(),
                    idempotent: true,
                },
                PipelineStep::Transform {
                    name: crlf_payload.to_owned(),
                    idempotent: true,
                },
                PipelineStep::SerializeOutput {
                    format: crlf_payload.to_owned(),
                },
            ],
        );

        let report = analyze_contract(&contract).expect("CRLF strings should round-trip cleanly");
        assert_eq!(report.simplification.original_steps, 4);
        assert_eq!(report.simplification.simplified_steps, 3);
        assert_eq!(report.simplification.steps_eliminated, 1);
        assert_eq!(
            report.simplification.simplified_pipeline,
            vec![
                PipelineStep::ParseInput {
                    format: crlf_payload.to_owned(),
                },
                PipelineStep::Transform {
                    name: crlf_payload.to_owned(),
                    idempotent: true,
                },
                PipelineStep::SerializeOutput {
                    format: crlf_payload.to_owned(),
                },
            ]
        );
    }
}

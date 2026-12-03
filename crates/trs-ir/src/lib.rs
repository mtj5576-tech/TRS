pub mod assumptions;
pub mod error;
pub mod experience;
pub mod sap;
pub mod types;
pub mod wit;

pub use assumptions::{AssumptionsReport, ClarificationQuestion, check_assumptions};
pub use error::IrError;
pub use experience::{ExperienceRecord, append_experience, load_experiences};
pub use sap::{SapParseReport, parse_contract_sap};
pub use types::{
    AcceptancePredicate, AssumptionImpact, AssumptionStatus, ContractId, CrateKind,
    ExplicitAssumption, HardConstraint, HumanAgencyLevel, IntentContract, NonEmptyText,
    PipelineStep, SoftwareTaskKind, SourceLanguage, TargetLanguage, TargetRuntime,
};
pub use wit::export_wit_contract;

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn sap_repairs_markdown_comments_trailing_commas_and_aliases() {
        let messy = r#"
Here is the TRS intent contract you asked for:
```json
{
  // comment from an agent
  "id": "refactor-csv-parser",
  "title": "Rewrite Python CSV parser in safe Rust",
  "raw_intent": "Port legacy CSV parser to fast safe Rust without panics",
  "agency_level": "h2",
  "task": {
    "kind": "refactor",
    "source_language": "py",
    "target_language": "rs",
    "preserve_behavior": true,
    "target_modules": ["parser", "reader"],
  },
  "constraints": [
    { "kind": "zero_unsafe" },
    { "kind": "no_panic_in_lib" },
  ],
  "acceptance": [
    { "predicate": "cargo_check_clean" },
  ],
}
```
Hope this helps!
"#;
        let report = parse_contract_sap(messy).expect("SAP should recover valid TRS-IR");
        assert_eq!(report.contract.id.as_str(), "refactor-csv-parser");
        assert_eq!(
            report.contract.agency_level,
            HumanAgencyLevel::H2ConfirmHighRisk
        );
        assert!(matches!(
            report.contract.task,
            SoftwareTaskKind::Refactor {
                source_language: SourceLanguage::Python,
                target_language: TargetLanguage::Rust,
                ..
            }
        ));
        assert!(report.repairs_applied.len() >= 4);
    }

    #[test]
    fn assumptions_check_blocks_missing_verifier_and_abi_compat() {
        let contract = IntentContract {
            id: ContractId::parse("port-c-zlib").expect("valid id"),
            title: NonEmptyText::parse("title", "Port C compressor").expect("valid title"),
            raw_intent: NonEmptyText::parse("raw_intent", "Make it fast in Rust")
                .expect("valid intent"),
            agency_level: HumanAgencyLevel::H2ConfirmHighRisk,
            task: SoftwareTaskKind::Refactor {
                source_language: SourceLanguage::C,
                target_language: TargetLanguage::Rust,
                preserve_behavior: true,
                target_modules: vec!["inflate".to_owned()],
            },
            constraints: vec![],
            pipeline: vec![],
            assumptions: vec![],
            acceptance: vec![],
        };

        let report = check_assumptions(&contract);
        assert!(!report.can_proceed_automatically);
        assert!(
            report
                .blocking_questions
                .iter()
                .any(|q| q.assumption_id == "gap-missing-verifier")
        );
        assert!(
            report
                .blocking_questions
                .iter()
                .any(|q| q.assumption_id == "gap-unsafe-policy")
        );
        assert!(
            report
                .blocking_questions
                .iter()
                .any(|q| q.assumption_id == "gap-abi-compat")
        );
    }

    #[test]
    fn wit_export_generates_valid_package_and_world() {
        let contract = IntentContract {
            id: ContractId::parse("fast_hash").expect("valid id"),
            title: NonEmptyText::parse("title", "Hash Kernel").expect("valid"),
            raw_intent: NonEmptyText::parse("raw_intent", "Compute deterministic hash")
                .expect("valid"),
            agency_level: HumanAgencyLevel::H1FullAuto,
            task: SoftwareTaskKind::AlgorithmSynthesis {
                input_signature: "list<s64>".to_owned(),
                output_signature: "s64".to_owned(),
                target_runtime: TargetRuntime::WasmtimeSandbox { fuel_limit: 50_000 },
            },
            constraints: vec![HardConstraint::ZeroUnsafe],
            pipeline: vec![],
            assumptions: vec![],
            acceptance: vec![AcceptancePredicate::CargoCheckClean],
        };

        let wit = export_wit_contract(&contract);
        assert!(wit.contains("package trs:fast-hash@0.1.0;"));
        assert!(wit.contains("world fast-hash-sandbox"));
    }

    proptest! {
        #[test]
        fn contract_id_rejects_blank_and_leading_digits(s in "[0-9][^a-zA-Z]{0,10}") {
            prop_assert!(ContractId::parse(&s).is_err());
        }

        #[test]
        fn contract_id_accepts_valid_slug(s in "[a-zA-Z][a-zA-Z0-9_-]{0,30}") {
            let parsed = ContractId::parse(&s);
            prop_assert!(parsed.is_ok());
        }
    }
}

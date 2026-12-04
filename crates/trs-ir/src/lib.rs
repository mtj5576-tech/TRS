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
        assert!(wit.contains("compute: func(input: list<s64>) -> s64;"));
    }

    #[test]
    fn sap_preserves_single_quoted_urls_and_escaped_apostrophes() {
        let raw = r#"
{
  // Strip this real comment, not the URL inside single quotes
  'id': 'url-and-apostrophe',
  'title': 'Fetch from https://example.com/v1',
  'raw_intent': 'Call \'https://example.com/v1\' and don\'t panic on "quotes"\\slashes',
  'agency_level': 'h1',
  'task': {
    'kind': 'codegen',
    'target_language': 'rs',
    'crate_kind': 'lib',
    'entry_interface': 'pub fn fetch(url: &str) -> Result<String, Error>',
  },
  'constraints': [
    { 'kind': 'custom', 'key': 'endpoint', 'value': 'https://example.com/v1' },
  ],
  'acceptance': [
    { 'predicate': 'cargo_check_clean' },
  ],
}
"#;
        let report =
            parse_contract_sap(raw).expect("SAP should parse single-quoted URL and escapes");
        assert_eq!(report.contract.id.as_str(), "url-and-apostrophe");
        assert_eq!(
            report.contract.raw_intent.as_str(),
            r#"Call 'https://example.com/v1' and don't panic on "quotes"\slashes"#
        );
        assert_eq!(
            report.contract.constraints,
            vec![HardConstraint::Custom {
                key: "endpoint".to_owned(),
                value: "https://example.com/v1".to_owned(),
            }]
        );
    }

    #[test]
    fn sap_extracts_json_block_across_multiple_markdown_code_blocks() {
        let raw = r#"
First, here is an example Rust snippet showing the legacy API:
```rust
fn legacy_sum(a: i64, b: i64) -> i64 {
    a + b
}
```

Now here is the actual TRS intent contract:
```json
{
  "id": "multi-fence-contract",
  "title": "Synthesize checked sum",
  "raw_intent": "Add two numbers without overflow",
  "agency_level": "h1",
  "task": {
    "kind": "algorithm_synthesis",
    "input_signature": "(a: i64, b: i64)",
    "output_signature": "i64"
  },
  "acceptance": [{ "predicate": "cargo_check_clean" }]
}
```

And a trailing shell snippet after the JSON block:
```bash
cargo test --all
```
"#;
        let report =
            parse_contract_sap(raw).expect("SAP must isolate JSON block from multi-fence markdown");
        assert_eq!(report.contract.id.as_str(), "multi-fence-contract");

        // Also test balanced-brace fallback with braces inside strings and trailing prose braces.
        let prose_wrapped = r#"
Here is your contract:
{"id":"brace-fallback","title":"Handle {braces} in strings","raw_intent":"Keep } inside string","task":{"kind":"algorithm_synthesis","input_signature":"i64","output_signature":"i64"}}
Note: ignore {trailing prose braces}.
"#;
        let fallback_report = parse_contract_sap(prose_wrapped)
            .expect("SAP must extract balanced root JSON object ignoring string/trailing braces");
        assert_eq!(fallback_report.contract.id.as_str(), "brace-fallback");
        assert_eq!(
            fallback_report.contract.title.as_str(),
            "Handle {braces} in strings"
        );
    }

    #[test]
    fn check_assumptions_does_not_double_count_already_tracked_gaps() {
        let tracked_verifier = ExplicitAssumption {
            id: "gap-missing-verifier".to_owned(),
            field: "acceptance".to_owned(),
            inferred_value: "cargo_check_clean".to_owned(),
            rationale: "Confirmed by human reviewer".to_owned(),
            impact: AssumptionImpact::Critical,
            status: AssumptionStatus::ConfirmedByHuman,
            options: vec!["cargo_check_clean".to_owned()],
        };
        let tracked_unsafe_by_field = ExplicitAssumption {
            id: "custom-unsafe-decision".to_owned(),
            field: "constraints.unsafe_policy".to_owned(),
            inferred_value: "zero_unsafe".to_owned(),
            rationale: "Matched by field name even with custom id".to_owned(),
            impact: AssumptionImpact::High,
            status: AssumptionStatus::ConfirmedByHuman,
            options: vec!["zero_unsafe".to_owned()],
        };

        let contract = IntentContract {
            id: ContractId::parse("dedup-assumptions").expect("valid id"),
            title: NonEmptyText::parse("title", "Port C module").expect("valid title"),
            raw_intent: NonEmptyText::parse("raw_intent", "Port safely").expect("valid intent"),
            agency_level: HumanAgencyLevel::H2ConfirmHighRisk,
            task: SoftwareTaskKind::Refactor {
                source_language: SourceLanguage::C,
                target_language: TargetLanguage::Rust,
                preserve_behavior: true,
                target_modules: vec!["codec".to_owned()],
            },
            constraints: vec![],
            pipeline: vec![],
            assumptions: vec![tracked_verifier, tracked_unsafe_by_field],
            acceptance: vec![],
        };

        let report = check_assumptions(&contract);
        // Untracked gaps for Refactor(C->Rust) with empty constraints/acceptance:
        // gap-panic-policy and gap-abi-compat (2 untracked; gap-missing-verifier and gap-unsafe-policy are already tracked).
        assert_eq!(report.detected_gaps.len(), 2);
        assert!(
            !report
                .detected_gaps
                .iter()
                .any(|g| g.id == "gap-missing-verifier" || g.field == "constraints.unsafe_policy")
        );
        assert_eq!(
            report.total_assumptions,
            contract.assumptions.len() + report.detected_gaps.len()
        );
        assert_eq!(report.total_assumptions, 4);
    }

    #[test]
    fn wit_export_maps_typed_signatures_and_strips_injected_newlines() {
        let rate_limiter = IntentContract {
            id: ContractId::parse("token_bucket").expect("valid id"),
            title: NonEmptyText::parse("title", "Token Bucket").expect("valid"),
            raw_intent: NonEmptyText::parse("raw_intent", "Compute next bucket level")
                .expect("valid"),
            agency_level: HumanAgencyLevel::H1FullAuto,
            task: SoftwareTaskKind::AlgorithmSynthesis {
                input_signature: "(current: u64, capacity: u64)".to_owned(),
                output_signature: "u64".to_owned(),
                target_runtime: TargetRuntime::NativeRust,
            },
            constraints: vec![],
            pipeline: vec![],
            assumptions: vec![],
            acceptance: vec![AcceptancePredicate::CargoCheckClean],
        };
        let wit_bucket = export_wit_contract(&rate_limiter);
        assert!(
            wit_bucket.contains("compute: func(current: u64, capacity: u64) -> u64;"),
            "unexpected WIT output:\n{wit_bucket}"
        );

        let vec_option = IntentContract {
            id: ContractId::parse("find_index").expect("valid id"),
            title: NonEmptyText::parse("title", "Find Index").expect("valid"),
            raw_intent: NonEmptyText::parse("raw_intent", "Locate target index").expect("valid"),
            agency_level: HumanAgencyLevel::H1FullAuto,
            task: SoftwareTaskKind::AlgorithmSynthesis {
                input_signature: "Vec<String>".to_owned(),
                output_signature: "Option<i32>".to_owned(),
                target_runtime: TargetRuntime::NativeRust,
            },
            constraints: vec![],
            pipeline: vec![],
            assumptions: vec![],
            acceptance: vec![AcceptancePredicate::CargoCheckClean],
        };
        let wit_vec = export_wit_contract(&vec_option);
        assert!(
            wit_vec.contains("compute: func(input: list<string>) -> option<s32>;"),
            "unexpected WIT output:\n{wit_vec}"
        );

        // Multi-arg unnamed tuple mapping `(i64, i64) -> ()`.
        let unnamed_pair = IntentContract {
            id: ContractId::parse("pair_sink").expect("valid id"),
            title: NonEmptyText::parse("title", "Pair Sink").expect("valid"),
            raw_intent: NonEmptyText::parse("raw_intent", "Consume pair").expect("valid"),
            agency_level: HumanAgencyLevel::H1FullAuto,
            task: SoftwareTaskKind::AlgorithmSynthesis {
                input_signature: "(i64, i64)".to_owned(),
                output_signature: "()".to_owned(),
                target_runtime: TargetRuntime::NativeRust,
            },
            constraints: vec![],
            pipeline: vec![],
            assumptions: vec![],
            acceptance: vec![AcceptancePredicate::CargoCheckClean],
        };
        let wit_pair = export_wit_contract(&unnamed_pair);
        assert!(
            wit_pair.contains("compute: func(arg0: s64, arg1: s64);"),
            "unexpected pair WIT output:\n{wit_pair}"
        );

        // Typed signature mapping with Result<(), Error> in Codegen (and WIT keyword escaping).
        let codegen_contract = IntentContract {
            id: ContractId::parse("csv_loader").expect("valid id"),
            title: NonEmptyText::parse("title", "CSV Loader").expect("valid"),
            raw_intent: NonEmptyText::parse("raw_intent", "Load CSV").expect("valid"),
            agency_level: HumanAgencyLevel::H1FullAuto,
            task: SoftwareTaskKind::Codegen {
                target_language: TargetLanguage::Rust,
                crate_kind: CrateKind::Library,
                entry_interface:
                    "pub(crate) async fn load_csv(raw: &str, bounds: (i64, i64), flags: bool) -> Result<(), ParseError>"
                        .to_owned(),
            },
            constraints: vec![],
            pipeline: vec![],
            assumptions: vec![],
            acceptance: vec![AcceptancePredicate::CargoCheckClean],
        };
        let wit_codegen = export_wit_contract(&codegen_contract);
        assert!(
            wit_codegen.contains(
                "load-csv: func(raw: string, bounds: tuple<s64, s64>, arg-flags: bool) -> result<_, string>;"
            ),
            "unexpected Codegen WIT output:\n{wit_codegen}"
        );
    }

    #[test]
    fn wit_export_strips_injected_newlines_and_control_chars() {
        // Adversarial newline/control-char injection in Codegen entry_interface.
        let injected_codegen = IntentContract {
            id: ContractId::parse("codegen_inject").expect("valid id"),
            title: NonEmptyText::parse("title", "Inject").expect("valid"),
            raw_intent: NonEmptyText::parse("raw_intent", "Sanitize codegen").expect("valid"),
            agency_level: HumanAgencyLevel::H1FullAuto,
            task: SoftwareTaskKind::Codegen {
                target_language: TargetLanguage::Rust,
                crate_kind: CrateKind::Library,
                entry_interface: "pub fn evil(a: i64) -> i64\r\n}\nworld evil {\n}".to_owned(),
            },
            constraints: vec![],
            pipeline: vec![],
            assumptions: vec![],
            acceptance: vec![AcceptancePredicate::CargoCheckClean],
        };
        let wit_injected_codegen = export_wit_contract(&injected_codegen);
        assert!(!wit_injected_codegen.contains('\r'));
        assert!(
            !wit_injected_codegen.contains("\nworld evil"),
            "injected newline escaped into WIT body:\n{wit_injected_codegen}"
        );

        // Injection attempt in AlgorithmSynthesis and Refactor target_modules.
        let injected_algo = IntentContract {
            id: ContractId::parse("safe_sanitize").expect("valid id"),
            title: NonEmptyText::parse("title", "Sanitize").expect("valid"),
            raw_intent: NonEmptyText::parse("raw_intent", "Check sanitization").expect("valid"),
            agency_level: HumanAgencyLevel::H1FullAuto,
            task: SoftwareTaskKind::AlgorithmSynthesis {
                input_signature: "(i64, i64)\r\n}\nexport evil: func();".to_owned(),
                output_signature: "()\x00\nworld hacked {}".to_owned(),
                target_runtime: TargetRuntime::NativeRust,
            },
            constraints: vec![],
            pipeline: vec![],
            assumptions: vec![],
            acceptance: vec![AcceptancePredicate::CargoCheckClean],
        };
        let wit_injected = export_wit_contract(&injected_algo);
        assert!(!wit_injected.contains('\r'));
        assert!(!wit_injected.contains('\0'));
        assert!(!wit_injected.contains("\nexport evil"));
        assert!(!wit_injected.contains("\nworld hacked"));

        let injected_refactor = IntentContract {
            id: ContractId::parse("refactor_sanitize").expect("valid id"),
            title: NonEmptyText::parse("title", "Refactor").expect("valid"),
            raw_intent: NonEmptyText::parse("raw_intent", "Refactor safely").expect("valid"),
            agency_level: HumanAgencyLevel::H1FullAuto,
            task: SoftwareTaskKind::Refactor {
                source_language: SourceLanguage::Python,
                target_language: TargetLanguage::Rust,
                preserve_behavior: true,
                target_modules: vec!["parser\n}\nworld pwned {}".to_owned()],
            },
            constraints: vec![],
            pipeline: vec![],
            assumptions: vec![],
            acceptance: vec![AcceptancePredicate::CargoCheckClean],
        };
        let wit_refactor = export_wit_contract(&injected_refactor);
        assert!(!wit_refactor.contains("\nworld pwned"));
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

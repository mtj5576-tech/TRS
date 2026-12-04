//! L0 token-level grammar compiler powered by `llguidance` for TRS intent contracts.

pub mod compiler;
pub mod error;

pub use compiler::{
    CompiledGrammarArtifact, GrammarCheckResult, GrammarFormat, compile_contract_lark_grammar,
    compile_intent_schema_grammar, validate_json_with_intent_schema, validate_text_with_lark,
};
pub use error::GrammarError;

#[cfg(test)]
mod tests {
    use trs_ir::{
        AcceptancePredicate, ContractId, CrateKind, HardConstraint, HumanAgencyLevel,
        IntentContract, NonEmptyText, PipelineStep, SoftwareTaskKind, SourceLanguage,
        TargetLanguage, TargetRuntime,
    };

    use super::*;

    fn sample_rust_contract() -> IntentContract {
        IntentContract {
            id: ContractId::parse("refactor-csv-parser").expect("valid contract id"),
            title: NonEmptyText::parse("title", "Port CSV parser to safe Rust")
                .expect("valid title"),
            raw_intent: NonEmptyText::parse(
                "raw_intent",
                "Rewrite legacy Python CSV parser in safe, panic-free Rust",
            )
            .expect("valid raw_intent"),
            agency_level: HumanAgencyLevel::H2ConfirmHighRisk,
            task: SoftwareTaskKind::Refactor {
                source_language: SourceLanguage::Python,
                target_language: TargetLanguage::Rust,
                preserve_behavior: true,
                target_modules: vec!["parser".to_owned(), "reader".to_owned()],
            },
            constraints: vec![HardConstraint::ZeroUnsafe, HardConstraint::NoPanicInLib],
            pipeline: vec![
                PipelineStep::ParseInput {
                    format: "csv".to_owned(),
                },
                PipelineStep::ValidateSchema,
                PipelineStep::VerifyContract,
            ],
            assumptions: vec![],
            acceptance: vec![
                AcceptancePredicate::CargoCheckClean,
                AcceptancePredicate::UnitTestsPass { min_tests: 4 },
            ],
        }
    }

    fn sample_wasm_contract() -> IntentContract {
        IntentContract {
            id: ContractId::parse("fast_hash").expect("valid contract id"),
            title: NonEmptyText::parse("title", "Deterministic Hash Kernel").expect("valid title"),
            raw_intent: NonEmptyText::parse(
                "raw_intent",
                "Synthesize deterministic Wasm hash kernel",
            )
            .expect("valid raw_intent"),
            agency_level: HumanAgencyLevel::H1FullAuto,
            task: SoftwareTaskKind::AlgorithmSynthesis {
                input_signature: "list<s64>".to_owned(),
                output_signature: "s64".to_owned(),
                target_runtime: TargetRuntime::WasmtimeSandbox { fuel_limit: 50_000 },
            },
            constraints: vec![HardConstraint::DeterministicOutput],
            pipeline: vec![],
            assumptions: vec![],
            acceptance: vec![AcceptancePredicate::WasmExecEquals {
                export_fn: "hash".to_owned(),
                args: vec![1, 2, 3],
                expected: 6,
                fuel_limit: 50_000,
            }],
        }
    }

    #[test]
    fn compile_intent_schema_grammar_succeeds_via_llguidance() {
        let artifact = compile_intent_schema_grammar()
            .expect("IntentContract JSON Schema must compile through llguidance");

        assert_eq!(artifact.format, GrammarFormat::JsonSchema);
        assert!(artifact.llguidance_validated);
        assert!(artifact.compile_time_us > 0);
        assert_eq!(artifact.bytes_len, artifact.grammar_source.len());
        assert!(artifact.bytes_len > 256);
        assert!(artifact.grammar_source.contains("IntentContract"));
        assert!(artifact.grammar_source.contains("x-guidance"));
        // Verify serde round-trip on the public output struct.
        let encoded = serde_json::to_string(&artifact).expect("serialize artifact");
        let decoded: CompiledGrammarArtifact =
            serde_json::from_str(&encoded).expect("deserialize artifact");
        assert_eq!(decoded, artifact);
    }

    #[test]
    fn compile_contract_lark_grammar_generates_and_validates_contract_grammar() {
        let contract = sample_rust_contract();
        let artifact = compile_contract_lark_grammar(&contract)
            .expect("contract-tailored Lark grammar must compile through llguidance");

        assert_eq!(artifact.format, GrammarFormat::TrsContractLark);
        assert!(artifact.llguidance_validated);
        assert_eq!(artifact.bytes_len, artifact.grammar_source.len());
        assert!(
            artifact
                .grammar_source
                .contains(r#"CONTRACT_ID: "refactor-csv-parser""#)
        );
        assert!(artifact.grammar_source.contains(r#"TARGET_LANG: "rust""#));
        assert!(artifact.grammar_source.contains(r#""zero_unsafe""#));
        assert!(artifact.grammar_source.contains(r#""no_panic_in_lib""#));
        assert!(artifact.grammar_source.contains("FORBID_UNSAFE"));
        assert!(artifact.grammar_source.contains("FORBID_PANIC"));
    }

    #[test]
    fn validate_text_with_lark_accepts_valid_and_rejects_invalid_deliverables() {
        let contract = sample_rust_contract();
        let artifact =
            compile_contract_lark_grammar(&contract).expect("compile contract Lark grammar");

        let valid_payload = concat!(
            "@trs_deliverable\n",
            "contract: refactor-csv-parser\n",
            "task_kind: refactor\n",
            "target_language: rust\n",
            "constraints: [zero_unsafe, no_panic_in_lib]\n",
            "signature: pub fn parse_csv(input: &str) -> Result<Vec<Vec<String>>, ParseError>\n",
            "````rust\n",
            "#![forbid(unsafe_code)]\n",
            "pub fn parse_csv(input: &str) -> Result<Vec<Vec<String>>, ParseError> {\n",
            "    Ok(input.lines().map(|l| l.split(',').map(str::to_owned).collect()).collect())\n",
            "}\n",
            "````\n",
            "@end_trs_deliverable\n",
        );

        let accepted = validate_text_with_lark(&artifact.grammar_source, valid_payload)
            .expect("llguidance validation should run cleanly");
        assert!(
            accepted.accepted,
            "expected valid deliverable to be accepted, diagnostic: {:?}",
            accepted.diagnostic
        );
        assert_eq!(accepted.stopped_at_byte, None);
        assert_eq!(accepted.diagnostic, None);

        // Wrong contract ID should fail right at the diverging byte.
        let wrong_id_payload = valid_payload.replace("refactor-csv-parser", "wrong-contract-id");
        let rejected_id = validate_text_with_lark(&artifact.grammar_source, &wrong_id_payload)
            .expect("llguidance validation should run cleanly");
        assert!(!rejected_id.accepted);
        let expected_offset = wrong_id_payload
            .find("wrong-contract-id")
            .expect("offset of wrong id");
        assert_eq!(rejected_id.stopped_at_byte, Some(expected_offset));
        assert!(rejected_id.diagnostic.is_some());

        // Violating the L0 ZeroUnsafe constraint inside the code block must be rejected.
        let unsafe_payload = concat!(
            "@trs_deliverable\n",
            "contract: refactor-csv-parser\n",
            "task_kind: refactor\n",
            "target_language: rust\n",
            "constraints: [zero_unsafe]\n",
            "signature: pub fn parse_csv(input: &str) -> usize\n",
            "````rust\n",
            "pub fn parse_csv(input: &str) -> usize {\n",
            "    unsafe { input.len() }\n",
            "}\n",
            "````\n",
            "@end_trs_deliverable\n",
        );
        let rejected_unsafe = validate_text_with_lark(&artifact.grammar_source, unsafe_payload)
            .expect("llguidance validation should run cleanly");
        assert!(!rejected_unsafe.accepted);
        assert!(rejected_unsafe.stopped_at_byte.is_some());

        // Violating NoPanicInLib with .unwrap() must be rejected at L0.
        let panic_payload = concat!(
            "@trs_deliverable\n",
            "contract: refactor-csv-parser\n",
            "task_kind: refactor\n",
            "target_language: rust\n",
            "constraints: [no_panic_in_lib]\n",
            "signature: pub fn parse_csv(input: &str) -> usize\n",
            "````rust\n",
            "pub fn parse_csv(input: &str) -> usize {\n",
            "    input.lines().next().unwrap().len()\n",
            "}\n",
            "````\n",
            "@end_trs_deliverable\n",
        );
        let rejected_panic = validate_text_with_lark(&artifact.grammar_source, panic_payload)
            .expect("llguidance validation should run cleanly");
        assert!(!rejected_panic.accepted);
        assert!(rejected_panic.stopped_at_byte.is_some());

        // Truncated (incomplete) payload must be rejected at EOF.
        let truncated = "@trs_deliverable\ncontract: refactor-csv-parser\n";
        let rejected_eof = validate_text_with_lark(&artifact.grammar_source, truncated)
            .expect("llguidance validation should run cleanly");
        assert!(!rejected_eof.accepted);
        assert_eq!(rejected_eof.stopped_at_byte, Some(truncated.len()));
        assert!(
            rejected_eof
                .diagnostic
                .as_deref()
                .is_some_and(|d| d.contains("unexpected end of input"))
        );
    }

    #[test]
    fn compile_and_validate_wasm_and_empty_constraint_contracts() {
        let wasm_contract = sample_wasm_contract();
        let wasm_artifact =
            compile_contract_lark_grammar(&wasm_contract).expect("compile wasm Lark grammar");
        assert!(
            wasm_artifact
                .grammar_source
                .contains(r#"FENCE_LANG: "wat""#)
        );

        let wasm_payload = concat!(
            "@trs_deliverable\n",
            "contract: fast_hash\n",
            "task_kind: algorithm_synthesis\n",
            "target_language: wasm_wat\n",
            "constraints: [deterministic_output]\n",
            "signature: (export \"hash\" (func $hash (param i64) (result i64)))\n",
            "````wat\n",
            "(module (func $hash (export \"hash\") (param i64) (result i64) local.get 0))\n",
            "````\n",
            "@end_trs_deliverable",
        );
        let res = validate_text_with_lark(&wasm_artifact.grammar_source, wasm_payload)
            .expect("validate wasm payload");
        assert!(
            res.accepted,
            "expected valid WAT deliverable to be accepted, diagnostic: {:?}",
            res.diagnostic
        );

        let empty_constraints_contract = IntentContract {
            id: ContractId::parse("minimal-codegen").expect("valid id"),
            title: NonEmptyText::parse("title", "Minimal crate").expect("valid"),
            raw_intent: NonEmptyText::parse("raw_intent", "Create minimal library").expect("valid"),
            agency_level: HumanAgencyLevel::H1FullAuto,
            task: SoftwareTaskKind::Codegen {
                target_language: TargetLanguage::Rust,
                crate_kind: CrateKind::Library,
                entry_interface: "pub fn run()".to_owned(),
            },
            constraints: vec![],
            pipeline: vec![],
            assumptions: vec![],
            acceptance: vec![AcceptancePredicate::CargoCheckClean],
        };
        let min_artifact = compile_contract_lark_grammar(&empty_constraints_contract)
            .expect("compile minimal Lark grammar");
        let min_payload = concat!(
            "@trs_deliverable\n",
            "contract: minimal-codegen\n",
            "task_kind: codegen\n",
            "target_language: rust\n",
            "constraints: []\n",
            "signature: pub fn run() -> bool\n",
            "````rust\n",
            "pub fn run() -> bool { true }\n",
            "````\n",
            "@end_trs_deliverable\n",
        );
        let min_res = validate_text_with_lark(&min_artifact.grammar_source, min_payload)
            .expect("validate minimal payload");
        assert!(
            min_res.accepted,
            "expected minimal deliverable to be accepted, diagnostic: {:?}",
            min_res.diagnostic
        );
    }

    #[test]
    fn validate_text_with_lark_errors_on_invalid_grammar() {
        let err = validate_text_with_lark("not_start: \"abc\"", "abc")
            .expect_err("grammar missing start rule must fail to compile");
        assert!(matches!(err, GrammarError::GrammarCompile { .. }));
    }

    #[test]
    fn validate_json_with_intent_schema_accepts_valid_and_rejects_malformed_json() {
        let contract = sample_rust_contract();
        let compact_json = serde_json::to_string(&contract).expect("serialize compact JSON");
        let pretty_json = serde_json::to_string_pretty(&contract).expect("serialize pretty JSON");

        let compact_res = validate_json_with_intent_schema(&compact_json)
            .expect("validate compact IntentContract JSON");
        assert!(
            compact_res.accepted,
            "compact IntentContract JSON should be accepted, diagnostic: {:?}",
            compact_res.diagnostic
        );
        assert_eq!(compact_res.stopped_at_byte, None);

        let pretty_res = validate_json_with_intent_schema(&pretty_json)
            .expect("validate pretty IntentContract JSON");
        assert!(
            pretty_res.accepted,
            "pretty IntentContract JSON should be accepted, diagnostic: {:?}",
            pretty_res.diagnostic
        );
        assert_eq!(pretty_res.stopped_at_byte, None);

        // Malformed JSON syntax must be rejected with exact byte offset.
        let malformed_json = r#"{"id": "refactor-csv-parser", "title": broken}"#;
        let malformed_res = validate_json_with_intent_schema(malformed_json)
            .expect("llguidance validation should succeed on malformed candidate");
        assert!(!malformed_res.accepted);
        assert!(malformed_res.stopped_at_byte.is_some());
        assert!(malformed_res.diagnostic.is_some());

        // Structurally valid JSON that violates IntentContract schema (missing required fields /
        // invalid field type) must also be rejected.
        let wrong_schema_json = r#"{"id": 42, "title": "bad"}"#;
        let wrong_schema_res = validate_json_with_intent_schema(wrong_schema_json)
            .expect("llguidance validation should run on schema-violating JSON");
        assert!(!wrong_schema_res.accepted);
        assert!(wrong_schema_res.stopped_at_byte.is_some());
        assert!(wrong_schema_res.diagnostic.is_some());

        // Verify serde round-trip on GrammarCheckResult.
        let encoded = serde_json::to_string(&malformed_res).expect("serialize check result");
        let decoded: GrammarCheckResult =
            serde_json::from_str(&encoded).expect("deserialize check result");
        assert_eq!(decoded, malformed_res);

        // Wasm contract JSON and trailing-garbage / truncated JSON edge cases.
        let wasm_json = serde_json::to_string(&sample_wasm_contract()).expect("serialize wasm");
        let wasm_ok = validate_json_with_intent_schema(&wasm_json)
            .expect("validate wasm IntentContract JSON");
        assert!(
            wasm_ok.accepted,
            "wasm IntentContract JSON should be accepted, diagnostic: {:?}",
            wasm_ok.diagnostic
        );

        let with_trailing = format!("{compact_json} trailing");
        let trailing_res = validate_json_with_intent_schema(&with_trailing)
            .expect("validate JSON with trailing garbage");
        assert!(!trailing_res.accepted);
        assert_eq!(trailing_res.stopped_at_byte, Some(compact_json.len()));

        let truncated_json = &compact_json[..compact_json.len() / 2];
        let truncated_res =
            validate_json_with_intent_schema(truncated_json).expect("validate truncated JSON");
        assert!(!truncated_res.accepted);
        assert_eq!(truncated_res.stopped_at_byte, Some(truncated_json.len()));
    }

    #[test]
    fn lark_handles_unicode_custom_constraints_and_wasm_component() {
        let contract = IntentContract {
            id: ContractId::parse("wit-component-1").expect("valid id"),
            title: NonEmptyText::parse("title", "Component Export").expect("valid"),
            raw_intent: NonEmptyText::parse("raw_intent", "Build Wasm Component").expect("valid"),
            agency_level: HumanAgencyLevel::H3EqualPartner,
            task: SoftwareTaskKind::Codegen {
                target_language: TargetLanguage::WasmComponent,
                crate_kind: CrateKind::WasmSandbox,
                entry_interface: "world sandbox".to_owned(),
            },
            constraints: vec![
                HardConstraint::DeterministicOutput,
                HardConstraint::DeterministicOutput,
                HardConstraint::Custom {
                    key: r#"tier"1"#.to_owned(),
                    value: "strict".to_owned(),
                },
            ],
            pipeline: vec![],
            assumptions: vec![],
            acceptance: vec![AcceptancePredicate::CargoCheckClean],
        };

        let artifact =
            compile_contract_lark_grammar(&contract).expect("compile component Lark grammar");
        assert!(artifact.grammar_source.contains(r#"FENCE_LANG: "wit""#));
        assert!(artifact.grammar_source.contains(r#"custom:tier\"1"#));

        let payload = concat!(
            "@trs_deliverable\n",
            "contract: wit-component-1\n",
            "task_kind: codegen\n",
            "target_language: wasm_component\n",
            "constraints: [deterministic_output, custom:tier\"1]\n",
            "signature: world sandbox-world\n",
            "````wit\n",
            "// 中文注释与多字节UTF-8验证\n",
            "world sandbox-world { export run: func() -> s64; }\n",
            "````\n",
            "@end_trs_deliverable\n",
        );
        let ok = validate_text_with_lark(&artifact.grammar_source, payload)
            .expect("validate UTF-8 component payload");
        assert!(
            ok.accepted,
            "expected valid UTF-8 component deliverable to be accepted, diagnostic: {:?}",
            ok.diagnostic
        );

        let bad_utf8_prefix = "@trs_deliverable\ncontract: 错误ID\n";
        let bad = validate_text_with_lark(&artifact.grammar_source, bad_utf8_prefix)
            .expect("validate invalid UTF-8 rejection safely");
        assert!(!bad.accepted);
        assert!(bad.stopped_at_byte.is_some());
        assert!(bad.diagnostic.is_some());
    }

    #[test]
    fn lark_accepts_crlf_doc_test_fences_and_comment_mentions() {
        let contract = sample_rust_contract();
        let artifact =
            compile_contract_lark_grammar(&contract).expect("compile contract Lark grammar");

        // Windows CRLF (\r\n), embedded ```rust doc-test fences, and comment mentioning unsafe/panic!.
        let crlf_payload = concat!(
            "@trs_deliverable\r\n",
            "contract: refactor-csv-parser\r\n",
            "task_kind: refactor\r\n",
            "target_language: rust\r\n",
            "constraints: [zero_unsafe, no_panic_in_lib]\r\n",
            "signature: pub fn parse_csv(input: &str) -> Result<Vec<String>, ParseError>\r\n",
            "````rust\r\n",
            "#![forbid(unsafe_code)]\r\n",
            "// mentions unsafe and panic! in comment\r\n",
            "/// Parses CSV rows safely.\r\n",
            "///\r\n",
            "/// ```rust\r\n",
            "/// let rows = parse_csv(\"a,b\").unwrap();\r\n",
            "/// assert_eq!(rows.len(), 2);\r\n",
            "/// ```\r\n",
            "pub fn parse_csv(input: &str) -> Result<Vec<String>, ParseError> {\r\n",
            "    let fallback = input.lines().next().unwrap_or(\"\");\r\n",
            "    Ok(fallback.split(',').map(str::to_owned).collect())\r\n",
            "}\r\n",
            "````\r\n",
            "@end_trs_deliverable\r\n",
        );

        let res = validate_text_with_lark(&artifact.grammar_source, crlf_payload)
            .expect("CRLF deliverable validation should run cleanly");
        assert!(
            res.accepted,
            "expected CRLF + doc-test + comment deliverable to be accepted, diagnostic: {:?}",
            res.diagnostic
        );
    }

    #[test]
    fn lark_rejects_rust_2024_unsafe_and_expanded_panic_constructs() {
        let contract = sample_rust_contract();
        let artifact =
            compile_contract_lark_grammar(&contract).expect("compile contract Lark grammar");

        let wrap_code = |body: &str| {
            format!(
                concat!(
                    "@trs_deliverable\n",
                    "contract: refactor-csv-parser\n",
                    "task_kind: refactor\n",
                    "target_language: rust\n",
                    "constraints: [zero_unsafe, no_panic_in_lib]\n",
                    "signature: pub fn parse_csv(input: &str) -> usize\n",
                    "````rust\n",
                    "{}\n",
                    "````\n",
                    "@end_trs_deliverable\n",
                ),
                body
            )
        };

        let forbidden_cases = [
            (
                "unsafe async fn",
                "pub unsafe async fn parse_csv(input: &str) -> usize { input.len() }",
            ),
            (
                "unsafe const fn",
                "pub unsafe const fn helper() -> usize { 1 }",
            ),
            (
                "unsafe extern block",
                "unsafe extern \"C\" { fn c_parse(); }",
            ),
            ("unsafe trait", "unsafe trait RawParser {}"),
            ("unsafe impl", "unsafe impl Send for Parser {}"),
            (
                "rust 2024 unsafe attr",
                "#[unsafe(no_mangle)]\npub fn parse_csv(input: &str) -> usize { input.len() }",
            ),
            (
                "todo macro",
                "pub fn parse_csv(_input: &str) -> usize { todo!() }",
            ),
            (
                "unimplemented macro",
                "pub fn parse_csv(_input: &str) -> usize { unimplemented!() }",
            ),
            (
                "unreachable macro",
                "pub fn parse_csv(_input: &str) -> usize { unreachable!() }",
            ),
            (
                "ufcs option unwrap",
                "pub fn parse_csv(input: &str) -> usize { Option::unwrap(input.lines().next()).len() }",
            ),
            (
                "ufcs result expect",
                "pub fn parse_csv(input: &str) -> usize { Result::expect(Ok::<_, ()>(input), \"err\").len() }",
            ),
            (
                "whitespace unwrap",
                "pub fn parse_csv(input: &str) -> usize { input.lines().next(). unwrap ().len() }",
            ),
            (
                "whitespace expect",
                "pub fn parse_csv(input: &str) -> usize { input.lines().next() . expect (\"bad\").len() }",
            ),
        ];

        for (label, code) in forbidden_cases {
            let payload = wrap_code(code);
            let res = validate_text_with_lark(&artifact.grammar_source, &payload)
                .expect("llguidance validation should run cleanly");
            assert!(
                !res.accepted,
                "expected L0 grammar to reject {label}, but it was accepted"
            );
            assert!(
                res.stopped_at_byte.is_some(),
                "expected rejection offset for {label}"
            );
        }
    }
}

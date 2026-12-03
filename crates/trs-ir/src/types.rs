use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::IrError;

/// Validated non-empty identifier for a TRS intent contract.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "String", into = "String")]
pub struct ContractId(String);

impl ContractId {
    pub fn parse(raw: impl AsRef<str>) -> Result<Self, IrError> {
        let trimmed = raw.as_ref().trim();
        let bytes = trimmed.as_bytes();
        let valid_len = !bytes.is_empty() && bytes.len() <= 64;
        let valid_first = bytes.first().is_some_and(u8::is_ascii_alphabetic);
        let valid_rest = bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_');
        if valid_len && valid_first && valid_rest {
            Ok(Self(trimmed.to_owned()))
        } else {
            Err(IrError::InvalidContractId {
                value: trimmed.to_owned(),
            })
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ContractId {
    type Error = IrError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl From<ContractId> for String {
    fn from(value: ContractId) -> Self {
        value.0
    }
}

impl fmt::Display for ContractId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Validated non-empty UTF-8 text guaranteed to contain non-whitespace content.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "String", into = "String")]
pub struct NonEmptyText(String);

impl NonEmptyText {
    pub fn parse(field: &'static str, raw: impl AsRef<str>) -> Result<Self, IrError> {
        let trimmed = raw.as_ref().trim();
        if trimmed.is_empty() {
            Err(IrError::EmptyField { field })
        } else {
            Ok(Self(trimmed.to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for NonEmptyText {
    type Error = IrError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse("text", value)
    }
}

impl From<NonEmptyText> for String {
    fn from(value: NonEmptyText) -> Self {
        value.0
    }
}

impl fmt::Display for NonEmptyText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Stanford WORKBank-inspired Human Agency Scale (H1-H5) controlling confirmation checkpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum HumanAgencyLevel {
    /// H1: Full automation, auto-accept low/medium assumptions unless critical verifier is absent.
    H1FullAuto,
    /// H2: Confirm high/critical impact assumptions before executing verification or codegen.
    #[default]
    H2ConfirmHighRisk,
    /// H3: Equal partnership, confirm medium+ assumptions and architecture simplifications.
    H3EqualPartner,
    /// H4: Human-guided co-design, confirm every non-trivial assumption before execution.
    H4CoDesign,
    /// H5: Human-led, require explicit sign-off on full contract and all assumptions.
    H5HumanLed,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceLanguage {
    Rust,
    Python,
    TypeScript,
    C,
    Cpp,
    Go,
    Java,
    WasmWat,
    Other(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum TargetLanguage {
    #[default]
    Rust,
    WasmWat,
    WasmComponent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum CrateKind {
    #[default]
    Library,
    Binary,
    WasmSandbox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TargetRuntime {
    #[default]
    NativeRust,
    WasmtimeSandbox {
        fuel_limit: u64,
    },
}

/// Primary software task classification for TRS-IR.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SoftwareTaskKind {
    Refactor {
        source_language: SourceLanguage,
        #[serde(default)]
        target_language: TargetLanguage,
        #[serde(default = "default_true")]
        preserve_behavior: bool,
        #[serde(default)]
        target_modules: Vec<String>,
    },
    Codegen {
        #[serde(default)]
        target_language: TargetLanguage,
        #[serde(default)]
        crate_kind: CrateKind,
        entry_interface: String,
    },
    AlgorithmSynthesis {
        input_signature: String,
        output_signature: String,
        #[serde(default)]
        target_runtime: TargetRuntime,
    },
}

const fn default_true() -> bool {
    true
}

/// Algebraic hard constraints checked by the L1 Egglog saturation engine for contradictions.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HardConstraint {
    ZeroUnsafe,
    AllowUnsafeFfiOnly,
    NoPanicInLib,
    NoHeapAlloc,
    DynamicCollectionsRequired,
    ZeroCopyBorrowing,
    SharedMutableAcrossThreads,
    SingleThreadedOnly,
    ParallelExecutionRequired,
    DeterministicOutput,
    PreservePublicAbi,
    BreakingAbiAllowed,
    MaxBinarySizeKb { limit: u32 },
    MaxLatencyMs { limit: u32 },
    MinThroughputOpsPerSec { target: u64 },
    MaxDependencies { limit: u16 },
    Custom { key: String, value: String },
}

/// High-level declarative processing pipeline steps subject to L1 algebraic simplification.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum PipelineStep {
    ParseInput { format: String },
    ValidateSchema,
    NormalizeData,
    Transform { name: String, idempotent: bool },
    CacheResult,
    SerializeOutput { format: String },
    VerifyContract,
}

/// Deterministic environment verifiers that define objective success criteria.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "predicate", rename_all = "snake_case")]
pub enum AcceptancePredicate {
    CargoCheckClean,
    ClippyClean {
        #[serde(default = "default_true")]
        deny_warnings: bool,
    },
    UnitTestsPass {
        #[serde(default = "default_one")]
        min_tests: u32,
    },
    PropertyTestsPass {
        #[serde(default = "default_cases")]
        cases: u32,
    },
    ZeroUnwrapInLib,
    WasmExecEquals {
        export_fn: String,
        #[serde(default)]
        args: Vec<i64>,
        expected: i64,
        #[serde(default = "default_fuel")]
        fuel_limit: u64,
    },
    CompileLatencyUnderMs {
        budget_ms: u64,
    },
}

const fn default_one() -> u32 {
    1
}

const fn default_cases() -> u32 {
    64
}

const fn default_fuel() -> u64 {
    100_000
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum AssumptionImpact {
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AssumptionStatus {
    #[default]
    Unconfirmed,
    ConfirmedByHuman,
    Overridden {
        new_value: String,
    },
    AutoAccepted,
}

/// Explicit record of an inference made to fill natural-language underspecification.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct ExplicitAssumption {
    pub id: String,
    pub field: String,
    pub inferred_value: String,
    pub rationale: String,
    pub impact: AssumptionImpact,
    #[serde(default)]
    pub status: AssumptionStatus,
    #[serde(default)]
    pub options: Vec<String>,
}

/// Core strongly-typed TRS Intent Contract bridging human prose and machine verifiers.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct IntentContract {
    pub id: ContractId,
    pub title: NonEmptyText,
    pub raw_intent: NonEmptyText,
    #[serde(default)]
    pub agency_level: HumanAgencyLevel,
    pub task: SoftwareTaskKind,
    #[serde(default)]
    pub constraints: Vec<HardConstraint>,
    #[serde(default)]
    pub pipeline: Vec<PipelineStep>,
    #[serde(default)]
    pub assumptions: Vec<ExplicitAssumption>,
    #[serde(default)]
    pub acceptance: Vec<AcceptancePredicate>,
}

impl IntentContract {
    /// Returns the JSON Schema describing `IntentContract` for L0 grammar and MCP tooling.
    pub fn json_schema_value() -> Result<serde_json::Value, IrError> {
        let schema = schemars::schema_for!(Self);
        Ok(serde_json::to_value(schema)?)
    }
}

use std::time::Instant;

use egglog::ast::{Action, Command, Expr, Literal, RunConfig, Schedule};
use egglog::prelude::{EGraph, exprs};
use egglog::sort::S as EgglogString;
use egglog::{Term, TermDag, TermId, span};
use serde::{Deserialize, Serialize};
use trs_ir::{HardConstraint, IntentContract, PipelineStep};

use crate::error::EngineError;

/// Severity level for a logical conflict derived by Egglog rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictSeverity {
    Error,
    Warning,
}

/// A semantic contradiction or risk derived via Datalog/Egglog reasoning over hard constraints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticConflict {
    pub code: String,
    pub severity: ConflictSeverity,
    pub message: String,
    pub involved_constraints: Vec<String>,
}

/// Result of algebraic pipeline simplification and constraint deduplication via Egglog saturation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineSimplification {
    pub original_steps: usize,
    pub simplified_steps: usize,
    pub steps_eliminated: usize,
    pub simplified_pipeline: Vec<PipelineStep>,
    pub rules_applied: Vec<String>,
}

/// Complete L1 semantic analysis report for a single `IntentContract`.
///
/// Semantic equality intentionally excludes the non-deterministic wall-clock `elapsed_us` metric
/// so Salsa backdating and report comparisons remain deterministic.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalysisReport {
    pub contract_id: String,
    pub conflicts: Vec<SemanticConflict>,
    pub has_blocking_conflicts: bool,
    pub simplification: PipelineSimplification,
    pub elapsed_us: u64,
}

impl PartialEq for AnalysisReport {
    fn eq(&self, other: &Self) -> bool {
        self.contract_id == other.contract_id
            && self.conflicts == other.conflicts
            && self.has_blocking_conflicts == other.has_blocking_conflicts
            && self.simplification == other.simplification
    }
}

impl Eq for AnalysisReport {}

const EGGLOG_PRELUDE: &str = r#"
;; Hard constraint Datalog relations
(relation HasConstraint (String))
(relation HasMaxDependencies (i64))
(relation RawConstraintEntry (i64 String))
(relation DuplicateConstraintDetected (String))

;; Derived conflict relations: (code, message, constraint_lhs, constraint_rhs)
(relation ConflictError (String String String String))
(relation ConflictWarning (String String String String))

;; Applied simplification / deduplication rule telemetry
(relation RuleApplied (String))

;; Algebraic pipeline representation
(datatype Step
  (ParseInput String)
  (ValidateSchema)
  (NormalizeData)
  (TransformIdem String)
  (TransformNonIdem String)
  (CacheResult)
  (SerializeOutput String)
  (VerifyContract))

(datatype Pipe
  (PNil)
  (PCons Step Pipe))

(ruleset conflict-rules)
(ruleset simplify-pipeline)

;; Hard constraint contradiction rules (blocking errors)
(rule ((HasConstraint "no_heap_alloc")
       (HasConstraint "dynamic_collections_required"))
      ((ConflictError
         "no-alloc-vs-dynamic-collections"
         "NoHeapAlloc forbids heap allocation while DynamicCollectionsRequired requires heap-backed dynamic collections"
         "no_heap_alloc"
         "dynamic_collections_required"))
      :ruleset conflict-rules)

(rule ((HasConstraint "single_threaded_only")
       (HasConstraint "parallel_execution_required"))
      ((ConflictError
         "single-thread-vs-parallel"
         "SingleThreadedOnly forbids multi-threaded execution while ParallelExecutionRequired mandates parallelism"
         "single_threaded_only"
         "parallel_execution_required"))
      :ruleset conflict-rules)

(rule ((HasConstraint "preserve_public_abi")
       (HasConstraint "breaking_abi_allowed"))
      ((ConflictError
         "abi-preserve-vs-break"
         "PreservePublicAbi requires binary/API stability while BreakingAbiAllowed permits incompatible ABI changes"
         "preserve_public_abi"
         "breaking_abi_allowed"))
      :ruleset conflict-rules)

(rule ((HasConstraint "zero_unsafe")
       (HasConstraint "allow_unsafe_ffi_only"))
      ((ConflictError
         "unsafe-policy-conflict"
         "ZeroUnsafe forbids all unsafe code while AllowUnsafeFfiOnly permits unsafe blocks for FFI boundaries"
         "zero_unsafe"
         "allow_unsafe_ffi_only"))
      :ruleset conflict-rules)

;; Advisory constraint conflict rules (non-blocking warnings)
(rule ((HasConstraint "zero_copy_borrowing")
       (HasConstraint "shared_mutable_across_threads"))
      ((ConflictWarning
         "zero-copy-vs-shared-mut"
         "ZeroCopyBorrowing introduces borrowed lifetimes that frequently clash with SharedMutableAcrossThreads ('static + Send + Sync)"
         "zero_copy_borrowing"
         "shared_mutable_across_threads"))
      :ruleset conflict-rules)

(rule ((HasMaxDependencies 0)
       (HasConstraint "parallel_execution_required"))
      ((ConflictWarning
         "zero-deps-limits-parallel"
         "MaxDependencies(0) disallows external crates such as rayon, limiting ParallelExecutionRequired to std::thread primitives"
         "max_dependencies(0)"
         "parallel_execution_required"))
      :ruleset conflict-rules)

;; Deduplicate duplicate HardConstraint entries via relational join
(rule ((RawConstraintEntry i key)
       (RawConstraintEntry j key)
       (< i j))
      ((DuplicateConstraintDetected key)
       (RuleApplied "deduplicate-hard-constraints"))
      :ruleset conflict-rules)

;; Algebraic equality-saturation rules for adjacent redundant pipeline steps
(rule ((= inner (PCons (ValidateSchema) rest))
       (= outer (PCons (ValidateSchema) inner)))
      ((union outer inner)
       (RuleApplied "collapse-adjacent-validate-schema"))
      :ruleset simplify-pipeline)

(rule ((= inner (PCons (NormalizeData) rest))
       (= outer (PCons (NormalizeData) inner)))
      ((union outer inner)
       (RuleApplied "collapse-adjacent-normalize-data"))
      :ruleset simplify-pipeline)

(rule ((= inner (PCons (TransformIdem name) rest))
       (= outer (PCons (TransformIdem name) inner)))
      ((union outer inner)
       (RuleApplied "collapse-adjacent-idempotent-transform"))
      :ruleset simplify-pipeline)
"#;

/// Translates an `IntentContract` into an Egglog e-graph program, saturates conflict and
/// algebraic simplification rules, and extracts a deterministic `AnalysisReport`.
pub fn analyze_contract(contract: &IntentContract) -> Result<AnalysisReport, EngineError> {
    let started = Instant::now();

    let mut egraph = EGraph::default();
    egraph.parse_and_run_program(Some("trs_l1_prelude.egg".to_owned()), EGGLOG_PRELUDE)?;
    let commands = build_contract_commands(contract);
    egraph.run_program(commands)?;

    let conflicts = collect_conflicts(&egraph)?;
    let has_blocking_conflicts = conflicts
        .iter()
        .any(|conflict| conflict.severity == ConflictSeverity::Error);

    let (pipe_sort, pipe_value) = egraph.eval_expr(&exprs::var("$pipeline"))?;
    let (termdag, root_term, _cost) = egraph.extract_value(&pipe_sort, pipe_value)?;
    let simplified_pipeline = decode_pipeline(&termdag, root_term)?;

    let rules_applied = collect_applied_rules(&egraph)?;
    let original_steps = contract.pipeline.len();
    let simplified_steps = simplified_pipeline.len();
    let steps_eliminated = original_steps.saturating_sub(simplified_steps);

    let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);

    Ok(AnalysisReport {
        contract_id: contract.id.as_str().to_owned(),
        conflicts,
        has_blocking_conflicts,
        simplification: PipelineSimplification {
            original_steps,
            simplified_steps,
            steps_eliminated,
            simplified_pipeline,
            rules_applied,
        },
        elapsed_us,
    })
}

/// Builds typed Egglog AST commands for contract constraints, pipeline steps, and saturation.
///
/// Using typed `Literal::String` expressions directly avoids text-serialization injection and
/// bypasses Egglog 3.0's limited string escape lexer (which only recognizes `\n`, `\t`, `\\`, `\"`
/// and rejects `\r`), ensuring arbitrary UTF-8 including `\r\n` round-trips losslessly.
fn build_contract_commands(contract: &IntentContract) -> Vec<Command> {
    let mut commands = Vec::with_capacity(contract.constraints.len() * 3 + 2);

    for (idx, constraint) in contract.constraints.iter().enumerate() {
        let key = constraint_key(constraint);
        let entry_idx = i64::try_from(idx).unwrap_or(i64::MAX);
        commands.push(Command::Action(Action::Expr(
            span!(),
            exprs::call(
                "RawConstraintEntry",
                vec![exprs::int(entry_idx), exprs::string(&key)],
            ),
        )));
        commands.push(Command::Action(Action::Expr(
            span!(),
            exprs::call("HasConstraint", vec![exprs::string(&key)]),
        )));
        if let HardConstraint::MaxDependencies { limit } = constraint {
            commands.push(Command::Action(Action::Expr(
                span!(),
                exprs::call("HasMaxDependencies", vec![exprs::int(i64::from(*limit))]),
            )));
        }
    }

    commands.push(Command::Action(Action::Let(
        span!(),
        "$pipeline".to_owned(),
        encode_pipeline_expr(&contract.pipeline),
    )));

    commands.push(Command::RunSchedule(Schedule::Sequence(
        span!(),
        vec![
            Schedule::Saturate(
                span!(),
                Box::new(Schedule::Run(
                    span!(),
                    RunConfig {
                        ruleset: "conflict-rules".to_owned(),
                        until: None,
                    },
                )),
            ),
            Schedule::Saturate(
                span!(),
                Box::new(Schedule::Run(
                    span!(),
                    RunConfig {
                        ruleset: "simplify-pipeline".to_owned(),
                        until: None,
                    },
                )),
            ),
        ],
    )));

    commands
}

fn constraint_key(constraint: &HardConstraint) -> String {
    match constraint {
        HardConstraint::ZeroUnsafe => "zero_unsafe".to_owned(),
        HardConstraint::AllowUnsafeFfiOnly => "allow_unsafe_ffi_only".to_owned(),
        HardConstraint::NoPanicInLib => "no_panic_in_lib".to_owned(),
        HardConstraint::NoHeapAlloc => "no_heap_alloc".to_owned(),
        HardConstraint::DynamicCollectionsRequired => "dynamic_collections_required".to_owned(),
        HardConstraint::ZeroCopyBorrowing => "zero_copy_borrowing".to_owned(),
        HardConstraint::SharedMutableAcrossThreads => "shared_mutable_across_threads".to_owned(),
        HardConstraint::SingleThreadedOnly => "single_threaded_only".to_owned(),
        HardConstraint::ParallelExecutionRequired => "parallel_execution_required".to_owned(),
        HardConstraint::DeterministicOutput => "deterministic_output".to_owned(),
        HardConstraint::PreservePublicAbi => "preserve_public_abi".to_owned(),
        HardConstraint::BreakingAbiAllowed => "breaking_abi_allowed".to_owned(),
        HardConstraint::MaxBinarySizeKb { limit } => format!("max_binary_size_kb({limit})"),
        HardConstraint::MaxLatencyMs { limit } => format!("max_latency_ms({limit})"),
        HardConstraint::MinThroughputOpsPerSec { target } => {
            format!("min_throughput_ops_per_sec({target})")
        }
        HardConstraint::MaxDependencies { limit } => format!("max_dependencies({limit})"),
        HardConstraint::Custom { key, value } => {
            format!("custom({}:{}={})", key.len(), key, value)
        }
    }
}

fn encode_pipeline_expr(steps: &[PipelineStep]) -> Expr {
    steps
        .iter()
        .rev()
        .fold(exprs::call("PNil", vec![]), |tail, step| {
            exprs::call("PCons", vec![encode_step_expr(step), tail])
        })
}

fn encode_step_expr(step: &PipelineStep) -> Expr {
    match step {
        PipelineStep::ParseInput { format } => {
            exprs::call("ParseInput", vec![exprs::string(format)])
        }
        PipelineStep::ValidateSchema => exprs::call("ValidateSchema", vec![]),
        PipelineStep::NormalizeData => exprs::call("NormalizeData", vec![]),
        PipelineStep::Transform {
            name,
            idempotent: true,
        } => exprs::call("TransformIdem", vec![exprs::string(name)]),
        PipelineStep::Transform {
            name,
            idempotent: false,
        } => exprs::call("TransformNonIdem", vec![exprs::string(name)]),
        PipelineStep::CacheResult => exprs::call("CacheResult", vec![]),
        PipelineStep::SerializeOutput { format } => {
            exprs::call("SerializeOutput", vec![exprs::string(format)])
        }
        PipelineStep::VerifyContract => exprs::call("VerifyContract", vec![]),
    }
}

fn collect_conflicts(egraph: &EGraph) -> Result<Vec<SemanticConflict>, EngineError> {
    let mut conflicts = Vec::new();
    collect_conflict_relation(
        egraph,
        "ConflictError",
        ConflictSeverity::Error,
        &mut conflicts,
    )?;
    collect_conflict_relation(
        egraph,
        "ConflictWarning",
        ConflictSeverity::Warning,
        &mut conflicts,
    )?;

    conflicts.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.code.cmp(&b.code))
            .then_with(|| a.involved_constraints.cmp(&b.involved_constraints))
    });
    conflicts.dedup();
    Ok(conflicts)
}

fn collect_conflict_relation(
    egraph: &EGraph,
    relation: &str,
    severity: ConflictSeverity,
    out: &mut Vec<SemanticConflict>,
) -> Result<(), EngineError> {
    let mut decode_err: Option<EngineError> = None;
    egraph.constructor_enodes(relation, |enode| {
        if decode_err.is_some() {
            return;
        }
        let [code, message, lhs, rhs] = enode.children else {
            decode_err = Some(EngineError::Egglog(format!(
                "unexpected arity {} for relation '{relation}'",
                enode.children.len()
            )));
            return;
        };
        let code = egraph.value_to_base::<EgglogString>(*code).0;
        let message = egraph.value_to_base::<EgglogString>(*message).0;
        let lhs = egraph.value_to_base::<EgglogString>(*lhs).0;
        let rhs = egraph.value_to_base::<EgglogString>(*rhs).0;
        out.push(SemanticConflict {
            code,
            severity,
            message,
            involved_constraints: vec![lhs, rhs],
        });
    })?;

    if let Some(err) = decode_err {
        return Err(err);
    }
    Ok(())
}

fn collect_applied_rules(egraph: &EGraph) -> Result<Vec<String>, EngineError> {
    let mut rules = Vec::new();
    let mut decode_err: Option<EngineError> = None;

    egraph.constructor_enodes("RuleApplied", |enode| {
        if decode_err.is_some() {
            return;
        }
        let [rule_name] = enode.children else {
            decode_err = Some(EngineError::Egglog(format!(
                "unexpected arity {} for relation 'RuleApplied'",
                enode.children.len()
            )));
            return;
        };
        let rule_name = egraph.value_to_base::<EgglogString>(*rule_name).0;
        rules.push(rule_name);
    })?;

    if let Some(err) = decode_err {
        return Err(err);
    }

    rules.sort();
    rules.dedup();
    Ok(rules)
}

fn decode_pipeline(
    termdag: &TermDag,
    mut current: TermId,
) -> Result<Vec<PipelineStep>, EngineError> {
    let mut steps = Vec::new();
    let max_hops = termdag.size().saturating_add(1);

    for _ in 0..max_hops {
        match termdag.get(current) {
            Term::App(head, args) if head == "PNil" && args.is_empty() => return Ok(steps),
            Term::App(head, args) if head == "PCons" => {
                let [step_id, tail_id] = args.as_slice() else {
                    return Err(EngineError::Egglog(format!(
                        "unexpected arity {} for PCons term",
                        args.len()
                    )));
                };
                steps.push(decode_step(termdag, *step_id)?);
                current = *tail_id;
            }
            other => {
                return Err(EngineError::Egglog(format!(
                    "unexpected pipeline term during extraction: {other:?}"
                )));
            }
        }
    }

    Err(EngineError::Egglog(
        "cycle detected while decoding extracted pipeline term".to_owned(),
    ))
}

fn decode_step(termdag: &TermDag, id: TermId) -> Result<PipelineStep, EngineError> {
    let extract_str = |arg_id: TermId| -> Result<String, EngineError> {
        match termdag.get(arg_id) {
            Term::Lit(Literal::String(value)) => Ok(value.clone()),
            other => Err(EngineError::Egglog(format!(
                "expected String literal for step argument, got {other:?}"
            ))),
        }
    };

    match termdag.get(id) {
        Term::App(head, args) => match (head.as_str(), args.as_slice()) {
            ("ParseInput", [fmt]) => Ok(PipelineStep::ParseInput {
                format: extract_str(*fmt)?,
            }),
            ("ValidateSchema", []) => Ok(PipelineStep::ValidateSchema),
            ("NormalizeData", []) => Ok(PipelineStep::NormalizeData),
            ("TransformIdem", [name]) => Ok(PipelineStep::Transform {
                name: extract_str(*name)?,
                idempotent: true,
            }),
            ("TransformNonIdem", [name]) => Ok(PipelineStep::Transform {
                name: extract_str(*name)?,
                idempotent: false,
            }),
            ("CacheResult", []) => Ok(PipelineStep::CacheResult),
            ("SerializeOutput", [fmt]) => Ok(PipelineStep::SerializeOutput {
                format: extract_str(*fmt)?,
            }),
            ("VerifyContract", []) => Ok(PipelineStep::VerifyContract),
            _ => Err(EngineError::Egglog(format!(
                "unexpected step constructor '{head}' with {} args",
                args.len()
            ))),
        },
        other => Err(EngineError::Egglog(format!(
            "expected Step constructor application, got {other:?}"
        ))),
    }
}

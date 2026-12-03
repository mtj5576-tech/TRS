use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use salsa::{Database, Setter, Storage};
use serde::{Deserialize, Serialize};
use trs_ir::{AssumptionsReport, IntentContract, IrError, check_assumptions, parse_contract_sap};

use crate::egglog_rules::{AnalysisReport, analyze_contract};
use crate::error::EngineError;

/// Combined L0-SAP, assumption-isolation, and L1-Egglog analysis output for an incremental session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionAnalysis {
    pub sap_repairs: Vec<String>,
    pub assumptions: AssumptionsReport,
    pub analysis: AnalysisReport,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedSapSnapshot {
    contract: IntentContract,
    repairs: Vec<String>,
}

/// Cloneable, `Eq`-comparable representation of `EngineError` stored inside Salsa memos so
/// Salsa backdating and owned return values work cleanly without losing `IrError` structure.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CachedQueryError {
    EmptyField {
        field: &'static str,
    },
    InvalidContractId {
        value: String,
    },
    InvalidBudget {
        field: &'static str,
        reason: &'static str,
    },
    SapParseFailed {
        message: String,
        repairs_attempted: Vec<String>,
    },
    Egglog(String),
    Query(String),
}

impl From<IrError> for CachedQueryError {
    fn from(err: IrError) -> Self {
        match err {
            IrError::EmptyField { field } => Self::EmptyField { field },
            IrError::InvalidContractId { value } => Self::InvalidContractId { value },
            IrError::InvalidBudget { field, reason } => Self::InvalidBudget { field, reason },
            IrError::SapParseFailed {
                message,
                repairs_attempted,
            } => Self::SapParseFailed {
                message,
                repairs_attempted,
            },
            IrError::Json(json_err) => Self::Query(json_err.to_string()),
        }
    }
}

impl From<EngineError> for CachedQueryError {
    fn from(err: EngineError) -> Self {
        match err {
            EngineError::Ir(ir_err) => Self::from(ir_err),
            EngineError::Egglog(msg) => Self::Egglog(msg),
            EngineError::Query(msg) => Self::Query(msg),
        }
    }
}

impl From<CachedQueryError> for EngineError {
    fn from(err: CachedQueryError) -> Self {
        match err {
            CachedQueryError::EmptyField { field } => Self::Ir(IrError::EmptyField { field }),
            CachedQueryError::InvalidContractId { value } => {
                Self::Ir(IrError::InvalidContractId { value })
            }
            CachedQueryError::InvalidBudget { field, reason } => {
                Self::Ir(IrError::InvalidBudget { field, reason })
            }
            CachedQueryError::SapParseFailed {
                message,
                repairs_attempted,
            } => Self::Ir(IrError::SapParseFailed {
                message,
                repairs_attempted,
            }),
            CachedQueryError::Egglog(msg) => Self::Egglog(msg),
            CachedQueryError::Query(msg) => Self::Query(msg),
        }
    }
}

#[salsa::db]
trait TrsEngineDb: Database {
    fn record_recomputation(&self);
}

#[salsa::db]
#[derive(Clone, Default)]
struct TrsDatabase {
    storage: Storage<Self>,
    recomputations: Arc<AtomicU64>,
}

#[salsa::db]
impl Database for TrsDatabase {}

#[salsa::db]
impl TrsEngineDb for TrsDatabase {
    fn record_recomputation(&self) {
        self.recomputations.fetch_add(1, Ordering::Relaxed);
    }
}

#[salsa::input]
struct RawContractInput {
    #[returns(ref)]
    raw_text: String,
}

#[salsa::tracked(returns(ref))]
fn parse_sap_query(
    db: &dyn TrsEngineDb,
    source: RawContractInput,
) -> Result<ParsedSapSnapshot, CachedQueryError> {
    let report = parse_contract_sap(source.raw_text(db))?;
    Ok(ParsedSapSnapshot {
        contract: report.contract,
        repairs: report.repairs_applied,
    })
}

/// Projects out just the validated `IntentContract` so Salsa backdating can skip downstream
/// Egglog saturation when cosmetic text edits produce an identical contract IR.
#[salsa::tracked(returns(ref))]
fn parsed_contract_query(
    db: &dyn TrsEngineDb,
    source: RawContractInput,
) -> Result<IntentContract, CachedQueryError> {
    let snapshot = parse_sap_query(db, source).as_ref().map_err(Clone::clone)?;
    Ok(snapshot.contract.clone())
}

#[salsa::tracked(returns(ref))]
fn check_assumptions_query(
    db: &dyn TrsEngineDb,
    source: RawContractInput,
) -> Result<AssumptionsReport, CachedQueryError> {
    let contract = parsed_contract_query(db, source)
        .as_ref()
        .map_err(Clone::clone)?;
    Ok(check_assumptions(contract))
}

#[salsa::tracked(returns(ref))]
fn analyze_egglog_query(
    db: &dyn TrsEngineDb,
    source: RawContractInput,
) -> Result<AnalysisReport, CachedQueryError> {
    let contract = parsed_contract_query(db, source)
        .as_ref()
        .map_err(Clone::clone)?;
    db.record_recomputation();
    analyze_contract(contract).map_err(CachedQueryError::from)
}

#[salsa::tracked(returns(clone))]
fn session_analysis_query(
    db: &dyn TrsEngineDb,
    source: RawContractInput,
) -> Result<SessionAnalysis, CachedQueryError> {
    let snapshot = parse_sap_query(db, source).as_ref().map_err(Clone::clone)?;
    let assumptions = check_assumptions_query(db, source)
        .as_ref()
        .map_err(Clone::clone)?
        .clone();
    let analysis = analyze_egglog_query(db, source)
        .as_ref()
        .map_err(Clone::clone)?
        .clone();
    Ok(SessionAnalysis {
        sap_repairs: snapshot.repairs.clone(),
        assumptions,
        analysis,
    })
}

/// Stateful incremental compilation session backed by a Salsa 0.28 query database.
pub struct IncrementalTrsSession {
    db: TrsDatabase,
    source: Option<RawContractInput>,
}

impl IncrementalTrsSession {
    /// Creates an empty incremental TRS analysis session.
    pub fn new() -> Self {
        Self {
            db: TrsDatabase::default(),
            source: None,
        }
    }

    /// Updates the raw intent contract text for the session, invalidating dependent Salsa queries.
    pub fn set_raw_contract(&mut self, raw: String) {
        if let Some(source) = self.source {
            source.set_raw_text(&mut self.db).to(raw);
        } else {
            self.source = Some(RawContractInput::new(&self.db, raw));
        }
    }

    /// Runs (or returns the memoized result of) SAP parsing, assumption checking, and Egglog
    /// semantic analysis for the current raw contract.
    pub fn analyze_current(&self) -> Result<SessionAnalysis, EngineError> {
        let Some(source) = self.source else {
            return Err(EngineError::Query(
                "no raw contract has been loaded into the incremental session".to_owned(),
            ));
        };
        session_analysis_query(&self.db, source).map_err(EngineError::from)
    }

    /// Returns how many times the Egglog saturation query actually executed (cache misses).
    pub fn recomputation_count(&self) -> u64 {
        self.db.recomputations.load(Ordering::Relaxed)
    }
}

impl Default for IncrementalTrsSession {
    fn default() -> Self {
        Self::new()
    }
}

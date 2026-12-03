use thiserror::Error;
use trs_ir::IrError;

/// Errors produced by the L1 TRS incremental compilation and Egglog analysis engine.
#[derive(Debug, Error)]
pub enum EngineError {
    #[error("TRS-IR error: {0}")]
    Ir(#[from] IrError),

    #[error("egglog saturation error: {0}")]
    Egglog(String),

    #[error("incremental query error: {0}")]
    Query(String),
}

impl From<egglog::Error> for EngineError {
    fn from(err: egglog::Error) -> Self {
        Self::Egglog(err.to_string())
    }
}

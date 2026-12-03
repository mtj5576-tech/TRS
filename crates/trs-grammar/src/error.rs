use thiserror::Error;
use trs_ir::IrError;

/// Errors returned by the L0 `llguidance` grammar compiler and validator.
#[derive(Debug, Error)]
pub enum GrammarError {
    /// Failure originating from TRS-IR schema generation or contract validation.
    #[error("TRS-IR error: {0}")]
    Ir(#[from] IrError),

    /// JSON serialization or deserialization failure while preparing grammar inputs.
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    /// Failure while compiling a JSON Schema or Lark grammar with `llguidance`.
    #[error("llguidance grammar compilation failed: {message}")]
    GrammarCompile { message: String },

    /// Runtime failure while stepping candidate input through an `llguidance` matcher.
    #[error("llguidance grammar validation failed: {message}")]
    Validation { message: String },
}

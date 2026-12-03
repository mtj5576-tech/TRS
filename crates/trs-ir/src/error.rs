use thiserror::Error;

#[derive(Debug, Error)]
pub enum IrError {
    #[error("field '{field}' must not be empty or whitespace-only")]
    EmptyField { field: &'static str },

    #[error("invalid contract id '{value}': must match ^[a-zA-Z][a-zA-Z0-9_-]{{0,63}}$")]
    InvalidContractId { value: String },

    #[error("invalid numeric budget for '{field}': {reason}")]
    InvalidBudget {
        field: &'static str,
        reason: &'static str,
    },

    #[error("failed to parse TRS-IR payload after SAP repair: {message}")]
    SapParseFailed {
        message: String,
        repairs_attempted: Vec<String>,
    },

    #[error("JSON schema serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

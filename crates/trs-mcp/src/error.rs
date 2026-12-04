use thiserror::Error;

#[derive(Debug, Error)]
pub enum McpError {
    #[error("I/O error on MCP transport: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON-RPC serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("missing required tool argument '{name}'")]
    MissingArgument { name: &'static str },

    #[error("invalid tool argument '{name}': {reason}")]
    InvalidArgument { name: &'static str, reason: String },

    #[error("experience log path '{path}' escapes allowed workspace root '{workspace_root}'")]
    PathOutsideWorkspace {
        path: String,
        workspace_root: String,
    },

    #[error("unknown MCP tool '{name}'")]
    UnknownTool { name: String },

    #[error(transparent)]
    Ir(#[from] trs_ir::IrError),

    #[error(transparent)]
    Engine(#[from] trs_engine::EngineError),

    #[error(transparent)]
    Grammar(#[from] trs_grammar::GrammarError),

    #[error(transparent)]
    Verifier(#[from] trs_verifier::VerifierError),
}

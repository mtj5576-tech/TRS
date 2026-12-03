use thiserror::Error;

/// Errors returned by the L2 TRS verification, Wasmtime sandbox, and repair search engine.
#[derive(Debug, Error)]
pub enum VerifierError {
    #[error("I/O error during verification: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON parse or serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("failed to spawn external verification tool '{program}': {source}")]
    CommandSpawn {
        program: String,
        #[source]
        source: std::io::Error,
    },

    #[error("WebAssembly compilation error: {message}")]
    WasmCompile { message: String },

    #[error("WebAssembly runtime configuration or dispatch error: {message}")]
    WasmRuntime { message: String },

    #[error("invalid verification request: {reason}")]
    InvalidRequest { reason: String },
}

use std::sync::OnceLock;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use trs_ir::AcceptancePredicate;
use wasmtime::{Config, Engine, Instance, Module, Store, StoreLimits, StoreLimitsBuilder, Trap};

use crate::error::VerifierError;

/// Default maximum linear memory size permitted per Wasm sandbox execution (16 MiB).
pub const DEFAULT_MAX_MEMORY_BYTES: usize = 16 * 1024 * 1024;

/// Default maximum table element count permitted per Wasm sandbox execution.
pub const DEFAULT_MAX_TABLE_ELEMENTS: usize = 10_000;

const fn default_max_memory_bytes() -> usize {
    DEFAULT_MAX_MEMORY_BYTES
}

static WASM_ENGINE: OnceLock<Result<Engine, String>> = OnceLock::new();

fn cached_engine() -> Result<&'static Engine, VerifierError> {
    let entry = WASM_ENGINE.get_or_init(|| {
        let mut config = Config::new();
        config.consume_fuel(true);
        Engine::new(&config).map_err(|err| err.to_string())
    });

    match entry {
        Ok(engine) => Ok(engine),
        Err(message) => Err(VerifierError::WasmCompile {
            message: message.clone(),
        }),
    }
}

/// Execution request for the Wasmtime fuel-metered zero-ambient-authority sandbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WasmExecRequest {
    pub wat_source: String,
    pub export_fn: String,
    #[serde(default)]
    pub args: Vec<i64>,
    #[serde(default)]
    pub expected: Option<i64>,
    pub fuel_limit: u64,
    #[serde(default = "default_max_memory_bytes")]
    pub max_memory_bytes: usize,
}

impl WasmExecRequest {
    /// Builds a [`WasmExecRequest`] from a [`trs_ir::AcceptancePredicate::WasmExecEquals`] predicate.
    pub fn from_acceptance(
        wat_source: impl Into<String>,
        predicate: &AcceptancePredicate,
    ) -> Result<Self, VerifierError> {
        match predicate {
            AcceptancePredicate::WasmExecEquals {
                export_fn,
                args,
                expected,
                fuel_limit,
            } => Ok(Self {
                wat_source: wat_source.into(),
                export_fn: export_fn.clone(),
                args: args.clone(),
                expected: Some(*expected),
                fuel_limit: *fuel_limit,
                max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
            }),
            other => Err(VerifierError::InvalidRequest {
                reason: format!("expected AcceptancePredicate::WasmExecEquals, received {other:?}"),
            }),
        }
    }
}

/// Deterministic execution report returned by [`run_wasm_sandbox`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WasmExecReport {
    pub passed: bool,
    pub actual_result: Option<i64>,
    pub expected_result: Option<i64>,
    pub fuel_consumed: u64,
    pub fuel_limit: u64,
    /// Execution-only latency in microseconds (`Store` setup + instantiation + function call);
    /// matches `exec_us` for backward compatibility.
    pub elapsed_us: u64,
    /// WAT parsing and Wasmtime module compilation latency in microseconds.
    pub compile_us: u64,
    /// `Store` setup, instantiation, and exported function execution latency in microseconds.
    pub exec_us: u64,
    /// Combined latency (`compile_us + exec_us`) in microseconds.
    pub total_us: u64,
    pub trap_reason: Option<String>,
}

/// Compiles WAT source and executes an exported `i64` function inside a Wasmtime fuel-metered
/// and memory/table-bounded sandbox with zero host imports (zero ambient authority).
///
/// Supports `0..=4` `i64` parameters returning `i64`. Deterministic WebAssembly runtime traps
/// (including fuel exhaustion via [`Trap::OutOfFuel`] and `StoreLimits` resource exhaustion)
/// are reported as `Ok(WasmExecReport)` with `passed = false` and `trap_reason = Some(...)`.
pub fn run_wasm_sandbox(req: &WasmExecRequest) -> Result<WasmExecReport, VerifierError> {
    validate_request(req)?;

    let compile_start = Instant::now();
    let wasm_bytes = wat::parse_str(&req.wat_source).map_err(|err| VerifierError::WasmCompile {
        message: err.to_string(),
    })?;
    let engine = cached_engine()?;
    let module = Module::new(engine, &wasm_bytes).map_err(|err| VerifierError::WasmCompile {
        message: err.to_string(),
    })?;
    let compile_us = duration_to_micros(compile_start);

    let exec_start = Instant::now();
    let limits = StoreLimitsBuilder::new()
        .memory_size(req.max_memory_bytes)
        .table_elements(DEFAULT_MAX_TABLE_ELEMENTS)
        .instances(1)
        .tables(4)
        .memories(2)
        .trap_on_grow_failure(true)
        .build();

    let mut store = Store::new(engine, limits);
    store.limiter(|store_limits| store_limits);
    store
        .set_fuel(req.fuel_limit)
        .map_err(|err| VerifierError::WasmRuntime {
            message: err.to_string(),
        })?;

    // Pass an empty import slice to enforce strict zero-ambient-authority sandboxing.
    let instance = match Instance::new(&mut store, &module, &[]) {
        Ok(instance) => instance,
        Err(err) => {
            if let Some(reason) = classify_sandbox_trap(&err) {
                return Ok(build_trap_report(
                    req, &store, compile_us, exec_start, reason,
                ));
            }
            return Err(VerifierError::WasmRuntime {
                message: err.to_string(),
            });
        }
    };

    let call_result = invoke_i64_export(&instance, &mut store, &req.export_fn, &req.args)?;

    let exec_us = duration_to_micros(exec_start);
    let total_us = compile_us.saturating_add(exec_us);
    let remaining_fuel = store.get_fuel().map_err(|err| VerifierError::WasmRuntime {
        message: err.to_string(),
    })?;
    let fuel_consumed = req.fuel_limit.saturating_sub(remaining_fuel);

    match call_result {
        Ok(actual) => {
            let passed = req.expected.is_none_or(|expected| actual == expected);
            Ok(WasmExecReport {
                passed,
                actual_result: Some(actual),
                expected_result: req.expected,
                fuel_consumed,
                fuel_limit: req.fuel_limit,
                elapsed_us: exec_us,
                compile_us,
                exec_us,
                total_us,
                trap_reason: None,
            })
        }
        Err(err) => {
            if let Some(reason) = classify_sandbox_trap(&err) {
                Ok(WasmExecReport {
                    passed: false,
                    actual_result: None,
                    expected_result: req.expected,
                    fuel_consumed,
                    fuel_limit: req.fuel_limit,
                    elapsed_us: exec_us,
                    compile_us,
                    exec_us,
                    total_us,
                    trap_reason: Some(reason),
                })
            } else {
                Err(VerifierError::WasmRuntime {
                    message: err.to_string(),
                })
            }
        }
    }
}

fn validate_request(req: &WasmExecRequest) -> Result<(), VerifierError> {
    if req.wat_source.trim().is_empty() {
        return Err(VerifierError::InvalidRequest {
            reason: "wat_source must not be empty".to_owned(),
        });
    }
    if req.export_fn.trim().is_empty() {
        return Err(VerifierError::InvalidRequest {
            reason: "export_fn must not be empty".to_owned(),
        });
    }
    if req.args.len() > 4 {
        return Err(VerifierError::InvalidRequest {
            reason: format!(
                "unsupported argument count {}: Wasm sandbox supports 0..=4 i64 arguments",
                req.args.len()
            ),
        });
    }
    Ok(())
}

fn invoke_i64_export(
    instance: &Instance,
    store: &mut Store<StoreLimits>,
    export_fn: &str,
    args: &[i64],
) -> Result<wasmtime::Result<i64>, VerifierError> {
    let map_lookup_err = |err: wasmtime::Error| VerifierError::WasmRuntime {
        message: format!("failed to resolve export '{export_fn}': {err}"),
    };

    match args {
        [] => {
            let func = instance
                .get_typed_func::<(), i64>(&mut *store, export_fn)
                .map_err(map_lookup_err)?;
            Ok(func.call(store, ()))
        }
        [a0] => {
            let func = instance
                .get_typed_func::<i64, i64>(&mut *store, export_fn)
                .map_err(map_lookup_err)?;
            Ok(func.call(store, *a0))
        }
        [a0, a1] => {
            let func = instance
                .get_typed_func::<(i64, i64), i64>(&mut *store, export_fn)
                .map_err(map_lookup_err)?;
            Ok(func.call(store, (*a0, *a1)))
        }
        [a0, a1, a2] => {
            let func = instance
                .get_typed_func::<(i64, i64, i64), i64>(&mut *store, export_fn)
                .map_err(map_lookup_err)?;
            Ok(func.call(store, (*a0, *a1, *a2)))
        }
        [a0, a1, a2, a3] => {
            let func = instance
                .get_typed_func::<(i64, i64, i64, i64), i64>(&mut *store, export_fn)
                .map_err(map_lookup_err)?;
            Ok(func.call(store, (*a0, *a1, *a2, *a3)))
        }
        _ => Err(VerifierError::InvalidRequest {
            reason: format!(
                "unsupported argument count {}: Wasm sandbox supports 0..=4 i64 arguments",
                args.len()
            ),
        }),
    }
}

fn classify_sandbox_trap(err: &wasmtime::Error) -> Option<String> {
    if let Some(trap) = err.downcast_ref::<Trap>() {
        return Some(format_trap(*trap));
    }

    let detail = format!("{err:#}");
    let lower = detail.to_ascii_lowercase();
    let is_resource_limit = lower.contains("resource limit exceeded")
        || lower.contains("exceeds memory limits")
        || lower.contains("exceeds table limits")
        || lower.contains("forcing trap when growing memory")
        || lower.contains("forcing trap when growing table")
        || lower.contains("forcing a memory growth failure to be a trap")
        || lower.contains("forcing a table growth failure to be a trap")
        || lower.contains("memory growth exceeds")
        || lower.contains("memory maximum size exceeded")
        || lower.contains("exceeds the limit")
        || lower.contains("exceeds the per-instance limit")
        || lower.contains("exceeds the total tables limit");

    if is_resource_limit {
        Some(format!("ResourceLimitExceeded: {detail}"))
    } else {
        None
    }
}

fn build_trap_report(
    req: &WasmExecRequest,
    store: &Store<StoreLimits>,
    compile_us: u64,
    exec_start: Instant,
    trap_reason: String,
) -> WasmExecReport {
    let remaining_fuel = store.get_fuel().unwrap_or(0);
    let fuel_consumed = req.fuel_limit.saturating_sub(remaining_fuel);
    let exec_us = duration_to_micros(exec_start);
    WasmExecReport {
        passed: false,
        actual_result: None,
        expected_result: req.expected,
        fuel_consumed,
        fuel_limit: req.fuel_limit,
        elapsed_us: exec_us,
        compile_us,
        exec_us,
        total_us: compile_us.saturating_add(exec_us),
        trap_reason: Some(trap_reason),
    }
}

fn format_trap(trap: Trap) -> String {
    format!("{trap:?}: {trap}")
}

fn duration_to_micros(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX)
}

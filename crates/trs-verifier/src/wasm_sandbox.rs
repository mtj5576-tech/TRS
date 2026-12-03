use std::time::Instant;

use serde::{Deserialize, Serialize};
use trs_ir::AcceptancePredicate;
use wasmtime::{Config, Engine, Instance, Module, Store, Trap};

use crate::error::VerifierError;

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
    pub elapsed_us: u64,
    pub trap_reason: Option<String>,
}

/// Compiles WAT source and executes an exported `i64` function inside a Wasmtime fuel-metered
/// sandbox with zero host imports (zero ambient authority).
///
/// Supports `0..=4` `i64` parameters returning `i64`. Deterministic WebAssembly runtime traps
/// (including fuel exhaustion via [`Trap::OutOfFuel`]) are reported as `Ok(WasmExecReport)` with
/// `passed = false` and `trap_reason = Some(...)`.
pub fn run_wasm_sandbox(req: &WasmExecRequest) -> Result<WasmExecReport, VerifierError> {
    validate_request(req)?;

    let wasm_bytes = wat::parse_str(&req.wat_source).map_err(|err| VerifierError::WasmCompile {
        message: err.to_string(),
    })?;

    let mut config = Config::new();
    config.consume_fuel(true);

    let engine = Engine::new(&config).map_err(|err| VerifierError::WasmCompile {
        message: err.to_string(),
    })?;
    let module = Module::new(&engine, &wasm_bytes).map_err(|err| VerifierError::WasmCompile {
        message: err.to_string(),
    })?;

    let mut store = Store::new(&engine, ());
    store
        .set_fuel(req.fuel_limit)
        .map_err(|err| VerifierError::WasmRuntime {
            message: err.to_string(),
        })?;

    let start = Instant::now();

    // Pass an empty import slice to enforce strict zero-ambient-authority sandboxing.
    let instance = match Instance::new(&mut store, &module, &[]) {
        Ok(instance) => instance,
        Err(err) => {
            if let Some(trap) = err.downcast_ref::<Trap>() {
                return Ok(build_trap_report(req, &store, start, *trap));
            }
            return Err(VerifierError::WasmRuntime {
                message: err.to_string(),
            });
        }
    };

    let call_result = invoke_i64_export(&instance, &mut store, &req.export_fn, &req.args)?;

    let elapsed_us = duration_to_micros(start);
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
                elapsed_us,
                trap_reason: None,
            })
        }
        Err(err) => {
            if let Some(trap) = err.downcast_ref::<Trap>() {
                Ok(WasmExecReport {
                    passed: false,
                    actual_result: None,
                    expected_result: req.expected,
                    fuel_consumed,
                    fuel_limit: req.fuel_limit,
                    elapsed_us,
                    trap_reason: Some(format_trap(*trap)),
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
    store: &mut Store<()>,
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

fn build_trap_report(
    req: &WasmExecRequest,
    store: &Store<()>,
    start: Instant,
    trap: Trap,
) -> WasmExecReport {
    let remaining_fuel = store.get_fuel().unwrap_or(0);
    let fuel_consumed = req.fuel_limit.saturating_sub(remaining_fuel);
    WasmExecReport {
        passed: false,
        actual_result: None,
        expected_result: req.expected,
        fuel_consumed,
        fuel_limit: req.fuel_limit,
        elapsed_us: duration_to_micros(start),
        trap_reason: Some(format_trap(trap)),
    }
}

fn format_trap(trap: Trap) -> String {
    format!("{trap:?}: {trap}")
}

fn duration_to_micros(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX)
}

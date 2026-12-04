#![forbid(unsafe_code)]
//! `rate_guard`: zero-unsafe, overflow-proof multi-tenant token-bucket rate limiter.
//!
//! Refactored from `legacy_rate_limiter.py` via the TRS Intent Compiler pipeline:
//! - Pure zero-heap-allocation refill kernel (`compute_refill`) separated from the
//!   deterministic heap-backed tenant registry (`RateLimiter`).
//! - Exclusive `&mut self` core methods for lock-free deterministic execution, while
//!   `RateLimiter` automatically implements `Send + Sync` for external `Mutex`/`RwLock`
//!   thread-safe composition.
//! - Egglog-simplified 5-stage pipeline:
//!   `parse_input -> validate_schema -> normalize_data -> transform(rate_limit) -> serialize_output`.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;

/// Validated, normalized per-tenant token-bucket configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateConfig {
    /// Non-empty trimmed tenant identifier.
    pub tenant: String,
    /// Maximum token capacity of the bucket (must be `> 0`).
    pub capacity: u64,
    /// Token refill rate in tokens per second (must be `> 0`).
    pub rate_per_sec: u64,
    /// Configured burst allowance (must satisfy `0 < burst <= capacity`).
    pub burst: u64,
}

/// Structured error type for configuration parsing, registration, and rate-limit checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RateGuardError {
    /// Input configuration line is empty or contains only whitespace/delimiters.
    EmptyInput,
    /// A `key=value` segment is syntactically invalid.
    MalformedSegment(String),
    /// The same configuration key appears more than once in one line.
    DuplicateKey(String),
    /// An unrecognized configuration key was provided.
    UnknownKey(String),
    /// A required field (`tenant`, `cap`, or `rate`) is missing.
    MissingField(&'static str),
    /// A numeric field could not be parsed as an unsigned 64-bit integer.
    InvalidNumber {
        /// Field name (`cap`, `rate`, or `burst`).
        field: &'static str,
        /// Offending raw value text.
        value: String,
    },
    /// Tenant identifier is empty after trimming whitespace.
    EmptyTenant,
    /// Bucket capacity must be strictly greater than zero.
    InvalidCapacity,
    /// Refill rate per second must be strictly greater than zero.
    InvalidRate,
    /// Burst allowance must be strictly greater than zero.
    InvalidBurst,
    /// Burst allowance exceeds bucket capacity.
    BurstExceedsCapacity {
        /// Configured burst value.
        burst: u64,
        /// Configured capacity value.
        capacity: u64,
    },
    /// Request token cost must be strictly greater than zero.
    InvalidCost,
    /// Attempted to register a tenant identifier that already exists.
    DuplicateTenant(String),
    /// Attempted to check rate limit for an unregistered tenant.
    UnknownTenant(String),
}

impl fmt::Display for RateGuardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyInput => write!(f, "configuration line is empty"),
            Self::MalformedSegment(seg) => write!(f, "malformed config segment: '{seg}'"),
            Self::DuplicateKey(key) => write!(f, "duplicate config key: '{key}'"),
            Self::UnknownKey(key) => write!(f, "unknown config key: '{key}'"),
            Self::MissingField(field) => write!(f, "missing required field: '{field}'"),
            Self::InvalidNumber { field, value } => {
                write!(f, "invalid unsigned integer for '{field}': '{value}'")
            }
            Self::EmptyTenant => write!(f, "tenant identifier must not be empty"),
            Self::InvalidCapacity => write!(f, "capacity must be greater than zero"),
            Self::InvalidRate => write!(f, "rate_per_sec must be greater than zero"),
            Self::InvalidBurst => write!(f, "burst must be greater than zero"),
            Self::BurstExceedsCapacity { burst, capacity } => {
                write!(f, "burst ({burst}) exceeds capacity ({capacity})")
            }
            Self::InvalidCost => write!(f, "request cost must be greater than zero"),
            Self::DuplicateTenant(tenant) => {
                write!(f, "tenant '{tenant}' is already registered")
            }
            Self::UnknownTenant(tenant) => write!(f, "unknown tenant: '{tenant}'"),
        }
    }
}

impl Error for RateGuardError {}

/// Intermediate borrowed representation produced by Stage 1 (`parse_input`).
struct RawConfigFields<'a> {
    tenant: Option<&'a str>,
    cap: Option<&'a str>,
    rate: Option<&'a str>,
    burst: Option<&'a str>,
}

/// Stage 1 (`parse_input`): borrow-only semicolon `key=value` splitter.
fn parse_raw_fields(line: &str) -> Result<RawConfigFields<'_>, RateGuardError> {
    let trimmed = line.trim();
    let body = match trimmed.strip_suffix(';') {
        Some(prefix) => prefix.trim_end(),
        None => trimmed,
    };
    if body.is_empty() {
        return Err(RateGuardError::EmptyInput);
    }

    let mut raw = RawConfigFields {
        tenant: None,
        cap: None,
        rate: None,
        burst: None,
    };

    for segment in body.split(';') {
        let Some((k_raw, v_raw)) = segment.split_once('=') else {
            return Err(RateGuardError::MalformedSegment(segment.trim().to_owned()));
        };
        let key = k_raw.trim();
        let value = v_raw.trim();
        if key.is_empty() || value.contains('=') {
            return Err(RateGuardError::MalformedSegment(segment.trim().to_owned()));
        }

        let slot = match key {
            "tenant" => &mut raw.tenant,
            "cap" => &mut raw.cap,
            "rate" => &mut raw.rate,
            "burst" => &mut raw.burst,
            other => return Err(RateGuardError::UnknownKey(other.to_owned())),
        };

        if slot.is_some() {
            return Err(RateGuardError::DuplicateKey(key.to_owned()));
        }
        *slot = Some(value);
    }

    Ok(raw)
}

/// Intermediate validated values produced by Stage 2 (`validate_schema`).
struct ValidatedFields<'a> {
    tenant: &'a str,
    capacity: u64,
    rate_per_sec: u64,
    burst: Option<u64>,
}

fn parse_u64_field(field: &'static str, raw: &str) -> Result<u64, RateGuardError> {
    raw.parse::<u64>()
        .map_err(|_| RateGuardError::InvalidNumber {
            field,
            value: raw.to_owned(),
        })
}

/// Stage 2 (`validate_schema`): enforce presence, numeric domains, and positive invariants.
fn validate_raw_fields(raw: RawConfigFields<'_>) -> Result<ValidatedFields<'_>, RateGuardError> {
    let tenant = raw.tenant.ok_or(RateGuardError::MissingField("tenant"))?;
    if tenant.is_empty() {
        return Err(RateGuardError::EmptyTenant);
    }

    let cap_str = raw.cap.ok_or(RateGuardError::MissingField("cap"))?;
    let capacity = parse_u64_field("cap", cap_str)?;
    if capacity == 0 {
        return Err(RateGuardError::InvalidCapacity);
    }

    let rate_str = raw.rate.ok_or(RateGuardError::MissingField("rate"))?;
    let rate_per_sec = parse_u64_field("rate", rate_str)?;
    if rate_per_sec == 0 {
        return Err(RateGuardError::InvalidRate);
    }

    let burst = match raw.burst {
        Some(burst_str) => {
            let parsed = parse_u64_field("burst", burst_str)?;
            if parsed == 0 {
                return Err(RateGuardError::InvalidBurst);
            }
            if parsed > capacity {
                return Err(RateGuardError::BurstExceedsCapacity {
                    burst: parsed,
                    capacity,
                });
            }
            Some(parsed)
        }
        None => None,
    };

    Ok(ValidatedFields {
        tenant,
        capacity,
        rate_per_sec,
        burst,
    })
}

/// Stage 3 (`normalize_data`): materialize canonical `RateConfig` with defaulted `burst`.
fn normalize_config(validated: ValidatedFields<'_>) -> RateConfig {
    let burst = match validated.burst {
        Some(explicit) => explicit,
        None => validated.capacity,
    };
    RateConfig {
        tenant: validated.tenant.to_owned(),
        capacity: validated.capacity,
        rate_per_sec: validated.rate_per_sec,
        burst,
    }
}

/// Parses, validates, and normalizes a semicolon-delimited tenant configuration line.
///
/// Expected format: `"tenant=acme;cap=100;rate=10;burst=20"` (`burst` is optional and
/// defaults to `cap`, preserving legacy behavior while rejecting malformed or zero-valued
/// configurations).
///
/// # Errors
/// Returns a structured [`RateGuardError`] when the line is empty, malformed, contains
/// duplicate or unknown keys, misses required fields, has invalid numeric values, or
/// violates positivity / `burst <= capacity` invariants.
pub fn parse_config_line(line: &str) -> Result<RateConfig, RateGuardError> {
    let raw = parse_raw_fields(line)?;
    let validated = validate_raw_fields(raw)?;
    Ok(normalize_config(validated))
}

/// Pure, zero-heap-allocation token-bucket refill computation.
///
/// Computes `min(capacity, current + floor((elapsed_ms * rate_per_sec) / 1000))`
/// using widened `u128` arithmetic so no combination of `u64` inputs can overflow or panic.
/// Always satisfies `result <= capacity`.
#[must_use]
pub const fn compute_refill(
    current: u64,
    capacity: u64,
    elapsed_ms: u64,
    rate_per_sec: u64,
) -> u64 {
    // Max product is (2^64 - 1)^2 < 2^128 - 1, so u128 multiplication never overflows.
    let added_u128 = ((elapsed_ms as u128) * (rate_per_sec as u128)) / 1000;
    let total_u128 = (current as u128).saturating_add(added_u128);
    let cap_u128 = capacity as u128;
    let clamped = if total_u128 < cap_u128 {
        total_u128
    } else {
        cap_u128
    };
    clamped as u64
}

/// Per-tenant mutable bucket state stored inside [`RateLimiter`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct TenantState {
    capacity: u64,
    rate_per_sec: u64,
    tokens: u64,
    last_ms: Option<u64>,
}

/// Deterministic multi-tenant token-bucket rate limiter.
///
/// - Uses a `BTreeMap` for deterministic ordering and zero-allocation `&str` lookups on the
///   [`RateLimiter::allow`] hot path.
/// - Takes `&mut self` for deterministic single-writer updates with zero internal locking
///   overhead, while automatically implementing `Send + Sync` so multi-threaded callers can
///   wrap it in `std::sync::Mutex` or `RwLock` when shared mutable access is needed.
#[derive(Debug, Clone, Default)]
pub struct RateLimiter {
    tenants: BTreeMap<String, TenantState>,
}

impl RateLimiter {
    /// Creates an empty [`RateLimiter`] with no registered tenants.
    #[must_use]
    pub fn new() -> Self {
        Self {
            tenants: BTreeMap::new(),
        }
    }

    /// Registers a new tenant with validated configuration.
    ///
    /// Rejects invalid configurations and duplicate tenant identifiers instead of silently
    /// overwriting existing state.
    ///
    /// # Errors
    /// Returns [`RateGuardError`] if `cfg` violates any validation invariant or if the
    /// tenant is already registered.
    pub fn register(&mut self, cfg: RateConfig) -> Result<(), RateGuardError> {
        let trimmed = cfg.tenant.trim();
        if trimmed.is_empty() {
            return Err(RateGuardError::EmptyTenant);
        }
        if cfg.capacity == 0 {
            return Err(RateGuardError::InvalidCapacity);
        }
        if cfg.rate_per_sec == 0 {
            return Err(RateGuardError::InvalidRate);
        }
        if cfg.burst == 0 {
            return Err(RateGuardError::InvalidBurst);
        }
        if cfg.burst > cfg.capacity {
            return Err(RateGuardError::BurstExceedsCapacity {
                burst: cfg.burst,
                capacity: cfg.capacity,
            });
        }
        if self.tenants.contains_key(trimmed) {
            return Err(RateGuardError::DuplicateTenant(trimmed.to_owned()));
        }

        let key = if trimmed.len() == cfg.tenant.len() {
            cfg.tenant
        } else {
            trimmed.to_owned()
        };

        let state = TenantState {
            capacity: cfg.capacity,
            rate_per_sec: cfg.rate_per_sec,
            tokens: cfg.capacity,
            last_ms: None,
        };
        let _ = self.tenants.insert(key, state);
        Ok(())
    }

    /// Evaluates whether a tenant request of `cost` tokens at timestamp `now_ms` is allowed.
    ///
    /// - Performs zero heap allocations on the success path.
    /// - Clamps negative clock skew (`now_ms < last_ms`) to `elapsed_ms = 0` without
    ///   draining tokens or retreating the high-water timestamp.
    /// - Uses overflow-proof [`compute_refill`] for token replenishment.
    ///
    /// # Errors
    /// Returns [`RateGuardError::InvalidCost`] if `cost == 0`, or
    /// [`RateGuardError::UnknownTenant`] if `tenant` is not registered.
    pub fn allow(&mut self, tenant: &str, now_ms: u64, cost: u64) -> Result<bool, RateGuardError> {
        if cost == 0 {
            return Err(RateGuardError::InvalidCost);
        }
        let Some(state) = self.tenants.get_mut(tenant) else {
            return Err(RateGuardError::UnknownTenant(tenant.to_owned()));
        };

        let (elapsed_ms, next_last_ms) = match state.last_ms {
            Some(prev_ms) => (now_ms.saturating_sub(prev_ms), prev_ms.max(now_ms)),
            None => (0, now_ms),
        };

        let refilled = compute_refill(state.tokens, state.capacity, elapsed_ms, state.rate_per_sec);
        state.last_ms = Some(next_last_ms);

        if refilled >= cost {
            state.tokens = refilled - cost;
            Ok(true)
        } else {
            state.tokens = refilled;
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limiter_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<RateLimiter>();
        assert_send_sync::<RateConfig>();
        assert_send_sync::<RateGuardError>();
    }

    #[test]
    fn compute_refill_standard_example() {
        assert_eq!(compute_refill(10, 100, 2500, 20), 60);
    }

    #[test]
    fn compute_refill_caps_at_capacity_and_prevents_overflow() {
        assert_eq!(compute_refill(90, 100, 2500, 20), 100);
        assert_eq!(compute_refill(150, 100, 0, 20), 100);
        assert_eq!(compute_refill(0, 0, 1000, 100), 0);
        assert_eq!(compute_refill(10, 100, u64::MAX, u64::MAX), 100);
        assert_eq!(
            compute_refill(u64::MAX, u64::MAX, u64::MAX, u64::MAX),
            u64::MAX
        );
        assert_eq!(compute_refill(0, u64::MAX, u64::MAX, 1000), u64::MAX);
    }

    #[test]
    fn compute_refill_bounded_invariant_sweep() {
        let caps = [0_u64, 1, 10, 100, 10_000, u64::MAX / 2, u64::MAX];
        let currents = [0_u64, 1, 10, 100, 500, u64::MAX];
        let elapsed_vals = [0_u64, 1, 500, 1000, 2500, 1_000_000, u64::MAX];
        let rates = [0_u64, 1, 10, 20, 1000, u64::MAX];

        for &cap in &caps {
            for &cur in &currents {
                for &el in &elapsed_vals {
                    for &rate in &rates {
                        let out = compute_refill(cur, cap, el, rate);
                        assert!(out <= cap);
                        if cur <= cap {
                            assert!(out >= cur);
                        }
                        // Idempotence when elapsed_ms == 0
                        assert_eq!(compute_refill(out, cap, 0, rate), out);
                    }
                }
            }
        }
    }

    #[test]
    fn parse_config_line_valid_full_and_default_burst() -> Result<(), RateGuardError> {
        let full = parse_config_line("tenant=acme;cap=100;rate=10;burst=20")?;
        assert_eq!(
            full,
            RateConfig {
                tenant: "acme".to_owned(),
                capacity: 100,
                rate_per_sec: 10,
                burst: 20,
            }
        );

        let defaulted = parse_config_line("  tenant = beta ; cap = 50 ; rate = 5 ; ")?;
        assert_eq!(
            defaulted,
            RateConfig {
                tenant: "beta".to_owned(),
                capacity: 50,
                rate_per_sec: 5,
                burst: 50,
            }
        );
        Ok(())
    }

    #[test]
    fn parse_config_line_rejects_malformed_and_invalid_inputs() {
        assert_eq!(parse_config_line(""), Err(RateGuardError::EmptyInput));
        assert_eq!(parse_config_line("   ;  "), Err(RateGuardError::EmptyInput));
        assert_eq!(
            parse_config_line("tenant=acme;broken;cap=10;rate=1"),
            Err(RateGuardError::MalformedSegment("broken".to_owned()))
        );
        assert_eq!(
            parse_config_line("tenant=a=b;cap=10;rate=1"),
            Err(RateGuardError::MalformedSegment("tenant=a=b".to_owned()))
        );
        assert_eq!(
            parse_config_line("tenant=acme;tenant=other;cap=10;rate=1"),
            Err(RateGuardError::DuplicateKey("tenant".to_owned()))
        );
        assert_eq!(
            parse_config_line("tenant=acme;cap=10;rate=1;extra=5"),
            Err(RateGuardError::UnknownKey("extra".to_owned()))
        );
        assert_eq!(
            parse_config_line("cap=10;rate=1"),
            Err(RateGuardError::MissingField("tenant"))
        );
        assert_eq!(
            parse_config_line("tenant=;cap=10;rate=1"),
            Err(RateGuardError::EmptyTenant)
        );
        assert_eq!(
            parse_config_line("tenant=acme;cap=0;rate=1"),
            Err(RateGuardError::InvalidCapacity)
        );
        assert_eq!(
            parse_config_line("tenant=acme;cap=10;rate=0"),
            Err(RateGuardError::InvalidRate)
        );
        assert_eq!(
            parse_config_line("tenant=acme;cap=10;rate=1;burst=0"),
            Err(RateGuardError::InvalidBurst)
        );
        assert_eq!(
            parse_config_line("tenant=acme;cap=10;rate=1;burst=20"),
            Err(RateGuardError::BurstExceedsCapacity {
                burst: 20,
                capacity: 10,
            })
        );
        assert_eq!(
            parse_config_line("tenant=acme;cap=-5;rate=1"),
            Err(RateGuardError::InvalidNumber {
                field: "cap",
                value: "-5".to_owned(),
            })
        );
    }

    #[test]
    fn register_rejects_duplicates_and_invalid_structs() -> Result<(), RateGuardError> {
        let mut rl = RateLimiter::new();
        let cfg = parse_config_line("tenant=acme;cap=100;rate=10;burst=20")?;
        rl.register(cfg.clone())?;
        assert_eq!(
            rl.register(cfg),
            Err(RateGuardError::DuplicateTenant("acme".to_owned()))
        );
        assert_eq!(
            rl.register(RateConfig {
                tenant: "   ".to_owned(),
                capacity: 10,
                rate_per_sec: 1,
                burst: 10,
            }),
            Err(RateGuardError::EmptyTenant)
        );
        assert_eq!(
            rl.register(RateConfig {
                tenant: "bad_cap".to_owned(),
                capacity: 0,
                rate_per_sec: 1,
                burst: 1,
            }),
            Err(RateGuardError::InvalidCapacity)
        );
        assert_eq!(
            rl.register(RateConfig {
                tenant: "bad_rate".to_owned(),
                capacity: 10,
                rate_per_sec: 0,
                burst: 1,
            }),
            Err(RateGuardError::InvalidRate)
        );
        assert_eq!(
            rl.register(RateConfig {
                tenant: "bad_burst".to_owned(),
                capacity: 10,
                rate_per_sec: 1,
                burst: 11,
            }),
            Err(RateGuardError::BurstExceedsCapacity {
                burst: 11,
                capacity: 10,
            })
        );
        Ok(())
    }

    #[test]
    fn allow_enforces_refill_clock_skew_and_overflow_safety() -> Result<(), RateGuardError> {
        let mut rl = RateLimiter::new();
        let cfg = parse_config_line("tenant=acme;cap=100;rate=20;burst=100")?;
        rl.register(cfg)?;

        // Consume 90 tokens at t=1000 -> 10 remaining
        assert!(rl.allow("acme", 1000, 90)?);
        // Request 20 tokens immediately -> denied (10 < 20)
        assert!(!rl.allow("acme", 1000, 20)?);

        // Negative clock skew (t=500 < 1000) must NOT drain tokens below 10
        assert!(rl.allow("acme", 500, 5)?);
        // Now 5 tokens remain, last_ms stayed at 1000.
        // At t=3500 (elapsed 2500ms from 1000), refill = (2500 * 20) / 1000 = 50 -> 55 tokens
        assert!(rl.allow("acme", 3500, 55)?);
        assert!(!rl.allow("acme", 3500, 1)?);

        // Huge timestamp jump must not overflow and must cap at capacity (100)
        assert!(rl.allow("acme", u64::MAX, 100)?);
        assert!(!rl.allow("acme", u64::MAX, 1)?);
        Ok(())
    }

    #[test]
    fn allow_rejects_zero_cost_and_unknown_tenant() -> Result<(), RateGuardError> {
        let mut rl = RateLimiter::new();
        rl.register(parse_config_line("tenant=acme;cap=10;rate=1")?)?;

        assert_eq!(rl.allow("acme", 1000, 0), Err(RateGuardError::InvalidCost));
        assert_eq!(
            rl.allow("ghost", 1000, 1),
            Err(RateGuardError::UnknownTenant("ghost".to_owned()))
        );
        Ok(())
    }

    #[test]
    fn concurrent_mutex_composition_works_across_threads() -> Result<(), RateGuardError> {
        use std::sync::{Arc, Mutex};
        use std::thread;

        let mut rl = RateLimiter::new();
        rl.register(parse_config_line("tenant=shared;cap=10;rate=1")?)?;
        let shared = Arc::new(Mutex::new(rl));

        let mut handles = Vec::new();
        for _ in 0..4 {
            let cloned = Arc::clone(&shared);
            handles.push(thread::spawn(move || -> usize {
                let mut granted = 0usize;
                for _ in 0..5 {
                    let allowed = match cloned.lock() {
                        Ok(mut guard) => matches!(guard.allow("shared", 1000, 1), Ok(true)),
                        Err(_) => false,
                    };
                    if allowed {
                        granted += 1;
                    }
                }
                granted
            }));
        }

        let mut total_granted = 0usize;
        for handle in handles {
            if let Ok(count) = handle.join() {
                total_granted += count;
            }
        }
        assert_eq!(total_granted, 10);
        Ok(())
    }

    #[test]
    fn error_display_messages_are_non_empty() {
        let samples = [
            RateGuardError::EmptyInput,
            RateGuardError::MalformedSegment("x".to_owned()),
            RateGuardError::DuplicateKey("cap".to_owned()),
            RateGuardError::UnknownKey("foo".to_owned()),
            RateGuardError::MissingField("tenant"),
            RateGuardError::InvalidNumber {
                field: "cap",
                value: "abc".to_owned(),
            },
            RateGuardError::EmptyTenant,
            RateGuardError::InvalidCapacity,
            RateGuardError::InvalidRate,
            RateGuardError::InvalidBurst,
            RateGuardError::BurstExceedsCapacity {
                burst: 20,
                capacity: 10,
            },
            RateGuardError::InvalidCost,
            RateGuardError::DuplicateTenant("acme".to_owned()),
            RateGuardError::UnknownTenant("acme".to_owned()),
        ];
        for err in &samples {
            assert!(!err.to_string().is_empty());
        }
    }

    #[test]
    fn deterministic_multi_tenant_isolation() -> Result<(), RateGuardError> {
        let mut rl_a = RateLimiter::new();
        let mut rl_b = RateLimiter::new();

        let cfg1 = parse_config_line("tenant=alpha;cap=50;rate=10;burst=25")?;
        let cfg2 = parse_config_line("tenant=beta;cap=20;rate=5;burst=10")?;

        rl_a.register(cfg1.clone())?;
        rl_a.register(cfg2.clone())?;

        // Reverse registration order must yield identical per-tenant outcomes
        rl_b.register(cfg2)?;
        rl_b.register(cfg1)?;

        let seq = [
            ("alpha", 100_u64, 40_u64, true),
            ("beta", 100, 20, true),
            ("alpha", 100, 15, false),
            ("beta", 100, 1, false),
            ("alpha", 1100, 20, true),
            ("beta", 2100, 10, true),
        ];

        for &(tenant, ts, cost, expected) in &seq {
            assert_eq!(rl_a.allow(tenant, ts, cost)?, expected);
            assert_eq!(rl_b.allow(tenant, ts, cost)?, expected);
        }
        Ok(())
    }

    #[test]
    fn parse_config_line_u64_bounds_and_missing_fields() -> Result<(), RateGuardError> {
        let max_cfg =
            parse_config_line("tenant=huge;cap=18446744073709551615;rate=18446744073709551615")?;
        assert_eq!(max_cfg.capacity, u64::MAX);
        assert_eq!(max_cfg.rate_per_sec, u64::MAX);
        assert_eq!(max_cfg.burst, u64::MAX);

        assert_eq!(
            parse_config_line("tenant=huge;cap=18446744073709551616;rate=1"),
            Err(RateGuardError::InvalidNumber {
                field: "cap",
                value: "18446744073709551616".to_owned(),
            })
        );
        assert_eq!(
            parse_config_line("tenant=acme;rate=10"),
            Err(RateGuardError::MissingField("cap"))
        );
        assert_eq!(
            parse_config_line("tenant=acme;cap=10"),
            Err(RateGuardError::MissingField("rate"))
        );
        Ok(())
    }
}

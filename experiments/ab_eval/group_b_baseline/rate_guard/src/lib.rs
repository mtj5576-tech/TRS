//! `rate_guard`: minimal, overflow-safe, zero-unsafe multi-tenant token-bucket rate limiter.
//!
//! # Architecture
//!
//! - **Pure zero-allocation core**: [`compute_refill`] performs register-only 128-bit saturating
//!   arithmetic with zero heap allocations and no overflow traps.
//! - **Deterministic single-threaded state machine**: [`RateLimiter`] stores arbitrary tenants in
//!   a `BTreeMap` (control-plane allocation only) while keeping the `allow` hot path allocation-free
//!   and lock-free.
//! - **Explicit concurrent wrapper**: [`ConcurrentRateLimiter`] provides `Send + Sync` shared
//!   mutable access via `Mutex<RateLimiter>` with structured poison-error handling.
//! - **Simplified 5-stage pipeline**: parse -> normalize -> validate -> rate-limit transform ->
//!   serialize (redundant idempotent passes removed).
//!
//! # Example
//!
//! ```
//! use rate_guard::{RateGuardError, RateLimiter, compute_refill, parse_config_line};
//!
//! fn main() -> Result<(), RateGuardError> {
//!     assert_eq!(compute_refill(10, 100, 2500, 20), 60);
//!
//!     let cfg = parse_config_line("tenant=acme;cap=100;rate=20;burst=20")?;
//!     let mut limiter = RateLimiter::new();
//!     limiter.register(cfg)?;
//!
//!     assert!(limiter.allow("acme", 1000, 90)?);
//!     assert!(!limiter.allow("acme", 1000, 20)?);
//!     assert!(limiter.allow("acme", 3500, 60)?);
//!     Ok(())
//! }
//! ```

#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

mod concurrent;
mod config;
mod error;
mod limiter;

pub use concurrent::ConcurrentRateLimiter;
pub use config::{
    RateConfig, normalize_config, parse_config_line, serialize_config, validate_config,
};
pub use error::RateGuardError;
pub use limiter::{RateLimiter, compute_refill};

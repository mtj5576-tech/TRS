use std::collections::BTreeMap;
use std::fmt::Write;

use crate::config::{RateConfig, normalize_config, validate_config};
use crate::error::RateGuardError;

const MILLIS_PER_SEC: u128 = 1_000;

/// Pure, zero-heap-allocation token-bucket refill computation.
///
/// Computes `min(capacity, min(current, capacity) + floor((elapsed_ms * rate_per_sec) / 1000))`
/// using 128-bit intermediate arithmetic so arbitrarily large `elapsed_ms` or `rate_per_sec`
/// values saturate cleanly at `capacity` without overflowing.
///
/// Re-evaluating at zero elapsed time (`elapsed_ms == 0`) is strictly idempotent.
#[must_use]
pub fn compute_refill(current: u64, capacity: u64, elapsed_ms: u64, rate_per_sec: u64) -> u64 {
    compute_refill_with_carry(current, capacity, elapsed_ms, rate_per_sec, 0).0
}

/// Internal zero-allocation refill helper that preserves fractional sub-token accrual
/// (`carry_milli_tokens` in `0..1000`) to prevent high-frequency polling starvation.
#[inline]
fn compute_refill_with_carry(
    current: u64,
    capacity: u64,
    elapsed_ms: u64,
    rate_per_sec: u64,
    carry_milli_tokens: u64,
) -> (u64, u64) {
    let base = current.min(capacity);
    if base == capacity {
        return (capacity, 0);
    }

    let carry = carry_milli_tokens.min(999);
    if elapsed_ms == 0 || rate_per_sec == 0 {
        return (base, carry);
    }

    let headroom = capacity - base;
    // Maximum product is (u64::MAX)^2 + 999 = 2^128 - 2^65 + 1000 < u128::MAX.
    let total_milli = u128::from(elapsed_ms) * u128::from(rate_per_sec) + u128::from(carry);
    let added = total_milli / MILLIS_PER_SEC;

    if added >= u128::from(headroom) {
        (capacity, 0)
    } else {
        let gain = u64::try_from(added).unwrap_or(headroom);
        let next_carry = u64::try_from(total_milli % MILLIS_PER_SEC).unwrap_or(0);
        (base + gain, next_carry)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TenantState {
    config: RateConfig,
    tokens: u64,
    carry_milli_tokens: u64,
    last_ms: Option<u64>,
}

impl TenantState {
    fn new(config: RateConfig) -> Self {
        let tokens = config.capacity;
        Self {
            config,
            tokens,
            carry_milli_tokens: 0,
            last_ms: None,
        }
    }

    /// Computes elapsed milliseconds since the monotonic watermark without ever rewinding
    /// or producing negative deltas on clock skew.
    #[inline]
    fn elapsed_since_watermark(&self, now_ms: u64) -> u64 {
        match self.last_ms {
            None => 0,
            Some(prev_ms) => now_ms.saturating_sub(prev_ms),
        }
    }

    /// Pure preview of available tokens at `now_ms` (idempotent, zero allocation).
    #[inline]
    fn preview_tokens(&self, now_ms: u64) -> u64 {
        let elapsed_ms = self.elapsed_since_watermark(now_ms);
        compute_refill_with_carry(
            self.tokens,
            self.config.capacity,
            elapsed_ms,
            self.config.rate_per_sec,
            self.carry_milli_tokens,
        )
        .0
    }

    /// Advances the bucket state to `now_ms` without rewinding on clock skew (zero allocation).
    #[inline]
    fn refill_to(&mut self, now_ms: u64) {
        match self.last_ms {
            None => {
                self.last_ms = Some(now_ms);
            }
            Some(prev_ms) => {
                if now_ms <= prev_ms {
                    // Clock skew or identical timestamp: never drain tokens or rewind watermark.
                    return;
                }
                let elapsed_ms = now_ms - prev_ms;
                let (next_tokens, next_carry) = compute_refill_with_carry(
                    self.tokens,
                    self.config.capacity,
                    elapsed_ms,
                    self.config.rate_per_sec,
                    self.carry_milli_tokens,
                );
                self.tokens = next_tokens;
                self.carry_milli_tokens = next_carry;
                self.last_ms = Some(now_ms);
            }
        }
    }
}

/// Deterministic, single-threaded multi-tenant token-bucket rate limiter.
///
/// # Architectural Tradeoffs
///
/// - **Control plane (`register`)**: dynamically allocates tenant storage in a `BTreeMap`
///   to support an unbounded set of tenants with deterministic lexicographical ordering.
/// - **Data plane (`allow`, `available_tokens`, `compute_refill`)**: performs zero heap
///   allocations on registered tenants by borrowing `&str` keys and mutating buckets in place.
/// - **Concurrency**: enforces single-threaded deterministic execution via `&mut self` with
///   zero locking overhead. For shared mutable access across threads, wrap with
///   [`crate::ConcurrentRateLimiter`].
#[derive(Debug, Clone, Default)]
pub struct RateLimiter {
    tenants: BTreeMap<String, TenantState>,
}

impl RateLimiter {
    /// Creates an empty [`RateLimiter`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            tenants: BTreeMap::new(),
        }
    }

    /// Validates, normalizes, and registers a new tenant bucket.
    ///
    /// Does not silently overwrite an existing tenant.
    ///
    /// # Errors
    ///
    /// Returns a [`RateGuardError`] if `cfg` fails validation or if `cfg.tenant` is already
    /// registered.
    pub fn register(&mut self, cfg: RateConfig) -> Result<(), RateGuardError> {
        let normalized = normalize_config(cfg);
        validate_config(&normalized)?;

        if self.tenants.contains_key(&normalized.tenant) {
            return Err(RateGuardError::DuplicateTenant {
                tenant: normalized.tenant,
            });
        }

        let key = normalized.tenant.clone();
        self.tenants.insert(key, TenantState::new(normalized));
        Ok(())
    }

    /// Evaluates whether a tenant can consume `cost` tokens at timestamp `now_ms`.
    ///
    /// Hot path for registered tenants performs zero heap allocations.
    /// Negative clock skew (`now_ms < last_ms`) is clamped to zero elapsed time so tokens
    /// never drain and the monotonic timestamp watermark never rewinds.
    ///
    /// # Errors
    ///
    /// Returns:
    /// - [`RateGuardError::ZeroCost`] if `cost == 0`;
    /// - [`RateGuardError::TenantNotFound`] if `tenant` has not been registered.
    pub fn allow(&mut self, tenant: &str, now_ms: u64, cost: u64) -> Result<bool, RateGuardError> {
        if cost == 0 {
            return Err(RateGuardError::ZeroCost);
        }

        let Some(state) = self.tenants.get_mut(tenant) else {
            return Err(RateGuardError::TenantNotFound {
                tenant: tenant.to_owned(),
            });
        };

        state.refill_to(now_ms);
        if state.tokens >= cost {
            state.tokens -= cost;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Returns the tokens that would be available for `tenant` at `now_ms` without mutating state.
    ///
    /// # Errors
    ///
    /// Returns [`RateGuardError::TenantNotFound`] if `tenant` is not registered.
    pub fn available_tokens(&self, tenant: &str, now_ms: u64) -> Result<u64, RateGuardError> {
        let Some(state) = self.tenants.get(tenant) else {
            return Err(RateGuardError::TenantNotFound {
                tenant: tenant.to_owned(),
            });
        };
        Ok(state.preview_tokens(now_ms))
    }

    /// Returns the stored configuration for `tenant`, if registered.
    #[must_use]
    pub fn config(&self, tenant: &str) -> Option<&RateConfig> {
        self.tenants.get(tenant).map(|state| &state.config)
    }

    /// Returns the number of registered tenants.
    #[must_use]
    pub fn tenant_count(&self) -> usize {
        self.tenants.len()
    }

    /// Deterministically serializes all registered tenant states in lexicographical tenant order.
    #[must_use]
    pub fn serialize_state(&self) -> String {
        let mut out = String::new();
        for (idx, state) in self.tenants.values().enumerate() {
            if idx > 0 {
                out.push('\n');
            }
            let last_ms = state.last_ms.unwrap_or(0);
            let _ = write!(
                out,
                "{};tokens={};last_ms={}",
                state.config, state.tokens, last_ms
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carry_resets_when_bucket_reaches_capacity() {
        // 1 token remaining to capacity, rate = 10/sec, 150ms => +1.5 tokens => hits capacity, carry resets to 0.
        let (tokens, carry) = compute_refill_with_carry(9, 10, 150, 10, 0);
        assert_eq!(tokens, 10);
        assert_eq!(carry, 0);
    }

    #[test]
    fn carry_accumulates_sub_token_progress_accurately() {
        let (tokens1, carry1) = compute_refill_with_carry(0, 10, 40, 10, 0);
        assert_eq!((tokens1, carry1), (0, 400));

        let (tokens2, carry2) = compute_refill_with_carry(tokens1, 10, 70, 10, carry1);
        assert_eq!((tokens2, carry2), (1, 100));
    }

    #[test]
    fn carry_with_max_u64_inputs_never_overflows() {
        let (tokens, carry) = compute_refill_with_carry(0, u64::MAX, u64::MAX, u64::MAX, 999);
        assert_eq!((tokens, carry), (u64::MAX, 0));
    }
}

use std::sync::Mutex;

use crate::config::RateConfig;
use crate::error::RateGuardError;
use crate::limiter::RateLimiter;

/// Thread-safe shared-mutable wrapper around [`RateLimiter`].
///
/// Resolves the contradiction between single-threaded determinism and cross-thread shared
/// mutable access by keeping [`RateLimiter`] lock-free and deterministic, while providing
/// explicit mutex-serialized concurrent access (`Send + Sync`) here.
///
/// Note: when multiple threads invoke [`Self::allow`] concurrently, final token outcomes
/// depend on OS lock acquisition order rather than single-threaded determinism.
#[derive(Debug, Default)]
pub struct ConcurrentRateLimiter {
    inner: Mutex<RateLimiter>,
}

impl ConcurrentRateLimiter {
    /// Creates an empty [`ConcurrentRateLimiter`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(RateLimiter::new()),
        }
    }

    /// Wraps an existing [`RateLimiter`] for synchronized cross-thread sharing.
    #[must_use]
    pub fn from_limiter(limiter: RateLimiter) -> Self {
        Self {
            inner: Mutex::new(limiter),
        }
    }

    /// Validates and registers a new tenant bucket under exclusive mutex synchronization.
    ///
    /// # Errors
    ///
    /// Returns [`RateGuardError::LockPoisoned`] if the lock is poisoned, or any
    /// validation/registration error returned by [`RateLimiter::register`].
    pub fn register(&self, cfg: RateConfig) -> Result<(), RateGuardError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| RateGuardError::LockPoisoned)?;
        guard.register(cfg)
    }

    /// Synchronously checks and debits `cost` tokens for `tenant` at `now_ms`.
    ///
    /// # Errors
    ///
    /// Returns [`RateGuardError::LockPoisoned`] if the lock is poisoned, or any error
    /// returned by [`RateLimiter::allow`].
    pub fn allow(&self, tenant: &str, now_ms: u64, cost: u64) -> Result<bool, RateGuardError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| RateGuardError::LockPoisoned)?;
        guard.allow(tenant, now_ms, cost)
    }

    /// Returns a read-only preview of available tokens for `tenant` at `now_ms`.
    ///
    /// # Errors
    ///
    /// Returns [`RateGuardError::LockPoisoned`] if the lock is poisoned, or
    /// [`RateGuardError::TenantNotFound`] if `tenant` is not registered.
    pub fn available_tokens(&self, tenant: &str, now_ms: u64) -> Result<u64, RateGuardError> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| RateGuardError::LockPoisoned)?;
        guard.available_tokens(tenant, now_ms)
    }

    /// Deterministically serializes the current snapshot of all registered tenant states.
    ///
    /// # Errors
    ///
    /// Returns [`RateGuardError::LockPoisoned`] if the lock is poisoned.
    pub fn serialize_state(&self) -> Result<String, RateGuardError> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| RateGuardError::LockPoisoned)?;
        Ok(guard.serialize_state())
    }
}

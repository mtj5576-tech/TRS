use std::error::Error;
use std::fmt;

/// Structured errors returned by configuration parsing, validation, and rate-limiting operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RateGuardError {
    /// Input configuration line was empty or whitespace-only.
    EmptyConfig,
    /// A semicolon-delimited config entry was empty or did not contain exactly one `=`.
    MalformedEntry {
        /// The offending segment text.
        entry: String,
    },
    /// A configuration key appeared more than once on the same line.
    DuplicateKey {
        /// The repeated key name.
        key: String,
    },
    /// An unrecognized configuration key was supplied.
    UnknownKey {
        /// The unrecognized key name.
        key: String,
    },
    /// A mandatory configuration field was absent.
    MissingField {
        /// Canonical field name (`tenant`, `cap`, or `rate`).
        field: &'static str,
    },
    /// A numeric configuration field could not be parsed as an unsigned 64-bit integer.
    InvalidInteger {
        /// Canonical field name.
        field: &'static str,
        /// The unparseable value text.
        value: String,
    },
    /// The tenant identifier failed validation.
    InvalidTenant {
        /// Human-readable validation failure reason.
        reason: &'static str,
    },
    /// Bucket capacity must be strictly greater than zero.
    ZeroCapacity,
    /// Refill rate per second must be strictly greater than zero.
    ZeroRate,
    /// Attempted to register a tenant that is already present.
    DuplicateTenant {
        /// The duplicate tenant identifier.
        tenant: String,
    },
    /// Attempted to query or consume tokens for an unregistered tenant.
    TenantNotFound {
        /// The unknown tenant identifier.
        tenant: String,
    },
    /// Request cost must be strictly greater than zero.
    ZeroCost,
    /// An internal synchronization lock was poisoned by a panic in another thread.
    LockPoisoned,
}

impl fmt::Display for RateGuardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyConfig => write!(f, "configuration line is empty"),
            Self::MalformedEntry { entry } => {
                write!(f, "malformed configuration entry: '{entry}'")
            }
            Self::DuplicateKey { key } => {
                write!(f, "duplicate configuration key: '{key}'")
            }
            Self::UnknownKey { key } => {
                write!(f, "unknown configuration key: '{key}'")
            }
            Self::MissingField { field } => {
                write!(f, "missing required configuration field: '{field}'")
            }
            Self::InvalidInteger { field, value } => {
                write!(f, "invalid unsigned integer for field '{field}': '{value}'")
            }
            Self::InvalidTenant { reason } => {
                write!(f, "invalid tenant identifier: {reason}")
            }
            Self::ZeroCapacity => write!(f, "bucket capacity must be greater than zero"),
            Self::ZeroRate => write!(f, "refill rate_per_sec must be greater than zero"),
            Self::DuplicateTenant { tenant } => {
                write!(f, "tenant '{tenant}' is already registered")
            }
            Self::TenantNotFound { tenant } => {
                write!(f, "tenant '{tenant}' is not registered")
            }
            Self::ZeroCost => write!(f, "request cost must be greater than zero"),
            Self::LockPoisoned => write!(f, "concurrent rate limiter lock is poisoned"),
        }
    }
}

impl Error for RateGuardError {}

use std::fmt;

use crate::error::RateGuardError;

/// Validated per-tenant token-bucket configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateConfig {
    /// Unique tenant identifier.
    pub tenant: String,
    /// Maximum token capacity of the bucket (must be `> 0`).
    pub capacity: u64,
    /// Refill rate in tokens per second (must be `> 0`).
    pub rate_per_sec: u64,
    /// Configured burst hint (defaults to `capacity` when omitted from a config line).
    pub burst: u64,
}

impl fmt::Display for RateConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "tenant={};cap={};rate={};burst={}",
            self.tenant, self.capacity, self.rate_per_sec, self.burst
        )
    }
}

/// Intermediate unvalidated representation produced by stage 1 (`parse_raw_config`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct RawConfig {
    tenant: String,
    capacity: u64,
    rate_per_sec: u64,
    burst: Option<u64>,
}

/// Stage 1: Parse a semicolon-delimited `key=value` configuration line without silent overwrites.
fn parse_raw_config(line: &str) -> Result<RawConfig, RateGuardError> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err(RateGuardError::EmptyConfig);
    }

    let mut tenant: Option<String> = None;
    let mut capacity: Option<u64> = None;
    let mut rate_per_sec: Option<u64> = None;
    let mut burst: Option<u64> = None;

    for raw_segment in trimmed.split(';') {
        let segment = raw_segment.trim();
        if segment.is_empty() {
            return Err(RateGuardError::MalformedEntry {
                entry: raw_segment.to_owned(),
            });
        }

        let Some((raw_key, raw_value)) = segment.split_once('=') else {
            return Err(RateGuardError::MalformedEntry {
                entry: segment.to_owned(),
            });
        };

        if raw_value.contains('=') {
            return Err(RateGuardError::MalformedEntry {
                entry: segment.to_owned(),
            });
        }

        let key = raw_key.trim();
        let value = raw_value.trim();

        match key {
            "tenant" => {
                if tenant.is_some() {
                    return Err(RateGuardError::DuplicateKey {
                        key: key.to_owned(),
                    });
                }
                tenant = Some(value.to_owned());
            }
            "cap" => {
                if capacity.is_some() {
                    return Err(RateGuardError::DuplicateKey {
                        key: key.to_owned(),
                    });
                }
                capacity = Some(parse_u64_field("cap", value)?);
            }
            "rate" => {
                if rate_per_sec.is_some() {
                    return Err(RateGuardError::DuplicateKey {
                        key: key.to_owned(),
                    });
                }
                rate_per_sec = Some(parse_u64_field("rate", value)?);
            }
            "burst" => {
                if burst.is_some() {
                    return Err(RateGuardError::DuplicateKey {
                        key: key.to_owned(),
                    });
                }
                burst = Some(parse_u64_field("burst", value)?);
            }
            _ => {
                return Err(RateGuardError::UnknownKey {
                    key: key.to_owned(),
                });
            }
        }
    }

    let tenant = tenant.ok_or(RateGuardError::MissingField { field: "tenant" })?;
    let capacity = capacity.ok_or(RateGuardError::MissingField { field: "cap" })?;
    let rate_per_sec = rate_per_sec.ok_or(RateGuardError::MissingField { field: "rate" })?;

    Ok(RawConfig {
        tenant,
        capacity,
        rate_per_sec,
        burst,
    })
}

fn parse_u64_field(field: &'static str, value: &str) -> Result<u64, RateGuardError> {
    value
        .parse::<u64>()
        .map_err(|_| RateGuardError::InvalidInteger {
            field,
            value: value.to_owned(),
        })
}

/// Stage 2 (idempotent): Normalize a `RateConfig` into its canonical form.
///
/// Trims surrounding whitespace on `tenant`. Applying this function twice yields the
/// exact same result as applying it once.
#[must_use]
pub fn normalize_config(mut cfg: RateConfig) -> RateConfig {
    let trimmed = cfg.tenant.trim();
    if trimmed.len() != cfg.tenant.len() {
        cfg.tenant = trimmed.to_owned();
    }
    cfg
}

/// Stage 3 (idempotent): Validate all schema invariants on a `RateConfig`.
///
/// # Errors
///
/// Returns a structured [`RateGuardError`] if:
/// - `tenant` is empty, contains leading/trailing whitespace, contains delimiters (`;` or `=`),
///   or contains ASCII control characters;
/// - `capacity` is `0`;
/// - `rate_per_sec` is `0`.
pub fn validate_config(cfg: &RateConfig) -> Result<(), RateGuardError> {
    if cfg.tenant.is_empty() {
        return Err(RateGuardError::InvalidTenant {
            reason: "tenant identifier must not be empty",
        });
    }
    if cfg.tenant.trim() != cfg.tenant {
        return Err(RateGuardError::InvalidTenant {
            reason: "tenant identifier must be trimmed of surrounding whitespace",
        });
    }
    if cfg.tenant.contains(';') || cfg.tenant.contains('=') {
        return Err(RateGuardError::InvalidTenant {
            reason: "tenant identifier must not contain ';' or '='",
        });
    }
    if cfg.tenant.chars().any(char::is_control) {
        return Err(RateGuardError::InvalidTenant {
            reason: "tenant identifier must not contain control characters",
        });
    }
    if cfg.capacity == 0 {
        return Err(RateGuardError::ZeroCapacity);
    }
    if cfg.rate_per_sec == 0 {
        return Err(RateGuardError::ZeroRate);
    }
    Ok(())
}

/// Parses, normalizes, and validates a configuration line into a [`RateConfig`].
///
/// Expected format: `"tenant=acme;cap=100;rate=10;burst=20"` where `burst` is optional
/// and defaults to `cap`.
///
/// # Errors
///
/// Returns a [`RateGuardError`] if the line is empty, syntactically malformed, contains
/// duplicate or unknown keys, omits mandatory fields, has invalid integers, or violates
/// schema invariants (`tenant` empty/illegal, `capacity == 0`, or `rate_per_sec == 0`).
pub fn parse_config_line(line: &str) -> Result<RateConfig, RateGuardError> {
    let raw = parse_raw_config(line)?;
    let cfg = normalize_config(RateConfig {
        tenant: raw.tenant,
        capacity: raw.capacity,
        rate_per_sec: raw.rate_per_sec,
        burst: raw.burst.unwrap_or(raw.capacity),
    });
    validate_config(&cfg)?;
    Ok(cfg)
}

/// Stage 5: Deterministically serializes a [`RateConfig`] to its canonical line format.
///
/// For any valid `RateConfig`, `parse_config_line(&serialize_config(&cfg)) == Ok(cfg)`.
#[must_use]
pub fn serialize_config(cfg: &RateConfig) -> String {
    cfg.to_string()
}

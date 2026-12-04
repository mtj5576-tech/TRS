use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use rate_guard::{
    ConcurrentRateLimiter, RateConfig, RateGuardError, RateLimiter, compute_refill,
    normalize_config, parse_config_line, serialize_config, validate_config,
};

#[test]
fn parse_valid_config_lines_and_defaults() -> Result<(), RateGuardError> {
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

    let defaulted = parse_config_line("tenant=beta;cap=250;rate=50")?;
    assert_eq!(
        defaulted,
        RateConfig {
            tenant: "beta".to_owned(),
            capacity: 250,
            rate_per_sec: 50,
            burst: 250,
        }
    );

    let spaced = parse_config_line("  tenant = gamma ; cap = 10 ; rate = 5 ; burst = 2  ")?;
    assert_eq!(
        spaced,
        RateConfig {
            tenant: "gamma".to_owned(),
            capacity: 10,
            rate_per_sec: 5,
            burst: 2,
        }
    );

    // Round-trip serialization property.
    assert_eq!(parse_config_line(&serialize_config(&full))?, full);
    assert_eq!(parse_config_line(&serialize_config(&defaulted))?, defaulted);
    Ok(())
}

#[test]
fn parse_rejects_malformed_and_invalid_configs() {
    assert_eq!(parse_config_line(""), Err(RateGuardError::EmptyConfig));
    assert_eq!(
        parse_config_line("   \t\n "),
        Err(RateGuardError::EmptyConfig)
    );

    assert!(matches!(
        parse_config_line("tenant=acme;cap100;rate=10"),
        Err(RateGuardError::MalformedEntry { .. })
    ));
    assert!(matches!(
        parse_config_line("tenant=a=b;cap=100;rate=10"),
        Err(RateGuardError::MalformedEntry { .. })
    ));
    assert!(matches!(
        parse_config_line("tenant=acme;cap=100;rate=10;"),
        Err(RateGuardError::MalformedEntry { .. })
    ));
    assert!(matches!(
        parse_config_line("tenant=acme;;cap=100;rate=10"),
        Err(RateGuardError::MalformedEntry { .. })
    ));

    assert_eq!(
        parse_config_line("tenant=acme;cap=100;cap=200;rate=10"),
        Err(RateGuardError::DuplicateKey {
            key: "cap".to_owned()
        })
    );
    assert_eq!(
        parse_config_line("tenant=acme;cap=100;rate=10;extra=5"),
        Err(RateGuardError::UnknownKey {
            key: "extra".to_owned()
        })
    );
    assert_eq!(
        parse_config_line("cap=100;rate=10"),
        Err(RateGuardError::MissingField { field: "tenant" })
    );
    assert_eq!(
        parse_config_line("tenant=acme;rate=10"),
        Err(RateGuardError::MissingField { field: "cap" })
    );
    assert_eq!(
        parse_config_line("tenant=acme;cap=100"),
        Err(RateGuardError::MissingField { field: "rate" })
    );

    assert!(matches!(
        parse_config_line("tenant=acme;cap=-5;rate=10"),
        Err(RateGuardError::InvalidInteger { field: "cap", .. })
    ));
    assert!(matches!(
        parse_config_line("tenant=acme;cap=100;rate=abc"),
        Err(RateGuardError::InvalidInteger { field: "rate", .. })
    ));
    assert!(matches!(
        parse_config_line("tenant=acme;cap=99999999999999999999999;rate=10"),
        Err(RateGuardError::InvalidInteger { field: "cap", .. })
    ));

    assert!(matches!(
        parse_config_line("tenant=   ;cap=100;rate=10"),
        Err(RateGuardError::InvalidTenant { .. })
    ));
    assert_eq!(
        parse_config_line("tenant=acme;cap=0;rate=10"),
        Err(RateGuardError::ZeroCapacity)
    );
    assert_eq!(
        parse_config_line("tenant=acme;cap=100;rate=0"),
        Err(RateGuardError::ZeroRate)
    );
}

#[test]
fn pipeline_stages_are_idempotent() -> Result<(), RateGuardError> {
    let raw = RateConfig {
        tenant: "  acme  ".to_owned(),
        capacity: 100,
        rate_per_sec: 20,
        burst: 20,
    };
    let once = normalize_config(raw);
    let twice = normalize_config(once.clone());
    assert_eq!(once, twice);

    validate_config(&once)?;
    validate_config(&once)?;

    let r1 = compute_refill(10, 100, 0, 20);
    let r2 = compute_refill(r1, 100, 0, 20);
    assert_eq!(r1, r2);
    Ok(())
}

#[test]
fn compute_refill_exactness_and_overflow_safety() {
    // Primary benchmark contract test case.
    assert_eq!(compute_refill(10, 100, 2500, 20), 60);

    // Clamping at capacity.
    assert_eq!(compute_refill(90, 100, 2500, 20), 100);
    assert_eq!(compute_refill(150, 100, 0, 20), 100);
    assert_eq!(compute_refill(10, 0, 2500, 20), 0);

    // Zero elapsed or zero rate.
    assert_eq!(compute_refill(10, 100, 0, 20), 10);
    assert_eq!(compute_refill(10, 100, 2500, 0), 10);

    // Extreme u64 overflow hazards.
    assert_eq!(compute_refill(10, 100, u64::MAX, u64::MAX), 100);
    assert_eq!(compute_refill(0, u64::MAX, u64::MAX, 1000), u64::MAX);
    assert_eq!(compute_refill(0, u64::MAX, u64::MAX, u64::MAX), u64::MAX);
    assert_eq!(compute_refill(u64::MAX - 5, u64::MAX, 10_000, 10), u64::MAX);
}

#[test]
fn limiter_lifecycle_clock_skew_and_edge_cases() -> Result<(), RateGuardError> {
    let mut limiter = RateLimiter::new();
    let cfg = parse_config_line("tenant=acme;cap=100;rate=20;burst=20")?;
    limiter.register(cfg.clone())?;

    // Duplicate registration must fail without clobbering state.
    assert_eq!(
        limiter.register(cfg),
        Err(RateGuardError::DuplicateTenant {
            tenant: "acme".to_owned()
        })
    );

    // Zero cost rejected cleanly without mutating tokens.
    assert_eq!(
        limiter.allow("acme", 1000, 0),
        Err(RateGuardError::ZeroCost)
    );
    assert_eq!(limiter.available_tokens("acme", 1000)?, 100);

    // Unknown tenant rejected cleanly.
    assert_eq!(
        limiter.allow("missing", 1000, 1),
        Err(RateGuardError::TenantNotFound {
            tenant: "missing".to_owned()
        })
    );

    // Consume 90 tokens at t = 1000 -> 10 remaining.
    assert!(limiter.allow("acme", 1000, 90)?);
    assert_eq!(limiter.available_tokens("acme", 1000)?, 10);

    // Insufficient tokens -> denied without debit.
    assert!(!limiter.allow("acme", 1000, 11)?);
    assert_eq!(limiter.available_tokens("acme", 1000)?, 10);

    // Negative clock skew (t = 500 < 1000): tokens never drain, watermark does not rewind.
    assert!(!limiter.allow("acme", 500, 11)?);
    assert_eq!(limiter.available_tokens("acme", 500)?, 10);
    // Returning to t = 1000 must NOT manufacture free tokens from the skewed timestamp.
    assert_eq!(limiter.available_tokens("acme", 1000)?, 10);

    // Advance 2500ms at 20 tokens/sec -> +50 tokens -> 60 total.
    assert_eq!(limiter.available_tokens("acme", 3500)?, 60);
    assert!(limiter.allow("acme", 3500, 60)?);
    assert_eq!(limiter.available_tokens("acme", 3500)?, 0);

    // Huge jump to u64::MAX caps safely at capacity without overflow.
    assert_eq!(limiter.available_tokens("acme", u64::MAX)?, 100);
    assert!(limiter.allow("acme", u64::MAX, 100)?);
    assert_eq!(limiter.available_tokens("acme", u64::MAX)?, 0);
    Ok(())
}

#[test]
fn limiter_prevents_sub_token_polling_starvation() -> Result<(), RateGuardError> {
    let mut limiter = RateLimiter::new();
    // 10 tokens/sec => 1 token per 100ms.
    limiter.register(parse_config_line("tenant=poller;cap=10;rate=10")?)?;

    // Drain full bucket at t = 0.
    assert!(limiter.allow("poller", 0, 10)?);
    // Poll at t = 50ms: 0.5 tokens accrued -> denied, fractional credit retained.
    assert!(!limiter.allow("poller", 50, 1)?);
    // Poll at t = 100ms: another 0.5 tokens accrued -> 1 full token available!
    assert!(limiter.allow("poller", 100, 1)?);
    // Next call at same timestamp denied.
    assert!(!limiter.allow("poller", 100, 1)?);
    Ok(())
}

#[test]
fn limiter_validates_manually_constructed_configs() {
    let mut limiter = RateLimiter::new();
    assert_eq!(
        limiter.register(RateConfig {
            tenant: "t1".to_owned(),
            capacity: 0,
            rate_per_sec: 10,
            burst: 0,
        }),
        Err(RateGuardError::ZeroCapacity)
    );
    assert_eq!(
        limiter.register(RateConfig {
            tenant: "t1".to_owned(),
            capacity: 10,
            rate_per_sec: 0,
            burst: 10,
        }),
        Err(RateGuardError::ZeroRate)
    );
    assert!(matches!(
        limiter.register(RateConfig {
            tenant: "bad;name".to_owned(),
            capacity: 10,
            rate_per_sec: 10,
            burst: 10,
        }),
        Err(RateGuardError::InvalidTenant { .. })
    ));
    assert!(matches!(
        limiter.register(RateConfig {
            tenant: "bad\nname".to_owned(),
            capacity: 10,
            rate_per_sec: 10,
            burst: 10,
        }),
        Err(RateGuardError::InvalidTenant { .. })
    ));
    assert_eq!(limiter.tenant_count(), 0);
}

#[test]
fn serialize_state_is_deterministic_across_insertion_order() -> Result<(), RateGuardError> {
    let mut a = RateLimiter::new();
    a.register(parse_config_line("tenant=zeta;cap=50;rate=5;burst=10")?)?;
    a.register(parse_config_line("tenant=alpha;cap=100;rate=10;burst=20")?)?;

    let mut b = RateLimiter::new();
    b.register(parse_config_line("tenant=alpha;cap=100;rate=10;burst=20")?)?;
    b.register(parse_config_line("tenant=zeta;cap=50;rate=5;burst=10")?)?;

    assert_eq!(a.serialize_state(), b.serialize_state());
    assert_eq!(
        a.serialize_state(),
        "tenant=alpha;cap=100;rate=10;burst=20;tokens=100;last_ms=0\ntenant=zeta;cap=50;rate=5;burst=10;tokens=50;last_ms=0"
    );
    Ok(())
}

fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn concurrent_rate_limiter_conserves_tokens_across_threads() -> Result<(), RateGuardError> {
    assert_send_sync::<ConcurrentRateLimiter>();

    let limiter = ConcurrentRateLimiter::new();
    limiter.register(parse_config_line("tenant=shared;cap=40;rate=10")?)?;

    let allowed_count = AtomicUsize::new(0);
    let denied_count = AtomicUsize::new(0);
    let error_count = AtomicUsize::new(0);

    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..20 {
                    match limiter.allow("shared", 1_000, 1) {
                        Ok(true) => {
                            allowed_count.fetch_add(1, Ordering::Relaxed);
                        }
                        Ok(false) => {
                            denied_count.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(_) => {
                            error_count.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            });
        }
    });

    assert_eq!(error_count.load(Ordering::Relaxed), 0);
    assert_eq!(allowed_count.load(Ordering::Relaxed), 40);
    assert_eq!(denied_count.load(Ordering::Relaxed), 120);
    assert_eq!(limiter.available_tokens("shared", 1_000)?, 0);
    Ok(())
}

/// Checked-arithmetic Rust mirror of the exact instruction sequence in `../refill_tokens.wat`.
/// Returns `None` if ANY signed 64-bit operation would overflow or trap.
fn wat_kernel_checked_mirror(
    current: i64,
    capacity: i64,
    elapsed_ms: i64,
    rate_per_sec: i64,
) -> Option<i64> {
    if capacity <= 0 {
        return Some(0);
    }
    let cur = if current < 0 { 0 } else { current };
    if cur >= capacity {
        return Some(capacity);
    }
    if elapsed_ms <= 0 || rate_per_sec <= 0 {
        return Some(cur);
    }

    let mut rem = capacity.checked_sub(cur)?;
    let qe = elapsed_ms.checked_div(1000)?;
    let me = elapsed_ms.checked_rem(1000)?;
    let qr = rate_per_sec.checked_div(1000)?;
    let mr = rate_per_sec.checked_rem(1000)?;

    let term4 = me.checked_mul(mr)?.checked_div(1000)?;
    if term4 >= rem {
        return Some(capacity);
    }
    rem = rem.checked_sub(term4)?;

    let term3 = qr.checked_mul(me)?;
    if term3 >= rem {
        return Some(capacity);
    }
    rem = rem.checked_sub(term3)?;

    let term2 = qe.checked_mul(mr)?;
    if term2 >= rem {
        return Some(capacity);
    }
    rem = rem.checked_sub(term2)?;

    if qe > 0 && qr > 0 {
        let max_prod = rem.checked_div(1000)?;
        if qe > max_prod.checked_div(qr)? {
            return Some(capacity);
        }
        let term1 = qe.checked_mul(qr)?.checked_mul(1000)?;
        rem = rem.checked_sub(term1)?;
    }

    capacity.checked_sub(rem)
}

fn oracle_i128_refill(current: i64, capacity: i64, elapsed_ms: i64, rate_per_sec: i64) -> i64 {
    if capacity <= 0 {
        return 0;
    }
    let cur = current.clamp(0, capacity);
    if elapsed_ms <= 0 || rate_per_sec <= 0 {
        return cur;
    }
    let added = (i128::from(elapsed_ms) * i128::from(rate_per_sec)) / 1_000;
    let total = (i128::from(cur) + added).min(i128::from(capacity));
    i64::try_from(total).unwrap_or(capacity)
}

#[test]
fn wat_file_structure_and_exhaustive_overflow_differential_check() {
    let wat_path = concat!(env!("CARGO_MANIFEST_DIR"), "/../refill_tokens.wat");
    let wat_src = std::fs::read_to_string(wat_path);
    assert!(
        wat_src.is_ok(),
        "refill_tokens.wat must exist next to crate"
    );

    if let Ok(src) = wat_src {
        assert!(src.contains("(export \"refill_tokens\")"));
        assert!(src.contains("(param $current i64)"));
        assert!(src.contains("(param $capacity i64)"));
        assert!(src.contains("(param $elapsed_ms i64)"));
        assert!(src.contains("(param $rate_per_sec i64)"));
        assert!(src.contains("(result i64)"));

        // Verify balanced S-expression parentheses (ignoring ;; line comments).
        let mut depth: i32 = 0;
        for line in src.lines() {
            let code = line.split(";;").next().unwrap_or("");
            for ch in code.chars() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        assert!(depth >= 0, "unbalanced closing parenthesis in WAT");
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(depth, 0, "unclosed parenthesis in WAT");
    }

    // Primary benchmark assertion.
    assert_eq!(wat_kernel_checked_mirror(10, 100, 2500, 20), Some(60));

    // Exhaustive differential check across signed 64-bit boundary values.
    let vals: &[i64] = &[
        i64::MIN,
        -5_000,
        -1,
        0,
        1,
        10,
        100,
        999,
        1_000,
        1_001,
        2_500,
        i64::MAX / 1_000,
        i64::MAX - 1,
        i64::MAX,
    ];

    for &cur in vals {
        for &cap in vals {
            for &elapsed in vals {
                for &rate in vals {
                    let expected = oracle_i128_refill(cur, cap, elapsed, rate);
                    let actual = wat_kernel_checked_mirror(cur, cap, elapsed, rate);
                    assert_eq!(
                        actual,
                        Some(expected),
                        "mismatch/overflow for cur={cur}, cap={cap}, elapsed={elapsed}, rate={rate}"
                    );
                }
            }
        }
    }
}

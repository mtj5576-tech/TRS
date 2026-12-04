;; Zero-import, overflow-proof WebAssembly Text (WAT) token-bucket refill kernel.
;;
;; Export:
;;   refill_tokens(current: i64, capacity: i64, elapsed_ms: i64, rate_per_sec: i64) -> i64
;;
;; Guarantees:
;;   - Returns 0 if capacity <= 0.
;;   - Clamps negative current to 0 and caps result at capacity.
;;   - Clamps negative/zero elapsed_ms (clock skew) and non-positive rate_per_sec so tokens never drain.
;;   - Computes exact floor((elapsed_ms * rate_per_sec) / 1000) via quotient/remainder
;;     decomposition bounded by remaining headroom `rem = capacity - cur`, eliminating all
;;     signed 64-bit multiplication/addition overflows and division traps across the full i64 domain.
(module
  (func (export "refill_tokens")
    (param $current i64)
    (param $capacity i64)
    (param $elapsed_ms i64)
    (param $rate_per_sec i64)
    (result i64)

    (local $cur i64)
    (local $rem i64)
    (local $q_e i64)
    (local $r_e i64)
    (local $q_r i64)
    (local $r_r i64)
    (local $term i64)

    ;; 1. If capacity <= 0, result is 0.
    (if (i64.le_s (local.get $capacity) (i64.const 0))
      (then (return (i64.const 0)))
    )

    ;; 2. Clamp current to [0, capacity]. If already >= capacity, cap immediately.
    (if (i64.lt_s (local.get $current) (i64.const 0))
      (then (local.set $cur (i64.const 0)))
      (else
        (if (i64.ge_s (local.get $current) (local.get $capacity))
          (then (return (local.get $capacity)))
        )
        (local.set $cur (local.get $current))
      )
    )

    ;; 3. Clamp negative clock skew (elapsed_ms <= 0) and non-positive rate_per_sec.
    (if (i64.le_s (local.get $elapsed_ms) (i64.const 0))
      (then (return (local.get $cur)))
    )
    (if (i64.le_s (local.get $rate_per_sec) (i64.const 0))
      (then (return (local.get $cur)))
    )

    ;; 4. Remaining headroom to reach capacity: 1 <= rem <= capacity <= i64::MAX.
    (local.set $rem (i64.sub (local.get $capacity) (local.get $cur)))

    ;; 5. Exact quotient-remainder decomposition modulo 1000 (all operands >= 1).
    (local.set $q_e (i64.div_s (local.get $elapsed_ms) (i64.const 1000)))
    (local.set $r_e (i64.rem_s (local.get $elapsed_ms) (i64.const 1000)))
    (local.set $q_r (i64.div_s (local.get $rate_per_sec) (i64.const 1000)))
    (local.set $r_r (i64.rem_s (local.get $rate_per_sec) (i64.const 1000)))

    ;; Term 1: 1000 * q_e * q_r
    (if (i64.gt_s (local.get $q_e) (i64.const 0))
      (then
        (if (i64.gt_s (local.get $q_r) (i64.const 0))
          (then
            ;; Safe because q_r >= 1; if q_e > (rem / 1000) / q_r then 1000*q_e*q_r > rem.
            (if
              (i64.gt_s
                (local.get $q_e)
                (i64.div_s (i64.div_s (local.get $rem) (i64.const 1000)) (local.get $q_r))
              )
              (then (return (local.get $capacity)))
            )
            (local.set $term
              (i64.mul
                (i64.mul (local.get $q_e) (local.get $q_r))
                (i64.const 1000)
              )
            )
            (if (i64.ge_s (local.get $term) (local.get $rem))
              (then (return (local.get $capacity)))
            )
            (local.set $rem (i64.sub (local.get $rem) (local.get $term)))
          )
        )
      )
    )

    ;; Term 2: q_e * r_r
    (if (i64.gt_s (local.get $q_e) (i64.const 0))
      (then
        (if (i64.gt_s (local.get $r_r) (i64.const 0))
          (then
            (if (i64.gt_s (local.get $q_e) (i64.div_s (local.get $rem) (local.get $r_r)))
              (then (return (local.get $capacity)))
            )
            (local.set $term (i64.mul (local.get $q_e) (local.get $r_r)))
            (if (i64.ge_s (local.get $term) (local.get $rem))
              (then (return (local.get $capacity)))
            )
            (local.set $rem (i64.sub (local.get $rem) (local.get $term)))
          )
        )
      )
    )

    ;; Term 3: r_e * q_r
    (if (i64.gt_s (local.get $q_r) (i64.const 0))
      (then
        (if (i64.gt_s (local.get $r_e) (i64.const 0))
          (then
            (if (i64.gt_s (local.get $q_r) (i64.div_s (local.get $rem) (local.get $r_e)))
              (then (return (local.get $capacity)))
            )
            (local.set $term (i64.mul (local.get $r_e) (local.get $q_r)))
            (if (i64.ge_s (local.get $term) (local.get $rem))
              (then (return (local.get $capacity)))
            )
            (local.set $rem (i64.sub (local.get $rem) (local.get $term)))
          )
        )
      )
    )

    ;; Term 4: (r_e * r_r) / 1000 (max 999 * 999 = 998001, never overflows)
    (local.set $term
      (i64.div_s
        (i64.mul (local.get $r_e) (local.get $r_r))
        (i64.const 1000)
      )
    )
    (if (i64.ge_s (local.get $term) (local.get $rem))
      (then (return (local.get $capacity)))
    )
    (local.set $rem (i64.sub (local.get $rem) (local.get $term)))

    ;; Final refilled token count = capacity - rem.
    (i64.sub (local.get $capacity) (local.get $rem))
  )
)

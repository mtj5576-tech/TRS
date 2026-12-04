(module
  ;; Pure, overflow-safe token-bucket refill kernel (WebAssembly 1.0 MVP).
  ;;
  ;; Exported signature:
  ;;   refill_tokens(current: i64, capacity: i64, elapsed_ms: i64, rate_per_sec: i64) -> i64
  ;;
  ;; Guarantees:
  ;;   1. Clamps non-positive capacity to 0 and negative current to 0.
  ;;   2. Clamps negative elapsed_ms (clock skew) and non-positive rate_per_sec so tokens never drain.
  ;;   3. Caps output at capacity without signed 64-bit overflow or division traps.
  ;;   4. refill_tokens(10, 100, 2500, 20) == 60.
  (func (export "refill_tokens")
    (param $current i64)
    (param $capacity i64)
    (param $elapsed_ms i64)
    (param $rate_per_sec i64)
    (result i64)
    (local $cur i64)
    (local $rem i64)
    (local $qe i64)
    (local $me i64)
    (local $qr i64)
    (local $mr i64)
    (local $term i64)
    (local $max_prod i64)

    ;; Non-positive capacity can hold at most 0 tokens.
    (if (i64.le_s (local.get $capacity) (i64.const 0))
      (then
        (return (i64.const 0))))

    ;; Clamp negative current to 0.
    (if (i64.lt_s (local.get $current) (i64.const 0))
      (then
        (local.set $cur (i64.const 0)))
      (else
        (local.set $cur (local.get $current))))

    ;; Already at or above capacity: clamp to capacity.
    (if (i64.ge_s (local.get $cur) (local.get $capacity))
      (then
        (return (local.get $capacity))))

    ;; Negative clock skew (elapsed_ms <= 0) or non-positive rate: never drain tokens.
    (if
      (i32.or
        (i64.le_s (local.get $elapsed_ms) (i64.const 0))
        (i64.le_s (local.get $rate_per_sec) (i64.const 0)))
      (then
        (return (local.get $cur))))

    ;; Headroom remaining to capacity: 1 <= rem <= i64::MAX.
    (local.set $rem (i64.sub (local.get $capacity) (local.get $cur)))

    ;; Euclidean decomposition modulo 1000:
    ;;   elapsed_ms   = 1000 * qe + me  (0 <= me <= 999)
    ;;   rate_per_sec = 1000 * qr + mr  (0 <= mr <= 999)
    ;; Exact floor((elapsed_ms * rate_per_sec) / 1000):
    ;;   = 1000 * qe * qr + qe * mr + qr * me + floor((me * mr) / 1000)
    (local.set $qe (i64.div_s (local.get $elapsed_ms) (i64.const 1000)))
    (local.set $me (i64.rem_s (local.get $elapsed_ms) (i64.const 1000)))
    (local.set $qr (i64.div_s (local.get $rate_per_sec) (i64.const 1000)))
    (local.set $mr (i64.rem_s (local.get $rate_per_sec) (i64.const 1000)))

    ;; Term 4: floor((me * mr) / 1000) in [0, 998].
    (local.set $term
      (i64.div_s (i64.mul (local.get $me) (local.get $mr)) (i64.const 1000)))
    (if (i64.ge_s (local.get $term) (local.get $rem))
      (then
        (return (local.get $capacity))))
    (local.set $rem (i64.sub (local.get $rem) (local.get $term)))

    ;; Term 3: qr * me <= (i64::MAX / 1000) * 999 < i64::MAX.
    (local.set $term (i64.mul (local.get $qr) (local.get $me)))
    (if (i64.ge_s (local.get $term) (local.get $rem))
      (then
        (return (local.get $capacity))))
    (local.set $rem (i64.sub (local.get $rem) (local.get $term)))

    ;; Term 2: qe * mr <= (i64::MAX / 1000) * 999 < i64::MAX.
    (local.set $term (i64.mul (local.get $qe) (local.get $mr)))
    (if (i64.ge_s (local.get $term) (local.get $rem))
      (then
        (return (local.get $capacity))))
    (local.set $rem (i64.sub (local.get $rem) (local.get $term)))

    ;; Term 1: 1000 * qe * qr (only active when qe > 0 and qr > 0).
    (if
      (i32.and
        (i64.gt_s (local.get $qe) (i64.const 0))
        (i64.gt_s (local.get $qr) (i64.const 0)))
      (then
        ;; 1000 * qe * qr >= rem whenever qe * qr > floor(rem / 1000).
        ;; Since qr >= 1, qe * qr > max_prod <=> qe > floor(max_prod / qr).
        (local.set $max_prod (i64.div_s (local.get $rem) (i64.const 1000)))
        (if (i64.gt_s (local.get $qe) (i64.div_s (local.get $max_prod) (local.get $qr)))
          (then
            (return (local.get $capacity))))
        ;; Safe: qe * qr <= max_prod <= rem / 1000, so 1000 * qe * qr <= rem <= i64::MAX.
        (local.set $term
          (i64.mul (i64.mul (local.get $qe) (local.get $qr)) (i64.const 1000)))
        (local.set $rem (i64.sub (local.get $rem) (local.get $term)))))

    ;; Final tokens = capacity - remaining headroom (guaranteed in [cur, capacity]).
    (i64.sub (local.get $capacity) (local.get $rem))
  )
)

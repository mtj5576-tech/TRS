;; TRS-Bench L2 Wasmtime fixture for case 10_wasm_gcd_synth.json
;; Verifies gcd(48, 18) == 6 within a 50,000-instruction fuel budget.
(module
  (func (export "gcd") (param $a i64) (param $b i64) (result i64)
    (local $rem i64)
    (if (i64.lt_s (local.get $a) (i64.const 0))
      (then (local.set $a (i64.sub (i64.const 0) (local.get $a))))
    )
    (if (i64.lt_s (local.get $b) (i64.const 0))
      (then (local.set $b (i64.sub (i64.const 0) (local.get $b))))
    )
    (block $done
      (loop $step
        (br_if $done (i64.eqz (local.get $b)))
        (local.set $rem (i64.rem_s (local.get $a) (local.get $b)))
        (local.set $a (local.get $b))
        (local.set $b (local.get $rem))
        (br $step)
      )
    )
    (local.get $a)
  )
)

;; TRS-Bench L2 Wasmtime fixture for case 06_wasm_fibonacci_synth.json
;; Verifies fib(10) == 55 within a 100,000-instruction fuel budget.
(module
  (func (export "fib") (param $n i64) (result i64)
    (local $a i64)
    (local $b i64)
    (local $tmp i64)
    (local $i i64)
    (if (i64.le_s (local.get $n) (i64.const 0))
      (then (return (i64.const 0)))
    )
    (local.set $a (i64.const 0))
    (local.set $b (i64.const 1))
    (local.set $i (i64.const 1))
    (block $done
      (loop $step
        (br_if $done (i64.ge_s (local.get $i) (local.get $n)))
        (local.set $tmp (i64.add (local.get $a) (local.get $b)))
        (local.set $a (local.get $b))
        (local.set $b (local.get $tmp))
        (local.set $i (i64.add (local.get $i) (i64.const 1)))
        (br $step)
      )
    )
    (local.get $b)
  )
)

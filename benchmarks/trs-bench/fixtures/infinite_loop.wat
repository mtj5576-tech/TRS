;; TRS-Bench L2 Wasmtime fuel-trap verification fixture
;; Deliberate non-terminating loop expected to exhaust Wasmtime fuel and trap deterministically.
(module
  (func (export "spin") (param $seed i64) (result i64)
    (local $acc i64)
    (local.set $acc (local.get $seed))
    (loop $forever
      (local.set $acc (i64.add (local.get $acc) (i64.const 1)))
      (br $forever)
    )
    (local.get $acc)
  )
  (func (export "loop_forever") (result i64)
    (local $acc i64)
    (loop $forever
      (local.set $acc (i64.add (local.get $acc) (i64.const 1)))
      (br $forever)
    )
    (local.get $acc)
  )
)

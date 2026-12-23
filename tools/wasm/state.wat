(module
  ;; Persistent state belongs to the instance, even without shared memory.
  (global $total (mut i32) (i32.const 0))
  (func (export "add") (param $delta i32) (result i32)
    (global.set $total (i32.add (global.get $total) (local.get $delta)))
    (global.get $total)))

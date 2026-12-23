;; The caller supplies a subrange bounded by HTML whitespace. Tokens outside
;; this range were already collected and still count against the DOM budget.
(module
  (import "wasm:js-string" "charCodeAt" (func $at (param externref i32) (result i32)))
  (import "tokens" "add" (func $add (param externref i32 i32)))
  (func (export "scan") (param $s externref) (param $i i32) (param $end i32)
    (param $remaining i32) (result i32)
    (local $begin i32) (local $c i32)
    (local.set $begin (local.get $i))
    (loop $next
      (local.set $c (if (result i32) (i32.eq (local.get $i) (local.get $end))
        (then (i32.const 32))
        (else (call $at (local.get $s) (local.get $i)))))
      ;; HTML space characters are SP, TAB, LF, FF and CR, excluding VT.
      (if (i32.or (i32.eq (local.get $c) (i32.const 32))
            (i32.and (i32.le_u (i32.sub (local.get $c) (i32.const 9)) (i32.const 4))
                     (i32.ne (local.get $c) (i32.const 11))))
        (then
          (if (i32.lt_u (local.get $begin) (local.get $i))
            (then
              ;; classList counts unique tokens. Defer ambiguous tails to it.
              (if (i32.eqz (local.get $remaining)) (then (return (i32.const 0))))
              (local.set $remaining (i32.sub (local.get $remaining) (i32.const 1)))
              (call $add (local.get $s) (local.get $begin) (local.get $i))))
          (local.set $begin (i32.add (local.get $i) (i32.const 1)))))
      (br_if $next (i32.le_u (local.tee $i (i32.add (local.get $i) (i32.const 1))) (local.get $end))))
    ;; Zero signals overflow. Keep the remaining budget across disjoint runs.
    (i32.add (local.get $remaining) (i32.const 1))))

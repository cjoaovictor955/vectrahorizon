(module
  ;; Two atomic words precede the immutable array of bytes in the same page.
  (import "env" "mem" (memory 1 1 shared))
  (func (export "sum") (param $begin i32) (param $end i32) (result i32)
    (local $sum i32)
    (if (i32.or (i32.lt_u (local.get $begin) (i32.const 8))
                (i32.gt_u (local.get $begin) (local.get $end)))
      (then unreachable))
    (if (i32.gt_u (local.get $end) (i32.const 65536)) (then unreachable))
    (block $done
      (loop $next
        (br_if $done (i32.eq (local.get $begin) (local.get $end)))
        (local.set $sum (i32.add (local.get $sum) (i32.load8_u (local.get $begin))))
        (local.set $begin (i32.add (local.get $begin) (i32.const 1)))
        (br $next)))
    (drop (i32.atomic.rmw.add (i32.const 4) (local.get $sum)))
    ;; The ticket is the number of workers that finished before this one.
    (i32.atomic.rmw.add (i32.const 0) (i32.const 1))))

;; A whole module of one input and one output, with a function for each family of the immediates
;; of the split form (blocks, br_table, call_indirect, select t, globals, tables, floats, SIMD,
;; data segments of the kinds 0, 1 and 2); the output is the results of the functions, 8 bytes:
;; ctl(0), ctl(1), ctl(2), ctl(5), misc, simd, kept(7) and the first byte of the input.
(module
  (type $ft (func (param i32) (result i32)))
  (import "aqr" "aqr_memory" (memory $work 1))
  (import "aqr" "aqr_input0" (memory $in i64 0))
  (import "aqr" "aqr_output0" (memory $out i64 0))
  (table $t 3 funcref)
  (global $g (mut i32) (i32.const 7))
  (elem (i32.const 0) func $a $b)
  (data (i32.const 16) "ab")
  (data "pq")
  (data (memory $in) (i64.const 100) "xy")
  (func $a (type $ft) (i32.add (local.get 0) (i32.const 1)))
  (func $b (type $ft) (i32.mul (local.get 0) (i32.const 2)))
  ;; the count n up to a loop, a br_table on it, if and a block of a type of its own
  (func $ctl (param $n i32) (result i32) (local $acc i32)
    (block $out
      (loop $l
        (br_if $out (i32.ge_u (local.get $acc) (local.get $n)))
        (local.set $acc (i32.add (local.get $acc) (i32.const 1)))
        (br $l)))
    (block $b2
      (block $b1
        (block $b0 (br_table $b0 $b1 $b2 (local.get $acc)))
        (return (i32.const 10)))
      (return (i32.const 20)))
    (if (result i32) (i32.eq (local.get $acc) (i32.const 5))
      (then (i32.const 50))
      (else (local.get $acc) (block (param i32) (result i32) (i32.const 100) (i32.add)))))
  (func $misc (result i32) (local $x i64) (local $y f64)
    (local.set $x (i64.const 200))
    (global.set $g (select (result i32) (i32.const 3) (i32.const 4) (global.get $g)))
    (table.set $t (i32.const 2) (ref.func $a))
    (i32.add (call_indirect (type $ft) (i32.const 40) (i32.const 2)) (global.get $g))
    (i32.add (memory.size $work))
    (i32.add (memory.grow $work (i32.const 0)))
    (table.set $t (i32.const 2) (ref.null func))
    (i32.add (ref.is_null (table.get $t (i32.const 2))))
    (i32.add (i32.trunc_f32_s (f32.mul (f32.const 1.5) (f32.const 4))))
    (local.set $y (f64.const 2.5))
    (i32.add (i32.trunc_f64_s (local.tee $y (local.get $y))))
    (i32.add (i32.wrap_i64 (i64.shr_u (local.get $x) (i64.const 7))))
    (i32.sub (i32.load8_u offset=300 (i32.const 0)))
    (i32.add (i32.const 0)))
  (func $simd (result i32)
    (v128.store (i32.const 64) (v128.const i8x16 0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15))
    (v128.store (i32.const 80)
      (i8x16.shuffle 15 14 13 12 11 10 9 8 7 6 5 4 3 2 1 0
        (v128.load (i32.const 64)) (v128.load (i32.const 64))))
    (i32.add
      (i32.add
        (i8x16.extract_lane_u 5 (v128.load8_lane 5 (i32.const 16) (v128.load (i32.const 80))))
        (i8x16.extract_lane_s 0 (v128.load (i32.const 80))))
      (i8x16.extract_lane_u 1 (i8x16.add (v128.load (i32.const 64)) (v128.load (i32.const 80))))))
  (func $kept (type $ft) (i32.mul (local.get 0) (i32.const 3)))
  (func (export "aqr_apply_whole") (param $params i64) (param $input i64) (param $output i64)
    (i32.store8 $out (i64.const 0) (call $ctl (i32.const 0)))
    (i32.store8 $out (i64.const 1) (call $ctl (i32.const 1)))
    (i32.store8 $out (i64.const 2) (call $ctl (i32.const 2)))
    (i32.store8 $out (i64.const 3) (call $ctl (i32.const 5)))
    (i32.store8 $out (i64.const 4) (call $misc))
    (i32.store8 $out (i64.const 5) (call $simd))
    (i32.store8 $out (i64.const 6) (call $kept (i32.const 7)))
    (i32.store8 $out (i64.const 7) (i32.load8_u $in (i64.const 0)))))

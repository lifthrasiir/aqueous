;; A whole module of one input and one output, the output the input, with a function never
;; called that has one of the immediates the failures of the split form hand-edit: a label, an
;; i64 constant, a local index, a saturating truncation (FC) and a SIMD constant (FD).
(module
  (import "aqr" "aqr_memory" (memory $work 0))
  (import "aqr" "aqr_input0" (memory $in i64 0))
  (import "aqr" "aqr_output0" (memory $out i64 0))
  (func $f (param i32) (result i32)
    (block (br 0))
    (drop (i64.const 1))
    (drop (i32.trunc_sat_f32_s (f32.const 0)))
    (drop (i8x16.extract_lane_s 0 (v128.const i64x2 0 0)))
    (local.get 0))
  (func (export "aqr_apply_whole") (param $params i64) (param $input i64) (param $output i64)
    (memory.copy $out $in (i64.const 0) (i64.const 0) (local.get $output))))

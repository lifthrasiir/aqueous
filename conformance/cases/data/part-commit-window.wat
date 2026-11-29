;; A part module committing all of an output of a page and a byte at once, past its window of a
;; page.
(module
  (import "aqr" "aqr_memory" (memory $work 0))
  (import "aqr" "aqr_output0" (memory $out i64 0 1))
  (import "aqr" "aqr_commit" (func $commit (param i32 i64)))
  (func (export "aqr_apply_part") (param $params i64) (param $output i64)
    (call $commit (i32.const 0) (local.get $output))))

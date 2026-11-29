;; A whole module of no classes (it doesn't import aqr_spawn) that makes a channel and returns
;; without giving it to a gang, which no spawn of it can.
(module
  (import "aqr" "aqr_memory" (memory $work 1))
  (import "aqr" "aqr_chan" (func $chan (param i32) (result i32)))
  (func (export "aqr_apply_whole") (param $params i64) (param $output i64)
    (drop (call $chan (i32.const 1)))))

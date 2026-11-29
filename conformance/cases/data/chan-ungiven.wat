;; A whole module that makes a channel and returns without giving it to a gang.
(module
  (import "aqr" "aqr_memory" (memory $work 1))
  (import "aqr" "aqr_spawn" (func $spawn (param i32 i32 i32 i32 i32) (result i32)))
  (import "aqr" "aqr_chan" (func $chan (param i32) (result i32)))
  (@custom "aqr_task_slots" "\01")
  (func (export "aqr_apply_whole") (param $params i64) (param $output i64)
    (drop (call $chan (i32.const 1))))
  (func (export "aqr_task") (param $arg i32) (param $i i32)))

;; aqr_result called by the application's instance, not a task
(module
  (import "aqr" "aqr_memory" (memory $work 1))
  (import "aqr" "aqr_spawn" (func $spawn (param i32 i32 i32 i32 i32) (result i32)))
  (import "aqr" "aqr_result" (func $result (param i32 i32)))
  (@custom "aqr_task_slots" "\01")
  (func (export "aqr_apply_whole") (param $params i64) (param $output i64)
    (local $h i32)
    (call $result (i32.const 0) (i32.const 0)))
  (func (export "aqr_task") (param $arg i32) (param $i i32)))

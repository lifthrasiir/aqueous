;; A module of tasks with an empty aqr_task_slots section (one or more bytes are needed).
(module
  (import "aqr" "aqr_memory" (memory $work 1))
  (import "aqr" "aqr_spawn" (func $spawn (param i32 i32 i32 i32 i32) (result i32)))
  (@custom "aqr_task_slots" "")
  (func (export "aqr_apply_whole") (param $params i64) (param $output i64))
  (func (export "aqr_task") (param $arg i32) (param $i i32)))

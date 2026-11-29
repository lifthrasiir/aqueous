;; A module of tasks with two aqr_task_slots sections (exactly one is allowed).
(module
  (import "aqr" "aqr_memory" (memory $work 1))
  (import "aqr" "aqr_spawn" (func $spawn (param i32 i32 i32 i32 i32) (result i32)))
  (@custom "aqr_task_slots" "\01")
  (@custom "aqr_task_slots" "\01")
  (func (export "aqr_apply_whole") (param $params i64) (param $output i64))
  (func (export "aqr_task") (param $arg i32) (param $i i32)))

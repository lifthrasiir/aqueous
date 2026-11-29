;; An aqr_task_slots section in a module that doesn't import aqr_spawn (it has no classes then).
(module
  (import "aqr" "aqr_memory" (memory $work 0))
  (@custom "aqr_task_slots" "\01")
  (func (export "aqr_apply_whole") (param $params i64) (param $output i64)))

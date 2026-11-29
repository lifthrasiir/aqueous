;; A whole module importing aqr_input01 (a number with a leading zero is no index).
(module
  (import "aqr" "aqr_memory" (memory $work 0))
  (import "aqr" "aqr_input01" (memory $in i64 0))
  (func (export "aqr_apply_whole") (param $params i64) (param $in0 i64) (param $in1 i64) (param $output i64)))

;; A whole module importing the output 1: an application of one output size can't give it.
(module
  (import "aqr" "aqr_memory" (memory $work 0))
  (import "aqr" "aqr_output1" (memory $out i64 0))
  (func (export "aqr_apply_whole") (param $params i64) (param $output i64)))

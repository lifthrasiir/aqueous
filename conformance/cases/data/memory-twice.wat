;; The working memory imported twice (each memory is imported at most once).
(module
  (import "aqr" "aqr_memory" (memory $work 0))
  (import "aqr" "aqr_memory" (memory $again 0))
  (func (export "aqr_apply_whole") (param $params i64) (param $output i64)))

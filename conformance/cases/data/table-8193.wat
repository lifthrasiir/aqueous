;; A table of 8193 elements: 16 bytes each less 65536 count toward the memory limit.
(module
  (import "aqr" "aqr_memory" (memory $work 0))
  (table 8193 funcref)
  (func (export "aqr_apply_whole") (param $params i64) (param $output i64)))

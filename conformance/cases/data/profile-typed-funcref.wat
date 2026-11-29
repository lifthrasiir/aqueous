;; A typed function reference (call_ref of a ref.func; not allowed), nothing else out of profile.
(module
  (import "aqr" "aqr_memory" (memory $work 0))
  (type $t (func))
  (func $f)
  (elem declare func $f)
  (func (export "aqr_apply_whole") (param $params i64) (param $output i64)
    (call_ref $t (ref.func $f))))

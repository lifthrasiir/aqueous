;; Two tasks of a gang send to its channel: the sender end is taken by the first, and the other
;; fails
(module
  (import "aqr" "aqr_memory" (memory $work 1))
  (import "aqr" "aqr_spawn" (func $spawn (param i32 i32 i32 i32 i32) (result i32)))
  (import "aqr" "aqr_join" (func $join (param i32 i32) (result i32)))
  (import "aqr" "aqr_take" (func $take (param i32 i32 i32 i32)))
  (import "aqr" "aqr_chan" (func $chan (param i32) (result i32)))
  (import "aqr" "aqr_send" (func $send (param i32 i32 i32)))
  (import "aqr" "aqr_recv" (func $recv (param i32 i32 i32) (result i32)))
  (@custom "aqr_task_slots" "\81")
  (func (export "aqr_apply_whole") (param $params i64) (param $output i64)
    (local $c i32) (local $h i32)
    (local.set $c (call $chan (i32.const 2)))
    (local.set $h (call $spawn (i32.const 0) (i32.const 0) (i32.const 0) (local.get $c) (i32.const 2)))
    (drop (call $join (local.get $h) (i32.const 0)))
    (drop (call $join (local.get $h) (i32.const 1))))
  (func (export "aqr_task") (param $arg i32) (param $i i32)
    (call $send (local.get $arg) (i32.const 0) (i32.const 1))))

# a04 helpers (exec.rs, plan.rs)
- now_ms src/exec.rs:2656: wall clock in milliseconds
- begin / limit src/exec.rs:2659,2667: start a command's deadline and work accounting
- Run::tick / heavy src/exec.rs:81,114: deadline/kill/offload check
- sort_key src/exec.rs:1294: bytes a sort compares; sort_value src/exec.rs:1362: value sorted by at a path
- values src/exec.rs:1388: values at a dotted path, as index keys see them
- only_id src/exec.rs:1152 (private): {_id: ..} of a document (mvcc.rs:570 only_id takes an El)
- single_id src/exec.rs:2386: the one _id a filter asks for
- find_coll / find_any / total src/exec.rs:2146-2161: collection lookup and count honouring snapshots
- check_live src/exec.rs:2369: refuse a dropped collection
- matches src/exec.rs:2361: filter test that can fail ($expr)
- emit src/exec.rs:2137: append projected document
- without / merged src/exec.rs:1537,1553 (private): difference/union of key ranges; merge src/plan.rs:1632
- after src/plan.rs:96: smallest key past a prefix
- values_of / ranges_of src/plan.rs:1983,1993: values or key ranges a filter allows a path
- implies src/plan.rs:376, filter_fields src/plan.rs:460
- key_text src/plan.rs:1962 (private): "{ a: 1 }" text of an index key
Private re-implementations seen
- index-by-name lookup repeated in exec.rs (see a04-6)
- clock reads in js_types.rs:58, convert_ops.rs:41, update.rs:689

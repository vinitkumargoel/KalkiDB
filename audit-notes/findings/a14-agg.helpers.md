# a14-agg helpers
- under(doc, segs) src/agg.rs:898: value at a path, arrays end it
- set_path(doc, segs, v, out) src/agg.rs:960: copy doc with a path set or removed
- docs(buf) / each_doc(buf, f) src/agg.rs:942,950: iterate concatenated BSON documents
- shown(el) src/agg.rs:904: value as runtime error messages show it
- shown_field(el) src/stage.rs:422: "key: value" for messages
- fits(doc) / made(doc) src/agg.rs:342,347: output size and nesting limits
- place(s) src/agg.rs:255, path(s) src/stage.rs:355: parse a written field path
- Hash64 / ByHash src/agg.rs:264,274: map keyed by precomputed u64 hash
- Deep::enter src/agg.rs:999: per-thread sub-pipeline depth guard
- fields / single / texts / choice src/stage.rs:315-353: validate a stage or command argument document
- constant(el) src/stage.rs:360: value of an expression reading no document
- sort_spec / once src/stage.rs:366-403: parse a sort document
- named(stage, coll, at) src/stage.rs:719: collection name checks
- check_target src/out.rs:66: refuse system collections and internal databases
- Items / Runs src/runs.rs:33,118: arena-backed sort buffer and on-disk merge of sorted runs
- share() / group_share() src/runs.rs:16,20: memory shares for sort and group

Private re-implementations seen
- UUID v4 generation and formatting inline, src/out.rs:141-145 (see options::shown_uuid)
- anonymous temp file (O_TMPFILE with fallback) src/runs.rs:134

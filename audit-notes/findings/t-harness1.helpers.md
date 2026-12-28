# Helpers in t-harness1 files (tests/harness/cases/)
- no / taken (_make.py:4, :9): step MongoDB refuses / does. `no` equals oplib.bad (oplib.py:50).
- maker(area, **always) (_make.py:14): returns CASES, case(), table(). Modules index_kinds, index_special, index_options, coll_kinds, coll_collation, type_values define their own one-line `case` instead.
- nameless is in randlib.py:26; query/random generators for agg in agg_random.py:8 `query`, :13 `Pipe`.
- tried/varied/values (agg_stages.py:16-18, agg_stages_joins.py:9-11): stage case builders, duplicated.
- swf/win/w/wc (agg_windows.py:12-16): $setWindowFields builders, used only there.

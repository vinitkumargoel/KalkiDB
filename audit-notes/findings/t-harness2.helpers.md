# t-harness2 helpers
- no(cmd) / taken(cmd) - tests/harness/cases/_make.py:4,9 - a step MongoDB refuses / surprisingly does
- maker(area) -> cases, case, table - tests/harness/cases/_make.py:14 - case list builders
- Ref(path) - tests/harness/lib.py:12 - value from an earlier step's reply (read for context only)

Private copies seen
- bad() (= no) - coll_kinds.py:10, coll_collation.py:8, crud_basic.py:14, type_values.py:11
- case() appender - coll_kinds.py:9, coll_collation.py:7, crud_basic.py:9
- rows(n, f) - coll_kinds.py:14, crud_basic.py:15
- adm(), outside() - cmd_server.py:15,34, cmd_state.py:14,18
- find/agg/ins/upd/dele step builders - coll_kinds.py:15-19, coll_collation.py:10-12, crud_basic.py:20,55,72
- EN2 collation - coll_kinds.py:23, coll_collation.py:47, crud_basic.py:17, index_options.py:85

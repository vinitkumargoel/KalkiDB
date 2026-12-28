# Helpers in t-harness4 files
- ix(key, **o): index spec with MongoDB's default name. tests/harness/cases/index_kinds.py:14 (also index_options.py:11, index_special.py:8, migration.py:18 as index()).
- coll(docs, *indexes, **options): setup dict for collection c. index_kinds.py:15, index_options.py:12, index_special.py:9.
- find(f, hint=None, group=...): find step with all/unordered/same. index_kinds.py:16, index_options.py:15, index_special.py:11. Variants in coll_collation, coll_kinds, crud_basic, type_values.
- agree(filters, hints): each filter by scan and by each index. index_kinds.py:23, index_special.py:16.
- upd / ins / make: update, insert, createIndexes commands. index_kinds.py:135, index_options.py:13/20/21, index_special.py:17/19/20, migration.py:19.
- ids() / everywhere(): filter-case builders. query_operators.py:10/15, query_schema_geo_text.py:8/9.
- adm(cmd) / no(cmd): admin-db step, refused step. repl_cases.py:22/26 (no() also in cases/_make.py).
- code(f): result or [error code, labels]. repl_cases.py:30.
- members(x) / on_secondary(f): replica set member clients. repl_cases.py:71/83.
- txn(d, f, commit): run f in a transaction. repl_cases.py:189.
- follow() / tidy() / plain(): collect and normalise change events. repl_cases.py:234/216/224.
Private re-implementations: migration.py:196-199 builds and reads OP_MSG by hand (wire.py raw() does this but hides responseTo).

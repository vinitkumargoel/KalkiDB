# Helpers defined in t-harness5 files
- Ref, tests/harness/lib.py:12: value from an earlier reply in a step.
- text, lib.py:24: typed, order-keeping text form of any BSON value (used to compare).
- walk / leave_out / as_sets / find, lib.py:49-70: dotted paths with * wildcards.
- sorted_fields, lib.py:87: recursive key sort (copied as even() in shard_cases.py:106).
- tool / ToolFailed, lib.py:225: run a MongoDB command line tool.
- program / shell_home / install / fetch (retry with backoff), tests/harness/mongodb.py:12-61: MongoDB binaries from Docker Hub.
- TYPES, CORE, NUMBERS, case/agg/find/maybe/bad/lit/adder, oplib.py:18-141: one value per BSON type, case builders.
- number/date/value/documents, Expr, Filter, indexes, randlib.py:6-108: seeded random documents, expressions, filters.
- documents/small/QUERIES, queries.py:11-85: speed test data and commands.

# Private re-implementations seen
- OP_MSG socket client: cases/sec_signin.py:33 (also harness/wire.py; similar ask/take in tests/security/*.py, attack.py).
- SCRAM by hand: cases/sec_signin.py:72 (deliberate, with hooks; wire.py:sign_in is the plain one).
- Temp dir context manager: cases/tools_cases.py:53.
- Step builders find/agg/upd/ins/no: cases/type_values.py:11, txn_cases.py:35-57 and other case modules.
- Random number/value generators: type_values.py:114, shard_cases.py:14, randlib.py:6 (different ranges, deliberate).

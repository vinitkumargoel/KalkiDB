# Helpers in tests/cases (t-cases1); only useful to share if the files get a runner (tc1-1)
- lit(x) -> {"$literal": x}: arrays.py:10, choices.py:10, convert.py:28, dates.py:17, ejson.py:18, numbers.py:28, regex.py:292
- one(e, i, c): $match _id + $project: convert.py:29, dates.py:15, ejson.py:19; variants arrays.py:11, choices.py:11, numbers_many.py:18
- all_/each/all_of (sort by _id + $project): convert.py:30, dates.py:16, numbers.py:26, numbers_many.py:19, numbers_dec.py:16
- find(c, f, **k) sorted-by-_id find case: filters.py:21, js.py:21, schema.py:82, geo.py:93 (q)
- "every BSON type" value lists, each hand-written: arrays.py:6, choices.py:6, convert.py:8, dates.py:7, ejson.py:6, numbers.py:13, bucket_auto.py:5, filters.py:9
- FAIL = {"$divide": [1, "$z"]} probe: arrays.py:20, choices.py:13, convert.py:70, ejson.py:43
- Only cross-file import: date_groups.py:4 takes A, FULL, ISO, PART, TYPES, D from dates.py
- Note for whoever owns tests/compare.py: line 209 `ordered=any(..) and 0` is always falsy (aggregate order never compared); lines 46, 80, 220 hold dead `and 0` / `if 0` branches

"""Numbers in $search that make no sense are refused, and no score is infinite or not a number."""
import math
from lab import *

s = Server()
c = s.c.t.c
c.insert_many([{"_id": i, "t": f"hello world {i}", "n": i} for i in range(5)])
c.create_search_index({"definition": {"mappings": {"dynamic": True}}})
inf, nan = math.inf, math.nan


def scores(op, **what):
    r = s.run({"aggregate": "c", "pipeline": [{"$search": {op: what}}, {"$project": {"s": {"$meta": "searchScore"}}}], "cursor": {}}, "t")
    return [d["s"] for d in r["cursor"]["firstBatch"]] if r.get("ok") == 1 else r["code"]


if not until(lambda: len(scores("text", query="hello", path="t") or []) == 5, 10):
    setup("the index finds nothing")
bad = []
text = {"query": "hello", "path": "t"}
for op, what in [
    *(("text", {**text, "fuzzy": f}) for f in (1, [], {"maxEdits": "1"}, {"maxEdits": 3}, {"prefixLength": -1}, {"prefixLength": nan})),
    *(("text", {**text, "score": {k: {"value": v}}}) for k in ("boost", "constant") for v in (inf, nan, -1)),
    *(("phrase", {**text, "slop": v}) for v in (-1, inf, "1")),
    *(("near", {"path": "n", "origin": o, "pivot": p}) for o, p in ((nan, 1), (inf, 1), (1, inf), (1, 0))),
    ("range", {"path": "n", "gt": nan}),
]:
    r = scores(op, **what)
    if not isinstance(r, int):
        bad.append(f"{op} {what}: {r}")
big = {"text": {**text, "score": {"boost": {"value": 1e308}}}}
for op, what in [
    ("text", {**text, "fuzzy": {"maxEdits": 1, "prefixLength": 2}}),
    ("phrase", {"query": "hello world", "path": "t", "slop": 2}),
    ("near", {"path": "n", "origin": 1, "pivot": 2}),
    ("compound", {"should": [big] * 3, "score": {"boost": {"value": 1e308}}}),
]:
    r = scores(op, **what)
    if isinstance(r, int) or not r or not all(map(math.isfinite, r)):
        bad.append(f"{op} {what}: {r}")
verdict(bad, "\n".join(bad) if bad else "all right")

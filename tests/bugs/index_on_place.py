"""An index on an item's place in an array, and filters with NaN for a bound, give the same answers as no index."""
from lab import *
nan = float("nan")
s = Server()
t, bad = s.c.t, []
docs = [{"a": [{"x": 1}]}, {"a": [{}]}, {"a": [5]}, {"a": [7, 8]}, {"a": {"0": 3}}, {"a": {"0": {"x": 1}}}, {"a": [None]}, {"a": []}, {"a": 4}, {}]
def fill(docs):
    for c in (t.with_index, t.without):
        c.drop()
        c.insert_many([{"_id": i, "b": 1, "c": v, **d} for i, (d, v) in enumerate(zip(docs, [6, 1, nan, "x", None, -3, 2.5, 0, 9, 1]))])
def ask(c, q, f):
    show = {"_id": 0, f: 1}
    yield "count", c.count_documents(q)
    yield "found", sorted(map(repr, c.find(q, show)))
    yield "groups", sorted(map(repr, c.aggregate([{"$match": q}, {"$group": {"_id": f"${f}", "n": {"$sum": 1}}}])))
# (the last of them keep the planner from some ways to answer)
for docs_now, keys in ((d, k) for d in (docs[:6], docs) for k in ([("a.0", 1)], [("b", 1), ("a.0", 1)], [("a.0.x", 1)], [("a.0", 1), ("b", 1)])):
    fill(docs_now)
    t.with_index.create_index(keys)
    f = next(k for k, _ in keys if k != "b")
    for cond in ({"$ne": None}, {"$ne": 5}, {"$gt": 1}, {"$exists": True}, {"$type": "object"}, 1, {"$in": [1, 5]}):
        for q in ({f: cond}, {"b": 1, f: cond}):
            for (what, got), (_, want) in zip(ask(t.with_index, q, f), ask(t.without, q, f)):
                if got != want:
                    bad.append(f"index {keys}, {q}, {what}: {got} in place of {want}")
t.with_index.drop_indexes()
t.with_index.create_index("c")
t.with_index.create_index([("c", 1), ("b", 1)])
for op in ("$gt", "$gte", "$lt", "$lte", "$eq"):
    for v in (nan, 1):
        for f in ("c", "b"):
            got, want = (sorted(map(repr, c.distinct(f, {"c": {op: v}}))) for c in (t.with_index, t.without))
            if got != want:
                bad.append(f"distinct {f} with {op} {v}: {got} in place of {want}")
print("\n".join(bad[:20]))
verdict(bad, f"{len(bad)} answers change with an index")

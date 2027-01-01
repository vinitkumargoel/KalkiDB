"""An index that has a field and a part of the same field gives the same answers as no index, in either order of the two."""
from lab import *

s = Server()
bad = []
ROWS = [{"_id": i, "t": "x", "a": v} for i, v in enumerate([5, "u1", {"b": 1}, {"b": None}, {}, [1, 2], [{"b": 3}], None, {"b": {"c": 1}}])] + [{"_id": 90, "t": "x"}]
for path in ("a.b", "a.0", "a.b.c"):
    for n, keys in enumerate([[("t", 1), (path, 1), ("a", 1)], [("t", 1), ("a", -1), (path, 1)], [(path, 1), ("a", 1)], [("a", 1), (path, 1)]]):
        for values in (ROWS[:5] + ROWS[7:], ROWS):   # with arrays, the index is another kind
            c = s.c.db[f"c{n}{path.replace('.', '')}{len(values)}"]
            c.insert_many(values)
            if " " in attempt(c.create_index, keys):   # (two arrays in one key are refused)
                continue
            def both(what, f):
                got = [sorted(map(repr, f({"hint": h}))) for h in (None, [("$natural", 1)], keys)]
                if got[0] != got[1] or got[2] != got[1]:
                    bad.append((what, keys, got))
            for q in ({"t": "x"}, {"t": "x", "a": {"$type": "string"}}, {"t": "x", "a": 5}, {"t": "x", path: None}, {path: {"$ne": 1}}, {"a": {"$gte": 1}}):
                both(f"find {q}", lambda h: c.find(q, {"_id": 0, "a": 1}, hint=h["hint"]))
                both(f"part {q}", lambda h: c.find(q, {"_id": 0, path: 1}, hint=h["hint"]))
                both(f"count {q}", lambda h: c.aggregate([{"$match": q}, {"$count": "n"}], **{k: dict(v) if v else v for k, v in h.items() if v}))
                both(f"sum {q}", lambda h: c.aggregate([{"$match": q}, {"$group": {"_id": None, "n": {"$sum": "$a"}}}], **{k: dict(v) for k, v in h.items() if v}))
for b in bad[:5]:
    print(*b, sep="\n  ")
verdict(bool(bad), f"{len(bad)} answers differ between an index and the documents")

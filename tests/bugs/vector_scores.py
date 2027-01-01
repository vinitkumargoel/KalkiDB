"""Scores of vectors are numbers in their range, however large the vectors are."""
from lab import *
import math
s = Server()
db, bad = s.c.t, []
for sim in ("cosine", "dotProduct", "euclidean"):
    c = db[sim]
    db.create_collection(sim)
    c.create_search_index({"name": "v", "type": "vectorSearch", "definition": {"fields": [{"type": "vector", "path": "v", "numDimensions": 2, "similarity": sim}]}})
    c.insert_many([{"_id": 0, "v": [1.0, 0.0]}, {"_id": 1, "v": [1e200, 1e200]}, {"_id": 2, "v": [1e308, -1e308]}, {"_id": 3, "v": [1e-200, 0.0]}])
    for q in ([1.0, 0.0], [1e200, 0.0], [1e308, 1e308]):
        got = list(c.aggregate([{"$vectorSearch": {"index": "v", "path": "v", "queryVector": q, "exact": True, "limit": 10}}, {"$project": {"s": {"$meta": "vectorSearchScore"}}}]))
        print(sim, q, [(d["_id"], d["s"]) for d in got])
        if not got or any(not math.isfinite(d["s"]) for d in got) or sim == "cosine" and any(not 0 <= d["s"] <= 1.0001 for d in got):
            bad.append(f"{sim} with {q}")
        if sim == "cosine" and got and abs(max(d["s"] for d in got if d["_id"] == 1 or True) - 1) > .2:
            bad.append(f"the best {sim} for {q} is {max(d['s'] for d in got)}")
verdict(bad, "; ".join(bad) or "all scores are numbers")

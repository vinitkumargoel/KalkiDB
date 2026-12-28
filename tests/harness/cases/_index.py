"""What the index_*.py modules build their cases from."""

NATURAL = {"$natural": 1}


def ix(key, **o): return {"key": key, "name": o.pop("name", None) or "_".join(f"{k}_{v}" for k, v in key.items()), **o}
def coll(docs, *indexes, **options): return {"c": {"docs": docs, "indexes": list(indexes), **({"options": options} if options else {})}}
def make(*specs, on="c", **k): return {"createIndexes": on, "indexes": list(specs), **k}
def upd(q, u, **k): return {"update": "c", "updates": [{"q": q, "u": u, **k}]}
def ins(*docs, **k): return {"insert": "c", "documents": list(docs), **k}


def find(f, hint=None, **k):
    """One query as a step. With a hint, its documents must equal those of the same query through every other hint."""
    group = k.pop("group", None); st = {"run": {"find": "c", "filter": f, **k}, "all": True, "unordered": "sort" not in k}
    if hint is not None: st["run"]["hint"] = hint
    if group: st["same"] = group
    return st

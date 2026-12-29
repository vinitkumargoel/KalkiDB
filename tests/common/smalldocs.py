"""Large documents, and random small changes to them, for smallchanges.py and smallset.py."""
import bson

def fresh(r, i):
    size = r.choice([10, 300, 3000, 5000, 20000, 90000])
    return {"_id": i, "n": r.randrange(1000), "f": r.random(), "s": "x" * 8, "k": r.randrange(5), "big": r.choice("abc") * size, "in": {"n": 0, "l": [{"n": j, "t": "abc"} for j in range(5)], "d": bson.Int64(5)}, "more": r.randbytes(size // 2), "end": 0}

def change(r, d):
    """An update and what it makes of the document."""
    d = {**d, "in": {**d["in"], "l": [dict(x) for x in d["in"]["l"]]}}; u = {}
    if r.random() < .5: return resize(r, d)
    for _ in range(r.choice([1, 1, 1, 2, 4])):
        w = r.randrange(9); j = r.randrange(5)
        if w == 0: u.setdefault("$inc", {})["n"] = 1
        elif w == 1: u.setdefault("$inc", {})["end"] = 3
        elif w == 2: u.setdefault("$set", {})["s"] = "".join(r.choice("abcdef") for _ in range(8))
        elif w == 3: u.setdefault("$inc", {})[f"in.l.{j}.n"] = 2
        elif w == 4: u.setdefault("$max", {})["in.d"] = bson.Int64(r.randrange(100))
        elif w == 5: u.setdefault("$set", {})["f"] = r.random()
        elif w == 6: u.setdefault("$set", {})["k"] = r.randrange(5)  # has an index
        elif w == 7: u.setdefault("$set", {})[f"in.l.{j}.t"] = r.choice(["abc", "abc", "longer"])
        else: u.setdefault("$bit", {})["in.n"] = {"xor": r.randrange(8)}
    for op, fields in u.items():
        for p, v in fields.items():
            at, *_ = [d]; ks = p.split(".")
            for k in ks[:-1]: at = at[int(k)] if isinstance(at, list) else at[k]
            k = ks[-1]
            if op == "$inc": at[k] = at[k] + v
            elif op == "$set": at[k] = v
            elif op == "$max": at[k] = max(at[k], v)
            else: at[k] = at[k] ^ v["xor"]
    return u, d

def resize(r, d):
    """The same with changes that make the document longer or shorter."""
    u = {}; new = {"n": r.randrange(5), "t": "x" * r.choice([1, 5, 40])}; l = d["in"]["l"]
    for w in r.sample(range(11), r.choice([1, 1, 2, 3])):
        if w == 0 and len(l) < 60 and not any("in.l" in f for f in u.values()): u.setdefault("$push", {})["in.l"] = new; l.append(new)
        elif w == 1 and len(l) > 5 and l is d["in"]["l"] and not any("in.l" in f for f in u.values()):
            if r.random() < .5 and l[-1]["t"] != "abc": u["$pop"] = {"in.l": 1}; l.pop()
            else: n = l[-1]["n"]; u["$pull"] = {"in.l": {"n": n, "t": {"$regex": "^x"}}}; d["in"]["l"] = l = [x for x in l if x["n"] != n or x["t"][0] != "x"]
        elif w == 2: d["s"] = "y" * r.randrange(60); u.setdefault("$set", {})["s"] = d["s"]
        elif w == 3 and "$unset" not in u: k = f"new{r.randrange(4)}"; d[k] = r.choice([1, "text", [1, 2], {"a": {"b": 1}}]); u.setdefault("$set", {})[k] = d[k]
        elif w == 4: k = f"new{r.randrange(4, 8)}"; u.setdefault("$unset", {})[k] = 1; d.pop(k, None)
        elif w == 5: k = f"new{r.randrange(4, 8)}"; u.setdefault("$push", {})[k] = 7; d[k] = d.get(k, []) + [7]
        elif w == 6: d["n"] = r.randrange(1 << 20); u.setdefault("$set", {})["n"] = d["n"]
        elif w == 7: k = f"in.o{r.randrange(3)}"; v = r.randrange(9); u.setdefault("$addToSet", {})[k] = v; a = d["in"].setdefault(k[3:], []); d["in"][k[3:]] = a if v in a else a + [v]
        elif w == 8 and len(d["big"]) < 200_000: d["big"] += "z"; u.setdefault("$set", {})["big"] = d["big"]
        elif w == 9: d["f"] = "text"[:r.randrange(5)] if isinstance(d["f"], float) else r.random(); u.setdefault("$set", {})["f"] = d["f"]
        elif w == 10: u.setdefault("$push", {})["log"] = {"$each": [r.randrange(99)], "$slice": -20}; d["log"] = (d.get("log", []) + [u["$push"]["log"]["$each"][0]])[-20:]
    a, b = u.get("$unset", {}), u.get("$push", {})
    if any(k in b for k in a) or not u: return u, None
    return u, d

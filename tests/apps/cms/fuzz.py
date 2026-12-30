#!/usr/bin/env python3
"""Random questions over content of mixed types with many overlapping indexes, random updates and random validation rules, on both servers.

    python3 fuzz.py [find|update|rules|names|joins|events|specs] [seed] [rounds]

Each round makes new indexes or rules. A difference is told with the answers without an index, which shows whether the choice of an index changes it."""
import os, random, sys
from lib import *
from values import *
import datetime as dt

ALL = "ALL" in os.environ                     # with it, what repro.py shows is asked too, so the list gets long
F = ["a", "b", "c", "d"]
def doc(r, i, odd=0.1):
    d = {"_id": i, "type": r.choice(["post", "page", "ad"]), "status": r.choice(["draft", "live"])}
    for k in F:
        if r.random() < .75: d[k] = value(r)
    if r.random() < .5: d["f"] = {r.choice(F): value(r) for _ in range(r.randint(0, 3))}
    if r.random() < odd: d[r.choice(["a.b", "$x", "名", "", "a.", "a.b.c"])] = value(r)
    return d
PATHS = ["a", "b", "c", "d", "a.b", "a.a", "b.a", "b.c", "c.a.b", "a.0", "b.1", "a.0.b", "f", "f.a", "f.b", "f.c", "f.a.b", "f.d.0", "名", "type"]
def path(r): return r.choice(PATHS)

def leaf(r, depth=0):
    v = lambda: value(r, 1)
    k = r.randrange(27)
    if k < 5: return {"$eq": v()} if r.random() < .6 else {"$ne": v()}
    if k < 10: return {r.choice(["$gt", "$gte", "$lt", "$lte"]): v()}
    if k < 11: x = v(); return {"$gte": x, "$lte": v()}
    if k < 14: return {r.choice(["$in", "$in", "$nin"]): [v() for _ in range(r.randint(0, 4))]}
    if k < 17: return {"$exists": r.random() < .6}
    if k < 19: return {"$type": r.choice(["string", "number", "int", "double", "null", "array", "object", "bool", "decimal", "undefined", "missing" if 0 else "date", ["int", "string"], ["null", "array"], "regex"])}
    if k == 19: return {"$size": r.randint(0, 3)}
    if k == 20: return {"$all": [v() for _ in range(r.randint(0, 3))]}
    if k < 23 and depth < 2: return {"$not": leaf(r, depth + 1)}
    if k < 25 and depth < 2: return {"$elemMatch": leaf(r, depth + 1) if r.random() < .5 else {r.choice(["a", "b", "0", "c"]): leaf(r, depth + 1) for _ in range(r.randint(1, 2))}}
    if k == 25: return {"$regex": r.choice(["a", "^a", "^b", "b$", "^", "é"]), "$options": r.choice(["", "", "i"])}
    return {"$mod": [2, r.randint(0, 1)]}
def filt(r, depth=0):
    q = {}
    for _ in range(r.choice([1, 1, 2, 2, 3])):
        x = r.random()
        if depth < 2 and x < .22: q[r.choice(["$and", "$or", "$or", "$nor"])] = [filt(r, depth + 1) for _ in range(r.randint(1, 3))]
        elif x < .27: q["$expr"] = {r.choice(["$eq", "$gt", "$lte", "$lt", "$gte", "$ne"]): [f"${path(r)}", {"$literal": value(r)}]}
        elif x < .33: q["type"] = r.choice(["post", "page", {"$in": ["ad", "post"]}])
        elif x < .37: q["status"] = r.choice(["draft", "live", {"$ne": "live"}])
        elif x < .42: q[path(r)] = value(r, 1) if r.random() < .8 else None
        else: q[path(r)] = leaf(r)
    return q
def partial(r):
    return r.choice([{"status": "live"}, {"a": {"$exists": True}}, {"b": {"$gt": 0}}, {"a": None}, {"c": {"$type": "string"}}, {"$or": [{"a": 1}, {"b": {"$gte": "a"}}]}, {"$and": [{"type": "post"}, {"b": {"$lte": 5}}]}, {"b": {"$in": [1, None, "a"]}}, {"f.a": {"$exists": True}}, {"a": {"$type": ["int", "double"] if ALL else ["string", "object"]}}, {"a": {"$gte": None}}, {"a": {}}, {"a.b": {"$exists": True}}])
COLL = [{"locale": "en", "strength": 2}, {"locale": "de", "strength": 1}, {"locale": "en", "numericOrdering": True}, {"locale": "fr", "caseLevel": True, "strength": 1}]
def index(r, n):
    k = r.random(); o = {}
    d = lambda: r.choice([1, 1, -1])
    if k < .12: key = {"$**": d()}
    elif k < .24: key = {r.choice(["a", "b", "f", "a.b", "f.a", "c"]) + ".$**": 1}
    elif k < .34:
        key = {"$**": 1}; o["wildcardProjection"] = r.choice([{"a": 1, "b": 1}, {"a": 0}, {"a.b": 1, "f": 1}, {"_id": 1, "f.a": 1}, {"b": 0, "f.c": 0, "_id": 0}, {"b.a": 1, "名": 1}])
    elif k < .52:
        w = r.choice(["f.$**", "a.$**", "b.$**"]); rest = [x for x in ["type", "status", "d", "c"] if r.random() < .4] or ["type"]; at = r.randint(0, len(rest)); key = {x: d() for x in [*rest[:at], w, *rest[at:]]}
        if r.random() < .2: key = {("$**" if x == w else x): v for x, v in key.items()}; o["wildcardProjection"] = {"f": 1, "a": 1} if r.random() < .5 else {**{x: 0 for x in key if x != "$**"}}
    else:
        ps = r.sample(PATHS, r.choice([1, 1, 2, 2, 3])); key = {p: d() for p in ps}
        if r.random() < .15: o["sparse"] = True
        if r.random() < .06: key = {ps[0]: "hashed"}; o = {}
    if "sparse" not in o and r.random() < .25: o["partialFilterExpression"] = partial(r)
    if r.random() < .15 and "hashed" not in key.values(): o["collation"] = r.choice(COLL)
    return {"key": key, "name": f"i{n}", **o}
def fill(p, c, r, n, **more):
    p.both({"create": c, **more}, "create"); docs = [doc(r, i) for i in range(n)]
    p.both({"insert": c, "documents": docs, "ordered": False}, "insert"); return docs
def reindex(p, c, r, most=7):
    p.both({"dropIndexes": c, "index": "*"}, "drop indexes"); ix = []
    for n in range(r.randint(1, most)):
        i = index(r, n)
        if not ALL and (any(".0" in k or ".1" in k for k in i["key"]) and (len(i["key"]) > 1 or "hashed" in i["key"].values())): continue
        a, b = p.ask({"createIndexes": c, "indexes": [i]})
        if differ(a, b, words=False): p.tell("index", differ(a, b, words=False), i, a, b); p.ask({"dropIndexes": c, "index": i["name"]})
        elif "ok" in a: ix.append(i)
    return ix
def tell_scan(p, cmd, ix, what, ordered=False):
    a, b = p.ask(cmd); d = differ(a, b, ordered, False)
    if not d: return a
    plain = {k: v for k, v in cmd.items() if k != "hint"}; plain["hint"] = {"$natural": 1}
    x, y = p.ask(plain); same = lambda s, t: differ(s, t, False, False) is None
    who = {(1, 0): "KALKIDB'S INDEX CHANGES IT", (0, 1): "mongodb's index changes it", (1, 1): "both steady", (0, 0): "both change"}[(int(same(a, x)), int(same(b, y)))]
    p.tell(f"{what} [{who}]", d, cmd, a, b, indexes=ix, scan=[x, y]); return a

def do_find(p, r, rounds):
    if not ALL: ENDS[:] = [None, 5]                                    # indexes change what MongoDB finds up to MaxKey
    if not ALL: NAMES[:] = [n for n in NAMES if "." not in n]          # no wildcard index has these
    for n in range(rounds):
        if n % 6 == 0: c = f"c{n}"; co = {"collation": r.choice(COLL)} if r.random() < .15 else {}; [d.drop_collection(f"c{n-6}") for d in p.dbs]; fill(p, c, r, r.choice([60, 200, 400, 1300]), **co)
        ix = reindex(p, c, r)
        for _ in range(60):
            q = filt(r); k = r.random(); co = {"collation": r.choice(COLL)} if r.random() < .15 else {}
            if k < .55: tell_scan(p, {"find": c, "filter": q, **co}, ix, "find")
            elif k < .65: s = {path(r): r.choice([1, -1]), "_id": 1}; tell_scan(p, {"find": c, "filter": q, "sort": s, "limit": r.choice([1, 5, 50, 0]), "skip": r.choice([0, 0, 3]), **co}, ix, "sorted", True)
            elif k < .72: tell_scan(p, {"count": c, "query": q, **co}, ix, "count")
            elif k < .78: s = path(r); tell_scan(p, {"find": c, "filter": q, "projection": {s: 1, "_id": r.randint(0, 1)}, **co}, ix, "projected")
            elif k < .90: tell_scan(p, {"aggregate": c, "pipeline": [{"$match": q}, *([{"$match": filt(r)}] if r.random() < .3 else []), {"$group": {"_id": {"$type": f"${path(r)}"}, "n": {"$sum": 1}}}], "cursor": {}, **co}, ix, "grouped")
            else:
                f = path(r); a, b = p.ask({"distinct": c, "key": f, "query": q, **co})
                if "values" in a and "values" in b and not co: a["values"], b["values"] = ({"x": sorted(map(raw, x["values"]))} for x in (a, b)); a["n"], b["n"] = (len(x["values"]["x"]) for x in (a, b))
                if not co and differ(a, b, words=False) and not ("n" in a and a["n"] == b.get("n")):           # which of 2 and 2.0 is told is open 
                    x, y = p.ask({"distinct": c, "key": f, "query": q, "hint": {"$natural": 1}}); l = lambda z: [bson.decode(e)["x"] for e in z["values"]["x"]] if "values" in z and isinstance(z["values"], dict) else z.get("values", z)
                    p.tell("distinct", differ(a, b), {"distinct": c, "key": f, "query": q}, {"v": l(a)}, {"v": l(b)}, indexes=ix, scan=[x, y])
        if n % 10 == 9: print(n + 1, sum(p.kinds.values()), flush=True)

def change(r):
    v = lambda: value(r, 1); out = {}
    for _ in range(r.choice([1, 1, 2, 3])):
        op = r.choice(["$set", "$set", "$unset", "$inc", "$mul", "$min", "$max", "$push", "$push", "$addToSet", "$pull", "$pull", "$pullAll", "$pop", "$rename", "$bit", "$setOnInsert", "$currentDate"[:0] or "$set"])
        f = path(r) + r.choice(["", "", "", ".$[]", ".$[x]", ".$", ".b", ".0", ".5"])
        out.setdefault(op, {})[f] = {"$inc": lambda: r.choice([1, 0.5, Int64(1), Decimal128("0.1"), 0]), "$mul": lambda: r.choice([2, 0.5, Decimal128("2")]), "$push": lambda: r.choice([v(), {"$each": [v() for _ in range(r.randint(0, 3))], **({"$position": r.randint(-2, 3)} if r.random() < .5 else {}), **({"$sort": r.choice([1, -1, {"a": 1}, {"b.a": -1, "a": 1}])} if r.random() < .5 else {}), **({"$slice": r.randint(-3, 3)} if r.random() < .5 else {})}]),
            "$addToSet": lambda: r.choice([v(), {"$each": [v(), v()]}]), "$pull": lambda: r.choice([v(), leaf(r), {r.choice(["a", "b"]): leaf(r)}]), "$pullAll": lambda: [v(), v()], "$pop": lambda: r.choice([1, -1]), "$rename": lambda: path(r), "$bit": lambda: {r.choice(["and", "or", "xor"]): r.choice([1, 3, Int64(6)])}}.get(op, v)()
    return out
def pipe(r):
    v = lambda: {"$literal": value(r, 1)}; e = lambda: r.choice([v, lambda: f"${path(r)}", lambda: {"$ifNull": [f"${path(r)}", v()]}, lambda: {"$mergeObjects": ["$f", {"k": v()}]}, lambda: {"$setField": {"field": {"$literal": r.choice(NAMES)}, "input": r.choice(["$f", "$$ROOT", "$a"]), "value": e()}}, lambda: {"$getField": {"field": {"$literal": r.choice(["a.b", "$x", "", "a"])}, "input": "$$ROOT"}}, lambda: "$$REMOVE", lambda: {"$cond": [{"$gt": [f"${path(r)}", v()]}, v(), f"${path(r)}"]}, lambda: {"x": e(), "a": v()}, lambda: [e(), v()]])()
    return [r.choice([lambda: {"$set": {path(r): e() for _ in range(r.randint(1, 2))}}, lambda: {"$unset": r.sample(PATHS, r.randint(1, 2))}, lambda: {"$replaceWith": {"$mergeObjects": ["$$ROOT", {r.choice(F): e()}]}}, lambda: {"$project": {k: r.choice([1, e()]) for k in r.sample(F + ["type", "f"], 3)}}])() for _ in range(r.randint(1, 3))]
def do_update(p, r, rounds):
    for n in range(rounds):
        c = f"u{n % 3}"; [d.drop_collection(c) for d in p.dbs]; docs = fill(p, c, r, 40); ix = reindex(p, c, r, 4)
        if r.random() < .5: p.both({"collMod": c, "validator": rule(r), "validationLevel": r.choice(["strict", "moderate"]), "validationAction": "error"}, "rule", words=False)
        for _ in range(60):
            i = {"_id": r.randrange(44)}; k = r.random(); u = change(r) if r.random() < .7 else pipe(r); q = {**i, **(filt(r, 2) if r.random() < .4 else {})}
            lf = leaf(r)
            while "$all" in str(lf): lf = leaf(r)         # MongoDB refuses {$all: []} here
            af = [{"x": lf} if r.random() < .5 else {"x.a": lf}] if ".$[x]" in str(u) else []
            if k < .55: p.both({"findAndModify": c, "query": q, "update": u, "new": r.random() < .7, "upsert": r.random() < .15, **({"arrayFilters": af} if af else {})}, "update one", indexes=ix, was=p.dbs[0][c].find_one(i) if 0 else None)
            elif k < .8: p.both({"update": c, "updates": [{"q": q, "u": u, "multi": False, "upsert": r.random() < .2, **({"arrayFilters": af} if af else {})}]}, "update", indexes=ix)
            elif k < .9: p.both({"update": c, "updates": [{"q": i, "u": {k: v for k, v in doc(r, 0, .5).items() if k != "_id"}}]}, "replace")
            else: p.both({"delete": c, "deletes": [{"q": i, "limit": 1}]}, "delete")
            for d in p.dbs: d[c].delete_many({"_id": {"$type": "objectId"}})        # ids that the servers made
        tell_scan(p, {"find": c, "sort": {"_id": 1}, "filter": {}}, ix, "all", True)
        for _ in range(15): tell_scan(p, {"find": c, "filter": filt(r)}, ix, "find after")
        if n % 10 == 9: print(n + 1, sum(p.kinds.values()), flush=True)

def schema(r, depth=0):
    s = {}; v = lambda: value(r, 2); num = lambda: r.choice([0, 1, 2, 0.5, Int64(3), Decimal128("1.5")])
    T = ["string", "number", "int", "long", "double", "decimal", "null", "array", "object", "bool", "date", "objectId", "binData", "regex", "timestamp", "minKey"]
    for _ in range(r.choice([1, 1, 2, 2, 3])):
        k = r.randrange(24); sub = lambda: schema(r, depth + 1) if depth < 3 else {}
        s.update([lambda: {"bsonType": r.choice(T)}, lambda: {"bsonType": r.sample(T, 2)}, lambda: {"type": r.choice(["string", "number", "array", "object", "null", "boolean"])}, lambda: {"enum": [v() for _ in range(3)]}, lambda: {"minimum": num(), **({"exclusiveMinimum": r.random() < .5} if r.random() < .5 else {})}, lambda: {"maximum": num()}, lambda: {"multipleOf": r.choice([1, 2, 0.5, Decimal128("0.1")])},
            lambda: {"minLength": r.randint(0, 2)}, lambda: {"maxLength": r.randint(0, 2)}, lambda: {"pattern": r.choice(["^a", "b", "é"])}, lambda: {"minItems": r.randint(0, 2)}, lambda: {"maxItems": r.randint(0, 2)}, lambda: {"uniqueItems": True}, lambda: {"items": sub() if r.random() < .6 else [sub(), sub()], **({"additionalItems": r.choice([False, sub()])} if r.random() < .5 else {})},
            lambda: {"required": r.sample(["a", "b", "c", "f", "a.b", "$x", "名", "0"], r.randint(1, 2))}, *[lambda: {"properties": {r.choice([*F, "f", "a.b", "名", "$x", "", "0"]): sub() for _ in range(r.randint(1, 3))}, **({"additionalProperties": r.choice([False, True, sub()])} if r.random() < .3 else {})}] * 3, lambda: {"patternProperties": {r.choice(["^a", "b", "."]): sub()}},
            lambda: {"dependencies": {r.choice(F): r.choice([[r.choice(F)], sub()])}}, lambda: {"minProperties": r.randint(0, 3)}, lambda: {"maxProperties": r.randint(1, 4)}, lambda: {r.choice(["anyOf", "allOf", "oneOf"]): [sub() for _ in range(r.randint(1, 3))]}, lambda: {"not": sub()}][min(k, 21)]())
    if r.random() < .15: s["title"] = "t" + str(depth)
    if r.random() < .15: s["description"] = "described " + str(depth)
    return s
def rule(r):
    k = r.random()
    if k < .5: return {"$jsonSchema": schema(r)}
    if k < .7: return filt(r)
    if k < .85: return {"$or": [{"type": t, "$jsonSchema": schema(r)} for t in ("post", "page")] + [{"type": "ad"}]}
    return {"$and": [filt(r), {"$jsonSchema": schema(r)}, {"$expr": {r.choice(["$ne", "$gt"]): [f"${path(r)}", f"${path(r)}"]}}]}
def do_rules(p, r, rounds):
    for n in range(rounds):
        c = f"r{n % 3}"; [d.drop_collection(c) for d in p.dbs]; v = rule(r); fill(p, c, r, 25)
        for m in range(5):
            v = rule(r); lv = r.choice(["strict", "strict", "moderate"]); o = p.both({"collMod": c, "validator": v, "validationLevel": lv, "validationAction": "error"}, "change rule", words=False)
            if "error" in o: continue
            for _ in range(8): i = r.randrange(1000, 10**9); p.both({"insert": c, "documents": [doc(r, i, .3)]}, "insert", rule=v)
            for _ in range(8): p.both({"update": c, "updates": [{"q": {"_id": r.randrange(25)}, "u": change(r) if r.random() < .6 else pipe(r)}]}, "update under a rule", rule=v, level=lv)
            p.both({"find": c, "filter": {"$nor": [v]}, "sort": {"_id": 1}}, "invalid", True)
            a, b = p.ask({"validate": c}); 
            if (a.get("nNonCompliantDocuments"), a.get("valid")) != (b.get("nNonCompliantDocuments"), b.get("valid")): p.tell("validate", "count", {"validate": c}, a, b, rule=v)
        if n % 20 == 19: print(n + 1, sum(p.kinds.values()), flush=True)

def do_names(p, r, rounds):
    """Every way to say a name that is no path."""
    N = NAMES
    def ex(d=0):
        v = lambda: {"$literal": value(r, 2)}; n = lambda: r.choice(N); o = lambda: r.choice(["$f", "$$ROOT", "$g", ex(d + 1) if d < 3 else "$f"])
        return r.choice([lambda: {"$getField": {"field": {"$literal": n()}, "input": o()}}, lambda: {"$setField": {"field": {"$literal": n()}, "input": o(), "value": ex(d + 1) if d < 3 else v()}}, lambda: {"$unsetField": {"field": {"$literal": n()}, "input": o()}}, lambda: {"$arrayToObject": {"$map": {"input": {"$objectToArray": o()}, "in": {"k": {"$concat": ["$$this.k", r.choice(["", ".", "$", "x"])]}, "v": "$$this.v"}}}},
            lambda: {"$mergeObjects": [o(), o()]}, lambda: f"$f.{r.choice(['price', '名前', 'größe', '0', 'a b', 'length', '__proto__'])}", v, lambda: {"$getField": n() if r.random() < .5 else {"$concat": ["price", ".eur"]}}, lambda: {"$reduce": {"input": {"$objectToArray": o()}, "initialValue": {}, "in": {"$mergeObjects": ["$$value", {"$arrayToObject": [[["$$this.k", "$$this.v"]]]}]}}}, lambda: {"$let": {"vars": {"q": o()}, "in": {"$getField": {"field": {"$literal": n()}, "input": "$$q"}}}}])()
    for n in range(rounds):
        c = f"n{n % 3}"; [d.drop_collection(c) for d in p.dbs]
        docs = [{"_id": i, "f": {k: value(r) for k in r.sample(N, r.randint(0, 6))}, "g": value(r), **{k: value(r, 2) for k in r.sample(N, 2) if k != "_id"}} for i in range(30)]
        for d in docs: p.both({"insert": c, "documents": [d]}, "insert an odd name")
        ix = []
        for k in r.sample([{"$**": 1}, {"f.$**": 1}, {"g": 1, "f.$**": 1}, {"f.price": 1}, {"f.price.eur": 1}, {"f.名前": -1, "f.0": 1}, {"f.a.b.c": 1}, {"$**": "text"}, {"f": 1}], 3):
            i = {"key": k, "name": f"i{len(ix)}"}; ix.append(i); p.both({"createIndexes": c, "indexes": [i]}, "index")
        for _ in range(60):
            k = r.random(); w = r.choice(N)
            if k < .4: p.both({"aggregate": c, "pipeline": [{"$sort": {"_id": 1}}, {"$project": {"x": ex()}}], "cursor": {}}, "expression", True)
            elif k < .55: tell_scan(p, {"find": c, "filter": {f"f.{w}": leaf(r)}}, ix, "find an odd name")
            elif k < .62: tell_scan(p, {"find": c, "filter": {"f": r.choice(docs)["f"]}}, ix, "find by the whole object")
            elif k < .70: p.both({"find": c, "filter": {}, "projection": {f"f.{w}": r.choice([0, 1])}, "sort": {"_id": 1}}, "project an odd name", True)
            elif k < .85: p.both({"findAndModify": c, "query": {"_id": r.randrange(33)}, "update": r.choice([[{"$set": {"f": ex()}}], [{"$replaceWith": {"$setField": {"field": {"$literal": w}, "input": "$$ROOT", "value": ex()}}}], {"$set": {f"f.{w}": value(r)}}, {"$set": {w: value(r)}}, {"$unset": {f"f.{w}": 1}}, {"$rename": {f"f.{w}": f"f.{r.choice(N)}"}}, {"$set": {"f": {w: 1}}}, {"$set": {"g": {w: {"$x": 1}}}}, {"$push": {"g": {w: 1}}}, {w: 1, "f": {w: 2}}]), "new": True, "upsert": r.random() < .3}, "update an odd name", indexes=ix)
            elif k < .93: p.both({"aggregate": c, "pipeline": [{"$group": {"_id": ex(), "n": {"$sum": 1}}}], "cursor": {}}, "group by an odd name")
            else: p.both({"aggregate": c, "pipeline": [{"$match": {"$expr": {r.choice(["$eq", "$gt"]): [ex(), ex()]}}}], "cursor": {}}, "$expr with an odd name")
        p.both({"find": c, "filter": {}, "sort": {"_id": 1}}, "all", True)
        if n % 20 == 19: print(n + 1, sum(p.kinds.values()), flush=True)

def do_joins(p, r, rounds):
    """References several levels deep with fallbacks, through views, with and without indexes on what is joined."""
    ENDS[:] = [None, 5]          # MongoDB makes {"": MaxKey} of MaxKey between two of these stages
    def inner(d):
        out = []
        if r.random() < .5: out.append({"$match": r.choice([filt(r, 1), {"$expr": {r.choice(["$eq", "$in", "$gt"]): r.choice([["$a", "$$x"], ["$_id", "$$x"], ["$$x", "$b"], ["$_id", "$$l"]])}}])})
        if d < 3 and r.random() < .5: out.append(look(d + 1))
        if r.random() < .3: out.append({"$set": {"t": {"$ifNull": [f"${path(r)}", "$$x"]}}})
        if r.random() < .3: out += [{"$sort": {path(r): 1, "_id": 1}}, {"$limit": 2}]
        if r.random() < .3: out.append({"$project": r.choice([{"a": 1, "t": 1}, {"b": 0}, {"q": "$$x"}, {"r": {"$size": {"$ifNull": ["$as", []]}}}])})
        return out
    def look(d=0):
        l = {"from": r.choice(["x", "y", "v"]), "as": r.choice(["as", "as", "b", "f.a"])}
        k = r.random()
        if k < .7: l.update(localField=r.choice(PATHS + ["_id", "refs"]), foreignField=r.choice(PATHS + ["_id", "refs"]))
        if k > .4: l.update(let={"x": r.choice([f"${path(r)}", "$_id", {"$ifNull": [f"${path(r)}", "$b"]}]), "l": {"$cond": [{"$isArray": "$refs"}, "$refs", []]}}, pipeline=inner(d))
        return {"$lookup": l}
    for n in range(rounds):
        [d.client.drop_database(d.name) for d in p.dbs]
        for c in "xy": p.both({"create": c}); p.both({"insert": c, "documents": [{**doc(r, i), "refs": [r.randrange(30) for _ in range(r.randint(0, 3))]} for i in range(30)]})
        p.both({"create": "v", "viewOn": "y", "pipeline": r.choice([[{"$match": filt(r)}], [look(2)], [{"$set": {"a": "$b"}}], [{"$unwind": "$refs"}], [{"$sort": {"_id": -1}}, {"$limit": 20}]])}, "view", words=False)
        ix = [reindex(p, c, r, 4) for c in "xy"]
        for _ in range(40):
            pl = [{"$match": filt(r)}] if r.random() < .3 else []; pl.append(look())
            if r.random() < .3: pl += [{"$unwind": {"path": "$as", "preserveNullAndEmptyArrays": r.random() < .5, "includeArrayIndex": "ix"}}]
            if r.random() < .3: pl.append({"$match": {r.choice(["as.a", "as.type", "as", "as.0.b", "type"]): leaf(r)}})
            if r.random() < .15: pl.append({"$graphLookup": {"from": r.choice("xyv"), "startWith": "$refs", "connectFromField": "refs", "connectToField": "_id", "as": "g", "maxDepth": 2, "restrictSearchWithMatch": filt(r, 2)}}); pl.append({"$set": {"g": {"$sortArray": {"input": "$g", "sortBy": {"_id": 1}}}}})
            tell_scan(p, {"aggregate": r.choice("xyv"), "pipeline": pl, "cursor": {}}, ix, "join")
        if n % 10 == 9: print(n + 1, sum(p.kinds.values()), flush=True)

def do_events(p, r, rounds):
    """What change streams tell of updates to fields with odd names, with images and split paths."""
    def odd():
        k = lambda: r.choice(NAMES + ["a", "b", "0"]); w, v = k(), lambda: value(r, 1)
        return r.choice([lambda: {"$set": {f"f.{w}": v()}}, lambda: {"$set": {w: v(), "g": {w: v()}}}, lambda: {"$unset": {f"f.{w}": 1, "g": 1}}, lambda: [{"$set": {"f": {"$setField": {"field": {"$literal": w}, "input": "$f", "value": {"$literal": v()}}}}}], lambda: [{"$replaceWith": {"$setField": {"field": {"$literal": w}, "input": "$$ROOT", "value": {"$literal": v()}}}}],
            lambda: [{"$set": {"f": {"$unsetField": {"field": {"$literal": w}, "input": "$f"}}}}], lambda: [{"$replaceWith": {"$unsetField": {"field": {"$literal": w}, "input": "$$ROOT"}}}], lambda: {"$push": {"l": {"$each": [{w: v()}], "$slice": -4}}}, lambda: {"$set": {f"l.{r.randint(0, 5)}.{k()}": v()}}, lambda: {"$set": {f"l.$[].{k()}": v()}}, lambda: {"$rename": {f"f.{w}": f"f.{k()}"}}, lambda: change(r), lambda: pipe(r),
            lambda: [{"$set": {"f": {"$mergeObjects": ["$f", {"$arrayToObject": [[{"k": w, "v": {"$literal": v()}}, {"k": k(), "v": {"$literal": v()}}]]}]}}}], lambda: [{"$set": {"l": {"$map": {"input": {"$cond": [{"$isArray": "$l"}, "$l", []]}, "in": {"$cond": [{"$gt": [{"$rand": {}}, 2]}, "$$this", {"$mergeObjects": [{"$cond": [{"$eq": [{"$type": "$$this"}, "object"]}, "$$this", {}]}, {"z": v() if r.random() < .3 else 1}]}]}}}}}]])()
    for n in range(rounds):
        c = f"e{n % 3}"; [d.drop_collection(c) for d in p.dbs]; p.both({"create": c, "changeStreamPreAndPostImages": {"enabled": True}})
        docs = [{"_id": i, "f": {k: value(r) for k in r.sample(NAMES, 4)}, "l": [{r.choice(NAMES): value(r, 2)} for _ in range(4)], "pad": "x" * 200} for i in range(12)]; p.both({"insert": c, "documents": docs})
        if r.random() < .3: reindex(p, c, r, 3)
        o = {"full_document": r.choice(["default", "updateLookup", "whenAvailable"]), "full_document_before_change": r.choice(["off", "whenAvailable"]), "show_expanded_events": r.random() < .8, "max_await_time_ms": 50}
        pl = r.choice([[], [], [{"$match": {f"updateDescription.updatedFields.f.{r.choice(['price', '名前', '0'])}": {"$exists": True}}}], [{"$match": {"updateDescription.removedFields": {"$ne": []}}}], [{"$project": {"updateDescription": 1, "documentKey": 1}}]])
        ss = [d[c].with_options(codec_options=OPTS).watch(pl, **o) for d in p.dbs]; cmds = []
        for _ in range(60):
            q = {"_id": r.randrange(12)}; u = odd(); a, b = p.ask({"update": c, "updates": [{"q": q, "u": u}]}); cmds.append({"q": q, "u": u})
        for d in p.dbs: d[c].insert_one({"_id": "end", "updateDescription": 1}); d.drop_collection(c)
        def all_of(s):
            out = []
            while s.alive:
                e = s.try_next()
                if e is None or e.get("operationType") == "invalidate" or len(out) > 200: break
                out.append({k: v for k, v in e.items() if k not in ("_id", "clusterTime", "wallTime", "collectionUUID", "lsid", "txnNumber")})
            return out
        import time; time.sleep(.05); a, b = (all_of(s) for s in ss); p.n += len(a); [s.close() for s in ss]
        if len(a) != len(b): p.tell("events", "number", {"watch": pl, **o}, {"rows": a}, {"rows": b}); continue
        for x, y in zip(a, b):
            if raw(x) != raw(y): p.tell("events", "order of fields" if loose(x) == loose(y) else "content", {"watch": pl, **o, "updates of it": [m for m in cmds if m["q"]["_id"] == x.get("documentKey", {}).get("_id")]}, x, y); break
        if n % 10 == 9: print(n + 1, sum(p.kinds.values()), flush=True)

def do_specs(p, r, rounds):
    """Definitions of indexes, rules, views and collections, right and wrong ones."""
    bad = lambda good: r.choice([good, good, good, value(r, 2)])
    for n in range(rounds):
        if n % 50 == 0: [d.client.drop_database(d.name) for d in p.dbs]; p.both({"insert": "s", "documents": [{"_id": i, "a": i} for i in range(5)]})
        k = r.random(); c = f"s{n % 5}"
        if k < .45:
            i = index(r, 0)
            one = r.random()                       # one mistake at a time: which of several is told is left open
            if one < .5:
                w = r.choice(["sparse", "unique", "hidden", "expireAfterSeconds", "wildcardProjection", "partialFilterExpression", "collation", "weights", "v", "zzz", "background", "bits", "default_language", "prepareUnique"]); i[w] = r.choice([True, False, 1, 0, value(r, 2), {"a": 1, "b": 0}, {"$**": 1}, {"a.b": 1, "a": 1}, {}, partial(r), {"locale": "xx"}])
            elif one < .85: i = {"name": "i0"}; i["key"] = r.choice([{"$**": 0}, {"a.$**": -1, "b.$**": 1}, {"a.$**.b": 1}, {"$**": 1, "a": 1}, {"a": 1, "a.$**": 1}, {"$a": 1}, {"a.": 1}, {".a": 1}, {"": 1}, {"a..b": 1}, {"a": "wild"}, {"$**": "hashed"}, {"$**": "2dsphere"}, {"a": 1.5}, {"a": "text", "$**": "text"}, {"_id": 1, "$**": 1}, {"f.$**": 1, "f.a": 1}, {"a": 2**40}, {"a": float("nan")}, {"a": Decimal128("1")}, {"a": -0.0}, {"a.$id": 1}, {"a.$ref": 1}, {"a.$b": 1}, {"名.$**": 1}, {"$**": 1, "_id": 1}])
            else: i["name"] = r.choice(["", "*", "_id_", "a.b", "$x", 5, "名"])
            if one < .85: p.both({"dropIndexes": "s", "index": "*"})
            before = p.kinds.total(); p.both({"createIndexes": "s", "indexes": [i]}, "createIndexes"); p.both({"listIndexes": "s"}, "listIndexes", True)
            if p.kinds.total() > before: p.ask({"dropIndexes": "s", "index": "*"}); continue
            if r.random() < .5: p.both({"dropIndexes": "s", "index": r.choice(["*", "i0", i["key"], ["i0"], ["i0", "zz"], "_id_"])}, "dropIndexes")
        elif k < .8:
            s = schema(r); t = s
            while r.random() < .6 and isinstance(t, dict) and [v for v in t.values() if isinstance(v, dict)]: t = r.choice([v for v in t.values() if isinstance(v, dict)])
            if r.random() < .8: t[r.choice(["bsonType", "type", "enum", "minimum", "exclusiveMinimum", "exclusiveMaximum", "multipleOf", "maxLength", "pattern", "minItems", "uniqueItems", "items", "additionalItems", "required", "properties", "additionalProperties", "patternProperties", "dependencies", "minProperties", "anyOf", "not", "title", "description", "$ref", "$schema", "default", "definitions", "format", "id", "const", "if", "encrypt", "zz", ""])] = r.choice([value(r), value(r), {}, [], [{}], {"a": 1}, {"a": {}}, "a", "integer", ["a", "a"], -1, 1.5, [1, 1.0], {"a": []}, {"(": {}}, "(", ["number", "string"], ["int", "int"]])
            v = {"$jsonSchema": s} if t is not s or r.random() < .5 else {"$and": [{"$jsonSchema": s}, r.choice([{"$where": "1"}, {"$text": {"$search": "a"}}, {"$near": [1, 1]}, {"a": {"$near": [0, 0]}}, {"$expr": {"$eq": ["$a", "$$NOW"]}}, {"$expr": {"$zz": 1}}, {"a": {"$zz": 1}}, {"$alwaysTrue": 1}, {"$alwaysFalse": 1}, {"$sampleRate": 1.0}, filt(r)])]}
            o = {r.choice(["validationLevel", "validationAction"]): r.choice(["strict", "moderate", "off", "error", "warn", "errorAndLog", "x", 1])} if r.random() < .15 else {}
            before = p.kinds.total(); p.both({"collMod": "s", "validator": v, **o} if r.random() < .5 else {"create": c, "validator": v, **o}, "validator")
            if p.kinds.total() > before: p.ask({"collMod": "s", "validator": {}}); p.ask({"drop": c}); continue
            p.both({"insert": "s", "documents": [doc(r, n + 100)]}, "insert"); p.both({"find": "s", "filter": v, "sort": {"_id": 1}}, "find by it", True)
            a, b = p.ask({"listCollections": 1, "filter": {"type": "collection"}}); f = lambda x: {"x": sorted((d["name"], raw(d["options"])) for d in x["rows"])}
            if f(a) != f(b): p.tell("listCollections", "options", {}, a, b)
            if n % 5 == 4: p.both({"drop": c}); p.both({"collMod": "s", "validator": {}})
        else:
            pl = r.choice([[{"$match": filt(r)}], [{"$project": {r.choice(NAMES): 1}}], [{"$out": "x"}], [{"$lookup": {"from": f"v{r.randint(0, 3)}", "as": "x", "pipeline": []}}], [{"$unionWith": f"v{r.randint(0, 3)}"}], [{"$set": {r.choice(NAMES): value(r)}}], [{"$zz": 1}], [{"$match": {"$text": {"$search": "a"}}}], [{"$facet": {"a": [{"$lookup": {"from": "v1", "as": "x", "pipeline": []}}]}}], {}, [1], pipe(r)])
            p.both({"create": f"v{r.randint(0, 3)}", "viewOn": r.choice(["s", "s", "nope", f"v{r.randint(0, 3)}"]), "pipeline": pl} if r.random() < .6 else {"collMod": f"v{r.randint(0, 3)}", "viewOn": r.choice(["s", f"v{r.randint(0, 3)}"]), "pipeline": pl}, "view"); p.both({"find": f"v{r.randint(0, 3)}", "filter": {}}, "read a view")
            if r.random() < .3: p.both({"drop": f"v{r.randint(0, 3)}"}, "drop")
        if n % 500 == 499: print(n + 1, sum(p.kinds.values()), flush=True)

if __name__ == "__main__":
    what = (sys.argv[1:2] or ["find"])[0]; seed = int((sys.argv[2:3] or [1])[0]); rounds = int((sys.argv[3:4] or [30])[0])
    p = Pair(f"fuzz_{what}_{seed}"); {"find": do_find, "update": do_update, "rules": do_rules, "names": do_names, "joins": do_joins, "events": do_events, "specs": do_specs}[what](p, random.Random(seed), rounds); sys.exit(p.summary())

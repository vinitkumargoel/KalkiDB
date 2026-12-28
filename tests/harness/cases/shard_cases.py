"""Random questions to a collection that lies on two shards. Whatever depends on the order in which shards answer is sorted or left out."""
import functools
import random

from bson import Code, Decimal128, Int64
from bson.son import SON
from pymongo.errors import PyMongoError

CASES = []
WORDS = ["cat", "dog", "bird", "fish", "red", "blue", "old", "new"]
KEYS = [{"k": 1}, {"_id": "hashed"}, {"k": 1, "g": 1}, {"g": "hashed", "k": 1}]


def number(R):
    return R.choice([R.randrange(-5, 60), R.random() * 9, Int64(R.randrange(9)), Decimal128(str(R.randrange(99) / 10)), R.randrange(50)])


def documents(R):
    for i in range(R.randrange(150, 260)):
        d = {"_id": i, "k": R.randrange(50), "g": R.randrange(7), "v": number(R), "t": " ".join(R.choices(WORDS, k=R.randrange(1, 7))), "o": {"x": R.randrange(5), "y": R.choice(["a", "B", "c", None])}}
        d["l"] = [R.randrange(8) for _ in range(R.randrange(5))]
        for f in ("v", "l", "o", "t"):
            if R.random() < 0.08 and f != "l":  # $push would fail there, after changing as much as chance has it
                d[f] = None if f != "t" else "cat"
            elif R.random() < 0.05:
                del d[f]
        yield d


def condition(R):
    a, b = sorted(R.sample(range(50), 2))
    return R.choice([
        {}, {"k": a}, {"k": {"$gte": a, "$lt": b}}, {"g": R.randrange(7)}, {"_id": {"$in": R.sample(range(260), 9)}}, {"_id": {"$gt": a}, "g": {"$ne": 3}},
        {"$or": [{"k": a}, {"g": 1}]}, {"k": {"$in": [a, b, 3]}, "v": {"$gt": 5}}, {"l": R.randrange(8)}, {"o.x": {"$lt": 3}}, {"v": None}, {"t": {"$regex": "^c"}}, {"k": a, "g": 2}, {"k": {"$type": "string"}}])


def order(R):
    return SON([(f, R.choice([1, -1])) for f in R.sample(["k", "g", "v", "o.x", "o.y", "l"], R.randrange(3))] + [("_id", R.choice([1, -1]))])


SCORE = {"$meta": "textScore"}


def accumulators(R):
    e = R.choice(["$v", "$k", "$_id", "$o.x", {"$multiply": ["$k", 2]}, {"$size": {"$ifNull": ["$l", []]}}])
    by = order(R)
    every = {
        "sum": {"$sum": e}, "avg": {"$avg": "$k"}, "min": {"$min": e}, "max": {"$max": e}, "n": {"$count": {}}, "top": {"$top": {"sortBy": by, "output": ["$_id", e]}}, "bottomN": {"$bottomN": {"n": 3, "sortBy": by, "output": "$_id"}},
        "maxN": {"$maxN": {"input": "$k", "n": 4}}, "minN": {"$minN": {"input": "$_id", "n": 2}}, "first": {"$first": "$_id"}, "last": {"$last": e}, "push": {"$push": "$_id"}, "firstN": {"$firstN": {"input": "$_id", "n": 3}},
        "dev": {"$stdDevPop": "$k"}, "median": {"$median": {"input": "$k", "method": "approximate"}}, "merged": {"$mergeObjects": "$o"}}
    return {k: every[k] for k in R.sample(list(every), R.randrange(1, 5))}


def stages(R):
    out = [{"$match": condition(R)}] if R.random() < 0.6 else []
    for _ in range(R.randrange(1, 4)):
        out += R.choice([
            lambda: [{"$sort": order(R)}, {"$group": {"_id": R.choice(["$g", "$k", None, {"g": "$g", "x": "$o.x"}, "$_id"]), **accumulators(R)}}, {"$sort": {"_id": 1}}],
            lambda: [{"$sort": order(R)}, {"$skip": R.randrange(1, 20)}, {"$limit": R.randrange(1, 30)}],
            lambda: [{"$sort": order(R)}, {"$limit": R.randrange(1, 40)}],
            lambda: [{"$addFields": {"z": {"$add": ["$k", "$g"]}, "k": R.choice(["$k", {"$mod": ["$k", 5]}, "$$REMOVE"])}}],
            lambda: [{"$project": {"k": 1, "g": 1, "x": "$o.x"}}],
            lambda: [{"$unwind": {"path": "$l", "includeArrayIndex": "at", "preserveNullAndEmptyArrays": R.random() < 0.5}}, {"$sort": {"_id": 1, "at": 1}}],
            lambda: [{"$lookup": {"from": R.choice(["s", "u"]), "localField": R.choice(["g", "k", "_id"]), "foreignField": R.choice(["_id", "k"]), "as": "j"}}, {"$addFields": {"j": {"$sortArray": {"input": "$j._id", "sortBy": 1}}}}],
            lambda: [{"$lookup": {"from": "s", "let": {"g": "$g"}, "pipeline": [{"$match": {"$expr": {"$eq": ["$k", "$$g"]}}}, {"$sort": {"_id": 1}}, {"$limit": 2}, {"$project": {"v": 1}}], "as": "j"}}],
            lambda: [{"$unionWith": {"coll": R.choice(["u", "s"]), "pipeline": [{"$match": condition(R)}]}}, {"$sort": SON([(f, 1) for f in ("_id", "k", "v", "t", "l", "j", "w", "x", "z", "at")])}, {"$limit": 50}],
            lambda: [{"$setWindowFields": {"partitionBy": R.choice(["$g", "$k", None]), "sortBy": {"_id": 1}, "output": {"w": {R.choice(["$sum", "$max", "$push"]): "$k", "window": {"documents": R.choice([["unbounded", "current"], [-2, 1]])}}}}}],
            lambda: [{"$facet": {"a": [{"$sort": order(R)}, {"$limit": 3}], "b": [{"$group": {"_id": "$g", "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}]}}],
            lambda: [{"$bucket": {"groupBy": "$k", "boundaries": [0, 10, 25, 60], "default": "other", "output": {"n": {"$sum": 1}, "s": {"$sum": "$k"}}}}],
            lambda: [{"$count": "n"}], lambda: [{"$sortByCount": "$g"}, {"$sort": {"count": 1, "_id": 1}}],
            lambda: [{"$graphLookup": {"from": "s", "startWith": "$g", "connectFromField": "g", "connectToField": "_id", "maxDepth": 3, "as": "j"}}, {"$addFields": {"j": {"$sortArray": {"input": "$j._id", "sortBy": 1}}}}],
        ])()
    return out


def scored(R):
    find = {"$text": {"$search": R.choice(["cat dog", "red -cat", "\"cat dog\"", "bird fish old", "nothing"])}, **R.choice([{}, {"k": {"$lt": 25}}, {"g": 2}])}
    if R.random() < 0.4:
        return {"find": "s", "filter": find, "projection": {"s": SCORE, **R.choice([{}, {"k": 1}, {"e": {"$meta": "sortKey"}}])}, "sort": SON([("s", SCORE), ("_id", 1)]), **R.choice([{}, {"limit": 7}, {"skip": 4, "limit": 9}])}
    return {"aggregate": "s", "cursor": {}, "pipeline": [{"$match": find}, *R.choice([
        [{"$sort": SON([("x", SCORE), ("_id", -1)])}, {"$limit": 15}, {"$project": {"s": SCORE, "e": {"$meta": "sortKey"}}}],
        [{"$addFields": {"s": SCORE}}, {"$sort": SON([("s", 1), ("_id", 1)])}, {"$skip": 3}],
        [{"$group": {"_id": "$g", "m": {"$max": SCORE}, "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}],
        [{"$match": {"k": {"$gt": 5}}}, {"$sort": {"_id": 1}}, {"$project": {"s": {"$multiply": [SCORE, 2]}}}],
        [{"$setWindowFields": {"partitionBy": "$g", "sortBy": {"_id": 1}, "output": {"b": {"$max": SCORE}}}}, {"$sort": {"_id": 1}}]])]}


def reduced(R, n):
    out = R.choice([{"inline": 1}, {"inline": 1}, {"replace": f"o{n}"}, {"merge": "o"}, {"reduce": "o"}, "o"])
    c = {"mapReduce": "s", "map": Code(R.choice(["function() { emit(this.g, this.k) }", "function() { emit({g: this.g, big: this.k > 20}, 1) }", "function() { if (this.l) this.l.forEach(x => emit(x, this.k)) }", "function() { emit(this.g, this.k * by) }", "function() { emit(this._id % 3, {n: 1, s: this.k}) }"])),
         "reduce": Code("function(k, v) { return typeof v[0] == 'object' ? {n: Array.sum(v.map(x => x.n)), s: Array.sum(v.map(x => x.s))} : Array.sum(v) }"), "out": out, "query": condition(R), "scope": {"by": 3}}
    if R.random() < 0.4:
        c["finalize"] = Code("function(k, v) { return typeof v == 'object' ? v.s / v.n : v + by }")
    if R.random() < 0.3:
        c["sort"] = {"_id": 1}
        c["limit"] = R.randrange(5, 90)
    return c


def analysed(R):
    key = R.choice([{"k": 1}, {"g": 1}, {"_id": 1}, {"_id": "hashed"}, {"k": 1, "g": 1}, {"g": 1, "k": 1}, {"v": 1}, {"nothing": 1}, {"l": 1}, {"k": -1}, {"k": "hashed"}, {}, {"o.x": 1}, {"t": "text"}])
    more = R.choice([{}, {}, {}, {"sampleRate": 1.0}, {"sampleSize": Int64(1000)}, {"sampleRate": 2}, {"sampleSize": 0}, {"sampleRate": 0.5, "sampleSize": 5}, {"keyCharacteristics": False}, {"readWriteDistribution": "x"}, {"wrong": 1}])
    return {"analyzeShardKey": "@s", "key": key, "readWriteDistribution": False, **more}


def even(v):
    """Fields in the order of their names: MongoDB fills in the fields of an upsert in any order."""
    if isinstance(v, dict):
        return {k: even(v[k]) for k in sorted(v)}
    return [even(w) for w in v] if isinstance(v, list) else v


def sorted_by_text(v):
    return sorted(v, key=lambda d: str(d.get("_id")))


def ask(x, cmd):
    """The answer without what differs from server to server."""
    name = next(iter(cmd))
    try:
        if name == "analyzeShardKey":
            r = x.client().admin.command({**cmd, name: f"{x.name}.s"})
            c = r.get("keyCharacteristics", {})
            return {"isUnique": c.get("isUnique")}  # all numbers count documents that wait for the cleanup
        if name in ("find", "aggregate"):
            docs = [even(d) for d in x.db.cursor_command(cmd)]  # stays with one router
            fixed = name == "find" or any(k in cmd["pipeline"][-1] for k in ("$sort", "$limit", "$skip", "$count", "$facet"))
            return docs if fixed else sorted(docs, key=str)
        r = even(x.db.command(cmd))
        if name == "mapReduce":
            if "results" in r:
                return sorted_by_text(r["results"])
            return [r["result"], sorted_by_text(x.db[r["result"]].find())]
        return {k: v for k, v in r.items() if k in ("n", "nModified", "values", "value", "upserted", "writeErrors", "lastErrorObject")}
    except PyMongoError as e:
        return ["refused", getattr(e, "code", None)]


def written(R):
    q, one = condition(R), {"_id": R.randrange(3000, 99999), "k": R.randrange(50), "g": R.randrange(7)}
    u = R.choice([{"$inc": {"w": 1}}, {"$set": {"o.x": 9}}, {"$push": {"l": 3}}, [{"$set": {"w": {"$add": ["$k", "$g"]}}}], {"$unset": {"v": 1}}])
    return R.choice([
        {"update": "s", "updates": [{"q": q, "u": u, "multi": True}]}, {"update": "s", "updates": [{"q": one, "u": u, "upsert": True}]}, {"update": "s", "updates": [{"q": {"_id": R.randrange(260)}, "u": u}]},
        {"delete": "s", "deletes": [{"q": {**q, "g": one["g"]}, "limit": 0}]}, {"delete": "s", "deletes": [{"q": {"_id": R.randrange(260)}, "limit": 1}]}, {"findAndModify": "s", "query": one, "update": u, "new": True, "upsert": True},
        {"findAndModify": "s", "query": q, "sort": {"_id": -1}, "update": u, "new": R.random() < 0.5}, {"findAndModify": "s", "query": q, "sort": {"_id": 1}, "remove": True}, {"insert": "s", "documents": [{**one, "t": "cat"}]}])


def spread(x, seed):
    """One collection over both shards, and many questions about it."""
    R = random.Random(seed)
    a, ns = x.client().admin, f"{x.name}.s"
    docs, key = list(documents(R)), R.choice(KEYS)
    x.db.s.insert_many(docs)
    x.db.u.insert_many([{"_id": i, "k": i % 9, "v": i} for i in range(40)])
    x.db.s.create_index([("t", "text")])
    x.db.s.create_index(list(key.items()))
    a.command("movePrimary", x.name, to="shard0")
    a.command("shardCollection", ns, key=key)
    if key == {"k": 1} or list(key) == ["k", "g"]:
        rest = {} if len(key) == 1 else {"g": 0}
        for at in (12, 30, 41):
            a.command("split", ns, middle={"k": at, **rest})
        for at in (12, 41):
            a.command("moveChunk", ns, find={"k": at, **rest, **({"g": 3} if rest else {})}, to="shard1")
    else:
        a.command("split", ns, find={"_id": docs[0]["_id"], "g": docs[0]["g"], "k": docs[0]["k"]})
        c = x.client().config
        chunk = c.chunks.find({"uuid": c.collections.find_one({"_id": ns})["uuid"]}).sort("min", 1)[0]
        a.command("moveChunk", ns, bounds=[chunk["min"], chunk["max"]], to="shard1")
    out = [str(key)]
    for n in range(60):
        cmd = R.choice([
            lambda: {"find": "s", "filter": condition(R), "sort": order(R), **R.choice([{}, {"limit": R.randrange(1, 40)}, {"skip": R.randrange(30), "limit": 9}, {"batchSize": R.randrange(2, 30)}]), **R.choice([{}, {"projection": {"v": 1, "s": {"$meta": "sortKey"}}}, {"projection": {"o.x": 1, "_id": 0, "k": 1}}])},
            lambda: {"aggregate": "s", "pipeline": stages(R), "cursor": R.choice([{}, {"batchSize": 5}])}, lambda: {"aggregate": "s", "pipeline": stages(R), "cursor": {}}, lambda: {"aggregate": "s", "pipeline": stages(R), "cursor": {}},
            lambda: {"distinct": "s", "key": R.choice(["k", "g", "o.x"]), "query": condition(R)}, lambda: {"count": "s", "query": condition(R) or {"k": {"$gte": 0}}, **R.choice([{}, {"limit": 11}, {"skip": 5}])},
            lambda: scored(R), lambda: scored(R), lambda: reduced(R, n), lambda: analysed(R), lambda: written(R), lambda: written(R)])()
        got = ask(x, cmd)
        if next(iter(cmd)) == "distinct" and isinstance(got, dict):
            got["values"] = sorted(got["values"], key=str)
        out.append([str(cmd), got])
    return out + [["in the end", [even(d) for d in x.db.s.find().sort("_id", 1)]]]


def case(name, seed):
    return {"area": "Large features and tools", "feature": "Sharding", "name": name, "on": "sharded", "alone": True, "timeout": 120, "call": functools.partial(spread, seed=seed)}


CASES += [case(f"many questions to two shards, {n}", n) for n in range(6)]



def few(x):
    """What the random questions found once."""
    a, n = x.client().admin, x.name
    x.db.s.insert_many([{"_id": i, "k": i, "g": i % 3, "l": [i, 1], "v": {3: "a", 40: "b"}.get(i, i)} for i in range(60)])
    a.command("shardCollection", f"{n}.s", key={"_id": 1})
    a.command("split", f"{n}.s", middle={"_id": 30})
    a.command("moveChunk", f"{n}.s", find={"_id": 40}, to="shard1")
    out = []
    for g in ("$g", "$nothing", "$$REMOVE", {"$literal": None}):
        look = {"$lookup": {"from": "s", "let": {"g": g}, "pipeline": [{"$match": {"$expr": {"$eq": ["$k", "$$g"]}}}, {"$project": {"v": 1}}], "as": "j"}}
        out.append(ask(x, {"aggregate": "s", "pipeline": [{"$project": {"k": 1, "g": 1}}, look, {"$sort": {"_id": 1}}], "cursor": {"batchSize": 5}}))
    for _ in range(2):
        out.append(ask(x, {"mapReduce": "s", "map": Code("function() { emit(this.g, this.k) }"), "reduce": Code("function(k, v) { return Array.sum(v) }"), "finalize": Code("function(k, v) { return v + by }"), "scope": {"by": 3}, "out": {"reduce": "o"}}))
    both = {"_id": {"$in": [3, 40]}}
    out.append(ask(x, {"update": "s", "updates": [{"q": both, "u": {"$inc": {"v": 1}}, "multi": True}, {"q": {}, "u": {"$inc": {"g": 1}}, "multi": True}], "ordered": False})["n"])
    # MongoDB tells of the errors of both shards or of the first one's, as it comes
    e = ask(x, {"update": "s", "updates": [{"q": both, "u": [{"$set": {"g": {"$cond": [{"$eq": ["$_id", 3]}, {"$add": ["$v", 1]}, {"$divide": [1, 0]}]}}}], "multi": True}]})["writeErrors"]
    out.append([d["index"] for d in e])
    out.append(ask(x, {"analyzeShardKey": "@s", "key": {"l": 1}, "readWriteDistribution": False}))
    return out + [ask(x, {"findAndModify": "s", "query": q, "remove": True})["value"] for q in ({"k": -1}, {"_id": -1})]


CASES.append({"area": "Large features and tools", "feature": "Sharding", "name": "variables, scopes and errors over two shards", "on": "sharded", "alone": True, "timeout": 60, "call": few})



def inserted(x):
    """Ordered inserts in transactions, over both shards, with mistakes here and there: the first one ends the command and the transaction."""
    a, n, R = x.client().admin, x.name, random.Random(1)
    x.db.s.insert_many([{"_id": i, "k": i} for i in (-1, 1)])
    x.db.s.create_index("k")
    a.command("shardCollection", f"{n}.s", key={"k": 1})
    a.command("split", f"{n}.s", middle={"k": 0})
    a.command("moveChunk", f"{n}.s", find={"k": 1}, to="shard1")
    x.db.command("collMod", "s", validator={"bad": {"$exists": False}})
    out = []
    for t in range(40):
        docs = [{"_id": f"{t}-{i}", "k": R.choice([-1, 1]) * R.randrange(1, 99)} for i in range(R.choice([1, 2, 5, 40]))]
        for _ in range(R.randrange(4)):
            wrong = R.choice([{"_id": -1, "k": -1}, {"_id": 1, "k": 1}, {"_id": f"{t}-x", "k": 5, "bad": 1}, {"_id": [1], "k": -5}, docs[0]])
            docs.insert(R.randrange(len(docs) + 1), wrong)
        with x.db.client.start_session() as s:
            s.start_transaction()
            r = x.db.command({"insert": "s", "documents": docs}, session=s, check=False)
            e = [(w["index"], w["code"]) for w in r.get("writeErrors", [])]
            end = "aborted"
            try:
                s.commit_transaction()
                end = "committed"
            except PyMongoError as err:
                end = getattr(err, "code", None)
        out.append([r["ok"], r.get("code"), r.get("n"), e, end, x.db.s.count_documents({})])
    return out


CASES.append({"area": "Large features and tools", "feature": "Sharding", "name": "ordered inserts in transactions over two shards", "on": "sharded", "alone": True, "timeout": 60, "call": inserted})


def generate(seed):
    """The number in the name repeats a case: spread(x, number)."""
    R = random.Random(seed)
    while True:
        n = R.randrange(10**9)
        yield {**case(f"random questions to two shards {n}", n), "random": True}

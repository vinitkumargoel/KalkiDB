"""Change streams, transactions, the profiler, API versions and fail points: what differed when MongoDB's own tests and the tests of
its drivers were run against both servers."""
import datetime
import random
import re
import uuid
from bson import Binary, Int64, SON
from bson.code import Code
from bson.raw_bson import RawBSONDocument
from cases._make import agg, modules, no
from lib import Ref

LISTS, area = modules()


large, larges = area("Large features and tools", on="replset")
stage, stages = area("Aggregation stages")
other, others = area("Other commands")
write, writes = area("Reading and writing")
C = {"c": [{"_id": i, "a": i} for i in range(3)]}


def upd(q, *u, coll="c", **more):
    return {"update": coll, "updates": [{"q": q, "u": x, **more} for x in u]}


def ins(*d, coll="c", **more):
    return {"insert": coll, "documents": list(d), **more}


def mk(*keys, coll="c", **more):
    return {"createIndexes": coll, "indexes": [{"key": k, "name": "_".join(k), **more} for k in keys]}


def adm(cmd):
    return {**cmd, "$db": "admin"}


# ---------------------------------------------------------------- change streams

MADE_UP = re.compile("tmp[.A-Za-z0-9_-]*[.](?=convertToCapped)|(?<=tmp[.]agg_out[.])[-0-9a-f]+")   # names that servers make up
HIDE = {"_id", "clusterTime", "wallTime", "collectionUUID", "uuid", "indexBuildUUID", "lsid", "txnNumber", "commitTimestamp", "dropTarget"}


def bare(v):
    if isinstance(v, dict):
        return SON((k, bare(x) if k != "documentKey" and k != "fullDocument" else x) for k, x in v.items() if k not in HIDE)
    if isinstance(v, str):
        return MADE_UP.sub("", v)
    return [bare(x) for x in v] if isinstance(v, list) else v


def events(deeds, stream=None, on="c", then=(), more=None):
    """A case that opens a change stream, does things, and gives the events with what differs from run to run left out."""
    def call(x):
        def run(cmd):
            try:
                return x.run({k: dbname(v, x.name) for k, v in cmd.items()})
            except Exception as e:
                return {"refused": (getattr(e, "details", None) or {}).get("code", str(e)[:200])}
        r = run({"aggregate": 1 if on is None else on, "pipeline": [{"$changeStream": stream or {}}, *then], "cursor": {}, **(more or {})})
        if "cursor" not in r:
            return ["refused", r.get("refused", r.get("code"))]
        refused = [n for n, d in enumerate(deeds) if "refused" in run(d)]
        run(ins({"_id": "end"}, coll="c"))
        out, cur = list(r["cursor"]["firstBatch"]), r["cursor"]["id"]
        quiet = 0
        while quiet < 5 and cur and not any((e.get("documentKey") or {}).get("_id") == "end" for e in out):
            b = run({"getMore": Int64(cur), "collection": on or "$cmd.aggregate", "maxTimeMS": 100})
            if "cursor" not in b:
                return [bare(out), "refused", b.get("refused", b.get("code"))]
            quiet = 0 if b["cursor"]["nextBatch"] else quiet + 1
            out += b["cursor"]["nextBatch"]
            cur = b["cursor"]["id"]
        return [bare(out), "open" if cur else "closed", refused]
    return call


def dbname(v, name):
    if isinstance(v, str):
        return v.replace("@db", name)
    if isinstance(v, dict):
        return type(v)((k, dbname(x, name)) for k, x in v.items())
    return [dbname(x, name) for x in v] if isinstance(v, list) else v


def stream(name, deeds, first=(), **how):
    f = events(deeds, **how)
    def call(x):
        for cmd in [{"create": "c"}, *first]:
            x.run(cmd)
        return f(x)
    large("Change streams", name, call, timeout=60)


big = "x" * 500
CHANGES = {
    "$set": {"$set": {"a": 2, "n.y": 1}}, "$unset, several": {"$unset": {"z": 1, "y": 1, "a": 1, "n.z": 1}}, "$inc": {"$inc": {"a": 1}}, "$push": {"$push": {"l": 9}}, "$pop": {"$pop": {"l": 1}}, "$pull": {"$pull": {"l": 2}}, "an element": {"$set": {"l.1": 7}}, "$rename": {"$rename": {"a": "b"}},
    "a replacement": {"q": 1}, "nothing new": {"$set": {"a": 1}}, "the same again": {"a": 1, "l": [1, 2, 3], "n": {"x": 1, "z": 2}, "y": 1, "z": 1, "g": big}, "a pipeline that removes": [{"$unset": ["y", "a", "z"]}], "a pipeline that replaces": [{"$replaceWith": {"_id": 1, "g": "$g"}}],
    "a pipeline that shortens a list": [{"$set": {"l": [1]}}], "a pipeline that lengthens a list": [{"$set": {"l": {"$concatArrays": ["$l", [4, 5]]}}}], "a pipeline within a document": [{"$set": {"n": {"z": 2, "w": 1}}}], "a pipeline that changes the kind": [{"$set": {"n": [1], "l": {"a": 1}}}], "names with dots": [{"$set": {"n": {"$setField": {"field": "p.q", "input": "$n", "value": 1}}}}],
    "a number as a name": {"$set": {"n.0": 5}}, "at the front of a list": {"$push": {"l": {"$each": [0], "$position": 0}}}, "set and unset": {"$set": {"n.x": 5, "k": 1}, "$unset": {"n.z": 1, "y": 1}}}
ROW = {"_id": 1, "a": 1, "l": [1, 2, 3], "n": {"x": 1, "z": 2}, "y": 1, "z": 1, "g": big}
for title, u in CHANGES.items():
    for t, s in {"": {}, ", raw": {"showRawUpdateDescription": True}, ", expanded": {"showExpandedEvents": True}, ", looked up": {"fullDocument": "updateLookup"}}.items():
        stream(f"an update{t}: {title}", [upd({"_id": 1}, u)], first=[ins(ROW)], stream=s)
# what counts as a change without changing a value, which items array filters took, and the order of the work: (document, update, filters)
NAN = float("nan")
TOLD = {
    "rename order": ({"m": 1, "n": 1}, {"$unset": {"n": 1}, "$rename": {"m": "zz"}}),
    "rename order 2": ({"m": 1, "n": {"x": 1}, "b": {"q": 1}, "c": {"r": 1}}, {"$unset": {"n.x": 1, "c.r": 1}, "$rename": {"b.q": "zz", "m": "c.a"}}),
    "renames many": ({"a": 1, "b": 2, "c": 3, "d": 4}, {"$rename": {"a": "z.k", "b": "y", "c": "x.k", "d": "w"}}),
    "rename nested src and set": ({"b": {"q": 1, "r": 1}, "a": {"x": 1}, "c": 1}, {"$rename": {"b.q": "z"}, "$set": {"b.r": 2, "a.x": 2, "c": 5}}),
    "rename onto equal": ({"a": [], "b": []}, {"$rename": {"a": "b"}}),
    "rename onto other": ({"a": 1, "b": 2}, {"$rename": {"a": "b"}}),
    "slice keeps part": ({"l": [1]}, {"$push": {"l": {"$each": [2, 3], "$slice": 2}}}),
    "slice keeps all": ({"l": [1]}, {"$push": {"l": {"$each": [2, 3], "$slice": 5}}}),
    "slice drops all": ({"l": [1, 2]}, {"$push": {"l": {"$each": [3], "$slice": 2}}}),
    "slice front": ({"l": [1, 2]}, {"$push": {"l": {"$each": [3], "$slice": -2}}}),
    "slice -3": ({"l": [1, 2]}, {"$push": {"l": {"$each": [3], "$slice": -3}}}),
    "slice nothing": ({"l": [1, 2]}, {"$push": {"l": {"$each": [], "$slice": 1}}}),
    "position end": ({"l": [1, 2]}, {"$push": {"l": {"$each": [3], "$position": 2}}}),
    "position 9": ({"l": [1, 2]}, {"$push": {"l": {"$each": [3], "$position": 9}}}),
    "position -1": ({"l": [1, 1]}, {"$push": {"l": {"$each": [1], "$position": -1}}}),
    "position 1 same": ({"l": [1, 1]}, {"$push": {"l": {"$each": [1], "$position": 1}}}),
    "push to []": ({"l": []}, {"$push": {"l": {"$each": [3, 4]}}}),
    "push missing": ({}, {"$push": {"l": 1}}),
    "push missing deep": ({"a": {}}, {"$push": {"a.b.c": 1}, "$set": {"a.b.d": 2, "a.b.a": 2}}),
    "push slice 0 missing": ({}, {"$push": {"l": {"$each": [1], "$slice": 0}}}),
    "push each [] missing": ({}, {"$push": {"l": {"$each": []}}}),
    "push sort appended": ({"l": [1, 2]}, {"$push": {"l": {"$each": [3], "$sort": 1}}}),
    "push sort empty": ({"l": []}, {"$push": {"l": {"$each": [], "$sort": 1}}}),
    "push sort empty with other": ({"l": [], "a": 1}, {"$push": {"l": {"$each": [], "$sort": 1}}, "$set": {"a": 2}}),
    "push sort empty in a filter": ({"r": [{"u": []}, {"u": [2, 1]}, {"u": []}]}, {"$push": {"r.$[].u": {"$each": [], "$sort": 1}}}),
    "addToSet []": ({"l": []}, {"$addToSet": {"l": 1}}),
    "addToSet each": ({"l": [1]}, {"$addToSet": {"l": {"$each": [1, 2, 3]}}}),
    "addToSet missing": ({}, {"$addToSet": {"l": {"$each": []}}}),
    "unset null in list": ({"l": [None, 2]}, {"$unset": {"l.0": 1}}),
    "unset in list": ({"l": [1, 2]}, {"$unset": {"l.1": 1}}),
    "unset $[]": ({"l": [1, None]}, {"$unset": {"l.$[]": 1}}),
    "unset nested one": ({"l": [{"a": 1}]}, {"$unset": {"l.$[].a": 1}}),
    "set past the end": ({"l": [1]}, {"$set": {"l.4": 9}}),
    "set two past the end": ({"l": [1]}, {"$set": {"l.4": 9, "l.2.x": 1, "l.2.b": 2}}),
    "set null past": ({"l": [1]}, {"$set": {"l.3": None}}),
    "created together": ({"a": 1}, {"$set": {"n.z": 1, "n.a.c": 2, "n.a.b": 3}}),
    "order of paths": ({"9": 1, "10": 1, "b": 1, "a": 1, "l": [1, 2, 3]}, {"$set": {"9": 2, "10": 2, "l.2": 0, "b": 2, "a": 2, "l.0": 0, "z": 1, "y": 1}}),
    "updates and inner order": ({"a": {"x": 1}, "b": 1, "c": {"x": 1}, "d": 1}, {"$set": {"d": 2, "c.x": 2, "c.n": 1, "b": 2, "a.x": 2}, "$unset": {"a.x2": 1}}),
    "two filters one item each": ({"l": [{"a": 1, "b": 1}, {"a": 2, "b": 2}]}, {"$set": {"l.$[x].b": 9, "l.$[y].a": 9}}, {"x.a": 1}, {"y.a": 2}),
    "two filters same item": ({"l": [{"a": 1, "b": 1}, {"a": 2, "b": 2}]}, {"$set": {"l.$[x].b": 9, "l.$[y].a": 9}}, {"x.a": 1}, {"y.b": 1}),
    "matched two, one noop, $setOnInsert": ({"l": [{"a": 1}, {"a": 2}]}, {"$setOnInsert": {"l.$[].z": 9}, "$set": {"l.$[x].a": 9}}, {"x.a": 1}),
    "nested filters outer 2": ({"n": [{"k": 1, "s": [{"v": 5, "t": "p"}]}, {"k": 1, "s": [{"v": 6, "t": "q"}]}]}, {"$set": {"n.$[e].s.$[f].v": 9}}, {"e.k": 1}, {"f.t": "p"}),
    "nested filters outer 1 inner 2": ({"n": [{"k": 1, "s": [{"v": 5}, {"v": 9}]}, {"k": 2, "s": []}]}, {"$set": {"n.$[e].s.$[].v": 9}}, {"e.k": 1}),
    "nested all changed": ({"n": [{"s": [{"v": 5}, {"v": 1}]}, {"s": []}]}, {"$set": {"n.$[].s.$[].v": 9}}),
    "push in filter": ({"l": [{"u": [1]}, {"u": [2]}]}, {"$push": {"l.$[x].u": 5}}, {"x.u": 1}),
    "filter single whole": ({"l": [1, 5]}, {"$set": {"l.$[x]": 7}}, {"x": 1}),
    "NaN": ({"a": NAN}, {"$inc": {"a": 1}}),
    "NaN mul nested": ({"a": {"b": NAN}}, {"$mul": {"a.b": 2}, "$set": {"a.c": 1}}),
    "noop with other": ({"a": 1, "l": [3, 2, 1]}, {"$push": {"l": {"$each": [0], "$slice": 3}}, "$set": {"a": 1}, "$inc": {"n": 1}}),
    "bit noop": ({"a": 1}, {"$bit": {"a": {"or": 1}}, "$set": {"b": 1}}),
    "currentDate type": ({"a": 1}, {"$set": {"b": 1}, "$min": {"a": 1}}),
    "pull none": ({"l": [1], "b": 1}, {"$pull": {"l": 2}, "$set": {"b": 2}}),
    "pull": ({"l": [1, 2, 1]}, {"$pull": {"l": 1}}),
    "pop": ({"l": [1, 2]}, {"$pop": {"l": 1}}),
    "dotted array idx 00": ({"l": [1, 2]}, {"$set": {"l.1": 5}}),
    "numeric field in doc": ({"o": {"1": 1}}, {"$set": {"o.1": 5, "o.2": 3}}),
    "pipe moves _id": ({"z": 1, "a": "x" * 20}, [{"$replaceWith": {"$mergeObjects": [{"z": 1}, "$$ROOT"]}}]),
    "pipe moves _id big": ({"z": 1, "big": big}, [{"$replaceWith": {"$mergeObjects": [{"z": 1}, "$$ROOT"]}}]),
    "pipe drops _id big": ({"z": 1, "big": big}, [{"$unset": "_id"}]),
    "pipe drops _id + set big": ({"z": 1, "big": big}, [{"$unset": "_id"}, {"$set": {"z": 2}}]),
    "pipe moves _id + set big": ({"z": 1, "y": 1, "big": big}, [{"$replaceWith": {"$mergeObjects": [{"z": 1}, "$$ROOT", {"y": 5}]}}]),
    "pipe _id to end big": ({"z": 1, "y": 1, "big": big}, [{"$replaceWith": {"$mergeObjects": [{"z": 1, "y": 1, "big": big}, "$$ROOT"]}}]),
    "pipe drops _id small": ({"z": 1}, [{"$unset": "_id"}]),
    "pipe drops _id 20": ({"z": "x" * 20}, [{"$unset": "_id"}]),
    "pipe moves _id 60": ({"z": 1, "a": "x" * 60}, [{"$replaceWith": {"$mergeObjects": [{"z": 1}, "$$ROOT"]}}]),
    "pipe same": ({"z": 1}, [{"$set": {"z": 1}}]),
    "pipe reorder": ({"z": 1, "y": 2, "big": big}, [{"$replaceWith": {"$mergeObjects": [{"_id": "$_id", "y": 2}, "$$ROOT"]}}]),
}


def told(docs, updates):
    """Updates of documents by their _id, given as (_id, update, array filters)."""
    return [upd({"_id": i}, u, **({"arrayFilters": list(f)} if f else {})) for i, u, *f in updates], [ins(*docs)]


deeds, first = told([{"_id": n, **d} for n, (d, *_) in TOLD.items()], [(n, u, *f) for n, (d, u, *f) in TOLD.items()])
for i in range(0, len(deeds), 12):
    stream(f"what operators and pipelines did: {', '.join(list(TOLD)[i:i + 12])}", deeds[i:i + 12], first=first)
for t, diff in {"without the _id": {"d": {"_id": False, "a": False}}, "with the _id at the end": {"i": {"_id": 1}}, "with another _id": {"u": {"_id": 2}}, "with another _id and more": {"u": {"a": 5}, "i": {"_id": 2}}}.items():
    other("applyOps", f"a difference {t}", ins({"_id": 1, "a": 1, "b": 2}), adm({"applyOps": [{"op": "u", "ns": "@db.c", "o2": {"_id": 1}, "o": {"$v": 2, "diff": diff}}]}), {"find": "c"}, fails="maybe")
    other("applyOps", f"a difference {t}, for a document that isn't there", {"create": "c"}, adm({"applyOps": [{"op": "u", "ns": "@db.c", "b": True, "o2": {"_id": 1}, "o": {"$v": 2, "diff": diff}}]}), {"find": "c", "projection": {"a": 1}}, fails="maybe")


def by_chance(seed):
    """Documents with lists in lists, and updates of them with several operators at once."""
    r = random.Random(seed)
    word, few = lambda: r.choice("pqr"), lambda f, n: [f() for _ in range(r.randint(0, n))]
    item = lambda: r.choice([None, r.randint(0, 3)]) if r.random() < .1 else {"k": word(), "n": r.choice([0, 1, 2, 3, NAN]), "u": few(word, 3), "s": few(lambda: {"v": r.randint(0, 3)}, 3)}
    doc = lambda i: {"_id": i, "a": r.randint(0, 3), "o": {"x": 1, "y": {"z": word()}}, "l": few(item, 4), "w": few(word, 4), "m": few(lambda: r.randint(0, 4), 4)}
    paths = {"n": ["a", "o.x", "o.new", "b.c", "l.0.n", "l.2.n", "l.$[].n", "l.$[e].n", "l.$[e].s.$[].v", "l.$[e].s.$[f].v", "m.$[g]", "m.1", "l.$[].new"], "w": ["w", "l.$[].u", "l.$[e].u", "l.1.u", "new.w"], "m": ["m", "o.list"]}
    paths["any"] = paths["n"] + paths["w"] + ["o.y", "o.y.z", "l.$[e]", "l", "o", "m.6"]

    def push(what):
        o = {"$each": few(what, 3)}
        for k, v in {"$slice": r.randint(-3, 3), "$position": r.randint(-2, 5), "$sort": r.choice([1, -1])}.items():
            if r.random() < .3:
                o[k] = v
        return o
    num = lambda: r.choice([0, 1, 1, 2, 3, NAN])
    OPS = {"$set": lambda: (r.choice(paths["any"]), r.choice([num, word, item])()), "$unset": lambda: (r.choice(paths["any"]), 1), "$inc": lambda: (r.choice(paths["n"]), num()), "$mul": lambda: (r.choice(paths["n"]), num()), "$min": lambda: (r.choice(paths["n"]), num()), "$max": lambda: (r.choice(paths["n"]), num()),
           "$push": lambda: r.choice([lambda: (r.choice(paths["w"]), push(word)), lambda: (r.choice(paths["m"]), push(num)), lambda: ("l", push(item))])(), "$addToSet": lambda: (r.choice(paths["w"]), {"$each": few(word, 3)}), "$pull": lambda: r.choice([lambda: (r.choice(paths["w"]), word()), lambda: ("l", {"k": word()}), lambda: ("l.$[].s", {"v": num()})])(),
           "$pop": lambda: (r.choice(paths["w"] + ["m", "l"]), r.choice([1, -1])), "$rename": lambda: (r.choice(["a", "o.x", "o.y", "w", "b", "m"]), r.choice(["a", "b.d", "o.k", "w", "z", "c"])), "$setOnInsert": lambda: (r.choice(paths["any"]), 1)}
    STAGES = [{"$unset": ["a", "o.x"]}, {"$unset": "_id"}, {"$set": {"l.n": 1}}, {"$set": {"w": {"$concatArrays": [{"$ifNull": ["$w", []]}, ["p"]]}}}, {"$set": {"o": {"$mergeObjects": [{"x": 5}, "$o"]}}}, {"$replaceWith": {"$mergeObjects": [{"a": 7}, "$$ROOT"]}}, {"$replaceWith": {"$mergeObjects": ["$$ROOT", {"a": 1, "b": "$o"}]}}, {"$project": {"l": 0}}]
    FILTERS = {"$[e]": lambda: r.choice([{"e.k": word()}, {"e.n": {"$gte": r.randint(0, 3)}}]), "$[f]": lambda: {"f.v": {"$lt": r.randint(0, 4)}}, "$[g]": lambda: {"g": {"$gt": r.randint(0, 4)}}}
    deeds = []
    while len(deeds) < 60:
        if r.random() < .15:
            u = r.sample(STAGES, r.randint(1, 2))
        else:
            u = {}
            for op in r.sample(list(OPS), r.choice([1, 1, 2, 3])):
                u[op] = dict(OPS[op]() for _ in range(r.randint(1, 2)))
        f = [v() for k, v in FILTERS.items() if k in str(u)]
        deeds.append(upd({"_id": r.randrange(8)}, u, **({"arrayFilters": f} if f else {})))
        if r.random() < .2:
            deeds.append(upd({"_id": (d := doc(r.randrange(8)))["_id"]}, d))
    return deeds, [ins(*map(doc, range(8)))]


for seed in range(30):
    deeds, first = by_chance(seed)
    stream(f"what updates did, by chance {seed}", deeds, first=first)

stream("images before and after", [upd({"_id": 1}, {"$set": {"a": 5}}, {"b": 1}), {"delete": "c", "deletes": [{"q": {}, "limit": 0}]}], first=[{"collMod": "c", "changeStreamPreAndPostImages": {"enabled": True}}, ins(ROW)], stream={"fullDocument": "required", "fullDocumentBeforeChange": "required"})
stream("images that nobody kept", [upd({"_id": 1}, {"$set": {"a": 5}})], first=[ins(ROW)], stream={"fullDocumentBeforeChange": "required"})
stream("images if there are any", [upd({"_id": 1}, {"$set": {"a": 5}})], first=[ins(ROW)], stream={"fullDocument": "whenAvailable", "fullDocumentBeforeChange": "whenAvailable"})
DDL = [{"create": "e1"}, {"create": "e2", "capped": True, "size": 4096, "collation": {"locale": "fr"}}, mk({"a": 1}, coll="e1"), mk({"b": 1}, {"c": 1}, coll="e1", sparse=True), ins({"_id": 1, "a": 1}, coll="e1"), mk({"d": 1}, coll="e1"), {"collMod": "e1", "validator": {"a": {"$exists": True}}}, {"collMod": "e1", "index": {"name": "a", "hidden": True}}, {"collMod": "e1", "index": {"name": "a"}},
       {"collMod": "e1", "changeStreamPreAndPostImages": {"enabled": True}}, {"collMod": "e1"}, {"dropIndexes": "e1", "index": "a"}, {"dropIndexes": "e1", "index": "*"}, {"create": "v", "viewOn": "e1", "pipeline": [{"$match": {}}]}, {"collMod": "v", "viewOn": "e2", "pipeline": []}, {"drop": "v"}, {"renameCollection": "@db.e1", "to": "@db.e3", "$db": "admin"},
       {"renameCollection": "@db.e3", "to": "@db.e2", "dropTarget": True, "$db": "admin"}, {"aggregate": "c", "pipeline": [{"$out": "o"}], "cursor": {}}, {"convertToCapped": "e2", "size": 5000}, {"drop": "e2"}, {"drop": "nothing"}, {"create": "k", "clusteredIndex": {"key": {"_id": 1}, "unique": True}}]
SERIES = [{"create": "t", "timeseries": {"timeField": "t", "metaField": "m"}}, ins({"_id": 1, "t": datetime.datetime(2024, 1, 1), "m": 1}, coll="t"), mk({"m": 1}, coll="t"), {"delete": "t", "deletes": [{"q": {"m": 1}, "limit": 0}]}, {"drop": "t"}]
for t, s in {"": {}, ", expanded": {"showExpandedEvents": True}}.items():
    # with more events told, MongoDB tells of the collection between, which we never make
    stream(f"collections and indexes come and go{t}", [x for x in DDL if not (t and "convertToCapped" in x)], on=None, stream=s)
    stream(f"time series{t}", SERIES, on=None, stream=s)
    stream(f"a collection is dropped{t}", [ins({"_id": 5}), {"drop": "c"}], stream=s)
    stream(f"a collection gets another name{t}", [{"renameCollection": "@db.c", "to": "@db.d", "$db": "admin"}], stream=s)
    stream(f"a collection is written over{t}", [{"renameCollection": "@db.z", "to": "@db.c", "dropTarget": True, "$db": "admin"}], first=[ins({"_id": 1}, coll="z")], stream=s)
    stream(f"the database is dropped{t}", [ins({"_id": 5}), {"dropDatabase": 1}], stream=s)
    stream(f"the database is dropped, seen by its stream{t}", [ins({"_id": 5}), {"dropDatabase": 1}], on=None, stream=s)
    stream(f"applyOps{t}", [adm({"applyOps": [{"op": "i", "ns": "@db.c", "o": {"_id": 5, "a": 1}}, {"op": "u", "ns": "@db.c", "o2": {"_id": 5}, "o": {"$v": 2, "diff": {"u": {"a": 2}}}}, {"op": "u", "ns": "@db.c", "o2": {"_id": 5}, "o": {"_id": 5, "z": 1}}, {"op": "d", "ns": "@db.c", "o": {"_id": 5}}]})], stream=s)
stream("only what a $match lets through ends the stream too", [ins({"_id": 5}), {"drop": "c"}], then=[{"$match": {"operationType": "insert"}}])
for t, st in {"$project": {"$project": {"operationType": 1}}, "$set": {"$set": {"extra": "$fullDocument.a"}}, "$unset": {"$unset": "ns"}, "$redact": {"$redact": "$$PRUNE"}, "$replaceWith": {"$replaceWith": {"_id": "$_id", "o": "$operationType"}}, "no _id": {"$project": {"_id": 0}}, "another _id": {"$set": {"_id": 3}}, "$unset of _id": {"$unset": "_id"}, "a part of the _id": {"$project": {"_id._data": 0}},
              "$replaceWith without _id": {"$replaceWith": {"a": 1}}, "$group": {"$group": {"_id": 1}}, "$sort": {"$sort": {"a": 1}}, "$limit": {"$limit": 1}, "$lookup": {"$lookup": {"from": "c", "localField": "a", "foreignField": "a", "as": "x"}}, "$out": {"$out": "x"}, "$merge": {"$merge": "x"}, "$facet": {"$facet": {"a": []}}, "$unwind": {"$unwind": "$a"}, "$count": {"$count": "x"}, "$sample": {"$sample": {"size": 1}}, "$densify": {"$densify": {"field": "a", "range": {"step": 1, "bounds": "full"}}},
              "$changeStreamSplitLargeEvent": {"$changeStreamSplitLargeEvent": {}}}.items():
    stream(f"followed by {t}", [ins({"_id": 5, "a": 1})], then=[st])
stream("two stages that split", [ins({"_id": 5})], then=[{"$changeStreamSplitLargeEvent": {}}, {"$match": {}}])
CI = {"locale": "en", "strength": 2}
stream("compares with the collation it is given", [ins({"_id": 5, "t": "abc"}, {"_id": 6, "t": "ABC"})], then=[{"$match": {"fullDocument.t": {"$in": ["ABC", None]}}}], more={"collation": CI})
WATCH = lambda o, on="c", **more: agg({"$changeStream": o}, on=on, **more)
larges("Change streams", {f"checks: {t}": c for t, c in {
    **{f"option {o}": WATCH(o) for o in ({"fullDocument": "x"}, {"fullDocumentBeforeChange": "x"}, {"resumeAfter": {}}, {"resumeAfter": {"_data": "zz"}}, {"resumeAfter": 5}, {"startAfter": {"_data": ""}}, {"startAtOperationTime": 5}, {"foo": 1}, {"allChangesForCluster": True}, {"showExpandedEvents": "x"}, {"showSystemEvents": "x"}, {"showMigrationEvents": True}, {"version": "x"}, {"version": "v1"}, {"supportedEvents": ["x"]},
                                         {"resumeAfter": {"_data": "8200"}, "startAfter": {"_data": "8200"}}, {"showCommitTimestamp": True}, {"ignoreRemovedShards": True})},
    "not first": agg({"$match": {}}, {"$changeStream": {}}), "of a view": WATCH({}, "v"), "of system.views": WATCH({}, "system.views"), "within $lookup": agg({"$lookup": {"from": "c", "pipeline": [{"$changeStream": {}}], "as": "x"}}), "within $facet": agg({"$facet": {"a": [{"$changeStream": {}}]}}), "within $unionWith": agg({"$unionWith": {"coll": "c", "pipeline": [{"$changeStream": {}}]}}),
    "the admin database": adm(WATCH({}, 1)), "the config database": {**WATCH({}, 1), "$db": "config"}, "the local database": {**WATCH({}, 1), "$db": "local"}, "a cluster's, elsewhere": WATCH({"allChangesForCluster": True}, 1), "a cluster's, of a collection": adm(WATCH({"allChangesForCluster": True}, "x")), "readConcern local": WATCH({}, readConcern={"level": "local"}), "readConcern snapshot": WATCH({}, readConcern={"level": "snapshot"}), "a number": WATCH(5),
}.items()}, setup={**C, "v": {"options": {"viewOn": "c", "pipeline": []}}}, fails="maybe", ignore=["cursor.postBatchResumeToken"])
larges("Change streams", {f"apiStrict and {o or 'nothing'}": WATCH(o, apiVersion="1", apiStrict=True) for o in ({}, {"showExpandedEvents": True}, {"showExpandedEvents": False}, {"showSystemEvents": True}, {"showSystemEvents": False}, {"showMigrationEvents": True}, {"showRawUpdateDescription": True}, {"fullDocument": "updateLookup"}, {"fullDocumentBeforeChange": "whenAvailable"})}, setup=C, fails="maybe", ignore=["cursor.postBatchResumeToken"])


def resumed(kind, invalidate):
    """Resumes after each event, and after the one that ended the stream."""
    def call(x):
        x.run({"create": "c"})
        cur = x.run(WATCH({}))["cursor"]
        x.run(ins(*({"_id": i} for i in range(3))))
        if invalidate:
            x.run({"drop": "c"})
        seen, id = [], cur["id"]
        for _ in range(50):
            if len(seen) >= (5 if invalidate else 3) or not id:
                break
            b = x.run({"getMore": Int64(id), "collection": "c", "maxTimeMS": 100})["cursor"]
            seen += b["nextBatch"]
            id = b["id"]
        x.run(ins({"_id": 9}))
        out = []
        for e in seen:
            try:
                b = x.run(WATCH({kind: e["_id"]}))["cursor"]
                got = list(b["firstBatch"])
                for _ in range(30):
                    if any((g.get("documentKey") or {}).get("_id") == 9 for g in got) or not b["id"]:
                        break
                    b = x.run({"getMore": Int64(b["id"]), "collection": "c", "maxTimeMS": 100})["cursor"]
                    got += b["nextBatch"]
                out.append([[g["operationType"], (g.get("documentKey") or {}).get("_id")] for g in got])
            except Exception as err:
                out.append(["refused", (getattr(err, "details", None) or {}).get("code")])
        return [[e["operationType"] for e in seen], out]
    return call


for k in ("resumeAfter", "startAfter"):
    for inv in (False, True):
        large("Change streams", f"{k} each event{', and the end of the stream' if inv else ''}", resumed(k, inv))

# ---------------------------------------------------------------- transactions


def within(*steps, end="abortTransaction", start=None, last=None):
    """Steps in one transaction, then its end."""
    out = [{"run": {"startSession": 1}, "as": "s", "only": ["ok"]}]
    for i, s in enumerate(steps):
        out.append({"run": {**s, "lsid": Ref("s.id"), "txnNumber": Int64(1), "autocommit": False, **({"startTransaction": True, **(start or {})} if i == 0 else {})}, "client": "t"})
    return [*out, {"run": adm({end: 1, "lsid": Ref("s.id"), "txnNumber": Int64(1), "autocommit": False, **(last or {})}), "client": "t"}]


ONE = {**C, "e": {}, "i": {"docs": [{"_id": 1, "a": 1}], "indexes": [{"key": {"a": 1}, "name": "a"}]}, "k": {"options": {"capped": True, "size": 4096}, "docs": [{"_id": 1}]}, "v": {"options": {"viewOn": "c", "pipeline": []}}, "system.js": [{"_id": "q", "value": 1}]}
IN = {"create": {"create": "n1"}, "create of one that is there": {"create": "c"}, "create with options": {"create": "n2", "capped": True, "size": 4096}, "create a view": {"create": "n3", "viewOn": "c", "pipeline": []}, "create a time series": {"create": "n4", "timeseries": {"timeField": "t"}}, "create system.js": {"create": "system.js"},
      "createIndexes, the same": mk({"a": 1}, coll="i"), "createIndexes, new": mk({"b": 1}, coll="i"), "createIndexes, an empty collection": mk({"b": 1}, coll="e"), "createIndexes, a new collection": mk({"b": 1}, coll="n5"), "createIndexes, another key of the same name": {"createIndexes": "i", "indexes": [{"key": {"b": 1}, "name": "a"}]}, "createIndexes, another name of the same key": {"createIndexes": "i", "indexes": [{"key": {"a": 1}, "name": "b"}]},
      "createIndexes, none": {"createIndexes": "i", "indexes": []}, "drop": {"drop": "c"}, "dropIndexes": {"dropIndexes": "i", "index": "*"}, "collMod": {"collMod": "c"}, "listCollections": {"listCollections": 1}, "listIndexes": {"listIndexes": "c"}, "count": {"count": "c"}, "distinct": {"distinct": "c", "key": "a"}, "ping": {"ping": 1}, "hello": {"hello": 1}, "dbStats": {"dbStats": 1}, "collStats": {"collStats": "c"}, "explain": {"explain": {"find": "c"}},
      "mapReduce": {"mapReduce": "c", "map": Code("function() {}"), "reduce": Code("function() {}"), "out": {"inline": 1}}, "$out": agg({"$out": "x"}), "$merge": agg({"$merge": "x"}), "$collStats": agg({"$collStats": {"count": {}}}), "$indexStats": agg({"$indexStats": {}}), "$changeStream": agg({"$changeStream": {}}), "$currentOp": adm(agg({"$currentOp": {}}, on=1)), "validate": {"validate": "c"},
      "a view": {"find": "v"}, "system.js": {"find": "system.js"}, "a change of system.js": upd({}, {"$set": {"z": 1}}, coll="system.js"), "system.views": {"find": "system.views"}, "a delete in a capped collection": {"delete": "k", "deletes": [{"q": {}, "limit": 1}]}, "an update in a capped collection": upd({}, {"$set": {"b": 1}}, coll="k"), "an insert in a capped collection": ins({"_id": 2}, coll="k"),
      "findAndModify in a capped collection": {"findAndModify": "k", "remove": True}, "tailable": {"find": "k", "tailable": True}, "a document that is there": ins({"_id": 1}), "a filter that is wrong": {"find": "c", "filter": {"$bad": 1}}, "an unknown command": {"nonesuch": 1}, "a write concern": ins({"_id": 9}, writeConcern={"w": 1}), "killCursors": {"killCursors": "c", "cursors": [Int64(1)]}, "a cursor that isn't there": {"getMore": Int64(1), "collection": "c"},
      "the config database": {"find": "x", "$db": "config"}, "the admin database": {"find": "x", "$db": "admin"}, "a write to the admin database": {**ins({"_id": 1}, coll="x"), "$db": "admin"}, "a write to the config database": {**ins({"_id": 1}, coll="x"), "$db": "config"}, "the local database": {**ins({"_id": 1}, coll="x"), "$db": "local"}, "bulkWrite": adm({"bulkWrite": 1, "ops": [{"insert": 0, "document": {"_id": 9}}], "nsInfo": [{"ns": "@db.c"}]}),
      "renameCollection": adm({"renameCollection": "@db.c", "to": "@db.d"}), "an upsert": upd({"_id": 9}, {"$set": {"a": 1}}, upsert=True), "a new collection": ins({"_id": 1}, coll="n6")}
for t, cmd in IN.items():
    large("Transactions", f"first command: {t}", *within(cmd, {"find": "c", "sort": {"_id": 1}}), setup=ONE, fails="maybe", state=False, ignore=["cursor.firstBatch"] if "$" in t or "list" in t or "system" in t else [])
    large("Transactions", f"second command: {t}", *within({"find": "c", "limit": 1, "singleBatch": True}, cmd, end="commitTransaction"), setup=ONE, fails="maybe", state=False, ignore=["cursor.firstBatch"] if "$" in t or "list" in t or "system" in t else [])
# the way that distinct reads shows in its answer (see found_reads.py), so it must not depend on the transaction
SOME = {"c": {"docs": [{"_id": 0, "a": 1, "b": 1}, {"_id": 1, "a": 2}, {"_id": 2, "b": 1}, {"_id": 3, "a": "k" * 3000}], "indexes": [{"key": {"a": 1}, "name": "a"}]}}
for t, q in {"no filter": {}, "not equal": {"query": {"a": {"$ne": 1}}}, "always true": {"query": {"$expr": True}}}.items():
    values = {"distinct": "c", "key": "a", **q}
    large("Transactions", f"distinct, {t}", *within(values, ins({"_id": 9, "a": 3}), values, {"delete": "c", "deletes": [{"q": {"_id": 2}, "limit": 1}]}, values, ins({"_id": 10, "b": 1}), values), setup=SOME, sets=["values"])
    large("Transactions", f"distinct while others write, {t}", *within(values)[:2], {"insert": "c", "documents": [{"_id": 9, "a": 3}]}, {"delete": "c", "deletes": [{"q": {"_id": 2}, "limit": 1}]}, *[{**s, "run": {k: v for k, v in s["run"].items() if k != "startTransaction"}} for s in within(values)[1:]], setup=SOME, sets=["values"])
API = {"none": {}, "version 1": {"apiVersion": "1"}, "strict": {"apiVersion": "1", "apiStrict": True}, "deprecation errors": {"apiVersion": "1", "apiStrict": False, "apiDeprecationErrors": True}}
for a, x in API.items():
    for b, y in API.items():
        large("Transactions", f"API parameters: {a}, then {b}", *within({**ins({"_id": 9}), **x}, {**ins({"_id": 10}), **y}, last=x), setup=C, fails="maybe")
        large("Stable API", f"getMore: {a}, then {b}", {"run": {"find": "c", "batchSize": 1, **x}, "as": "f"}, {"getMore": Ref("f.cursor.id"), "collection": "c", **y}, setup=C, fails="maybe")
for t, o in {"readConcern local": {"readConcern": {"level": "local"}}, "available": {"readConcern": {"level": "available"}}, "linearizable": {"readConcern": {"level": "linearizable"}}, "snapshot": {"readConcern": {"level": "snapshot"}}, "majority": {"readConcern": {"level": "majority"}}, "autocommit true": {"autocommit": True}, "startTransaction false": {"startTransaction": False},
             "a session that is a number": {"lsid": 5}, "a number that is an int": {"txnNumber": 1}, "a negative number": {"txnNumber": Int64(-1)}, "an unknown option": {"foo": 1}, "startTransaction as text": {"startTransaction": "x"}, "maxTimeMS": {"maxTimeMS": 1000}, "a read preference": {"$readPreference": {"mode": "secondary"}}}.items():
    large("Transactions", f"starting with {t}", *within({"find": "c", "limit": 1, "singleBatch": True}, start=o), setup=C, fails="maybe")
LS = {"lsid": Ref("s.id")}
for t, o in {"without autocommit": {**LS, "txnNumber": Int64(1), "startTransaction": True}, "without a number": {**LS, "startTransaction": True, "autocommit": False}, "without a session": {"txnNumber": Int64(1), "startTransaction": True, "autocommit": False}, "going on with nothing": {**LS, "txnNumber": Int64(1), "autocommit": False}, "autocommit alone": {**LS, "autocommit": False}, "a number for a read": {**LS, "txnNumber": Int64(1)}}.items():
    large("Transactions", f"fields that don't fit: {t}", {"run": {"startSession": 1}, "as": "s", "only": ["ok"]}, {"find": "c", **o}, ins({"_id": 9}, **o), setup=C, fails="maybe")
for end in ("commitTransaction", "abortTransaction"):
    large("Transactions", f"{end} of nothing, twice, and after a failure", {"run": {"startSession": 1}, "as": "s", "only": ["ok"]}, *(adm({end: 1, **LS, "txnNumber": Int64(n), "autocommit": False}) for n in (1, 2)), ins({"_id": 7}, **LS, txnNumber=Int64(3), startTransaction=True, autocommit=False), adm({end: 1, **LS, "txnNumber": Int64(3), "autocommit": False}), adm({end: 1, **LS, "txnNumber": Int64(3), "autocommit": False}),
          ins({"_id": 1}, **LS, txnNumber=Int64(4), startTransaction=True, autocommit=False), adm({end: 1, **LS, "txnNumber": Int64(4), "autocommit": False}), adm({end: 1}), {end: 1, **LS, "txnNumber": Int64(4), "autocommit": False}, setup=C, fails="maybe")
large("Transactions", "a write that meets another one", *within(upd({"_id": 1}, {"$set": {"a": 5}})), setup=C)
large("Transactions", "a conflict carries its label", {"run": {"startSession": 1}, "as": "s", "only": ["ok"]}, {"find": "c", "limit": 1, "singleBatch": True, **LS, "txnNumber": Int64(1), "startTransaction": True, "autocommit": False}, upd({"_id": 1}, {"$set": {"a": 7}}), no({**upd({"_id": 1}, {"$set": {"a": 6}}), **LS, "txnNumber": Int64(1), "autocommit": False}), no(adm({"commitTransaction": 1, **LS, "txnNumber": Int64(1), "autocommit": False})), setup=C)
for t, w in {"majority": {"w": "majority"}, "too many members": {"w": 5, "wtimeout": 100}, "0": {"w": 0}}.items():
    for c, cmd in {"insert": ins({"_id": 9}), "a double": ins({"_id": 1}), "update": upd({"_id": 1}, {"$set": {"a": 5}}), "drop of nothing": {"drop": "zz"}, "createIndexes": mk({"a": 1}), "a failing create": {"create": "c", "capped": True, "size": 5000}, "a failing collMod": {"collMod": "zz"}, "findAndModify": {"findAndModify": "c", "query": {"_id": 1}, "remove": True}}.items():
        large("Read and write concerns", f"{c} with {t}", {**cmd, "writeConcern": w}, setup=C, fails="maybe", ignore=["electionId"])

# ---------------------------------------------------------------- applyOps

OPS = {"an insert": {"op": "i", "ns": "@db.c", "o": {"_id": 9}}, "an insert that is there": {"op": "i", "ns": "@db.c", "o": {"_id": 1, "z": 1}}, "an update": {"op": "u", "ns": "@db.c", "o2": {"_id": 1}, "o": {"$v": 2, "diff": {"u": {"a": 5}}}}, "an update of nothing": {"op": "u", "ns": "@db.c", "o2": {"_id": 99}, "o": {"$v": 2, "diff": {"u": {"a": 5}}}}, "an upsert": {"op": "u", "ns": "@db.c", "o2": {"_id": 99}, "o": {"a": 1}, "b": True},
       "an update with $set": {"op": "u", "ns": "@db.c", "o2": {"_id": 1}, "o": {"$set": {"a": 1}}}, "version 1": {"op": "u", "ns": "@db.c", "o2": {"_id": 1}, "o": {"$v": 1, "$set": {"a": 1}}}, "without o2": {"op": "u", "ns": "@db.c", "o": {"a": 1}}, "a delete": {"op": "d", "ns": "@db.c", "o": {"_id": 1}}, "a delete of nothing": {"op": "d", "ns": "@db.c", "o": {"_id": 77}}, "a delete without _id": {"op": "d", "ns": "@db.c", "o": {}},
       "no collection": {"op": "i", "ns": "@db.zz", "o": {"_id": 1}}, "no name": {"op": "i", "ns": "", "o": {"_id": 1}}, "no o": {"op": "i", "ns": "@db.c"}, "an unknown kind": {"op": "x", "ns": "@db.c", "o": {}}, "no kind": {"ns": "@db.c", "o": {}}, "nothing": {"op": "n", "ns": "", "o": {"a": 1}}, "a number": 5, "a command": {"op": "c", "ns": "@db.$cmd", "o": {"create": "n"}}, "a command that is unknown": {"op": "c", "ns": "@db.$cmd", "o": {"foo": 1}}, "a drop": {"op": "c", "ns": "@db.$cmd", "o": {"drop": "c"}},
       "an insert without _id": {"op": "i", "ns": "@db.c", "o": {"a": 1}}, "an insert into system.views": {"op": "i", "ns": "@db.system.views", "o": {"_id": "@db.x", "viewOn": "c", "pipeline": []}}}
for t, op in OPS.items():
    for kind in ("single", "replset"):
        other("applyOps", f"{t}, {'a replica set' if kind == 'replset' else 'one server'}", adm({"applyOps": [op]}), adm({"applyOps": [op, {"op": "i", "ns": "@db.c", "o": {"_id": 50}}], "alwaysUpsert": False}), {"find": "c", "sort": {"_id": 1}}, setup=C, on=kind, fails="maybe", ignore=["writeErrors.*.errmsg"], state=False)
others("applyOps", {t: adm(c) for t, c in {"no list": {"applyOps": 5}, "an empty list": {"applyOps": []}, "an unknown option": {"applyOps": [], "foo": 1}, "preCondition": {"applyOps": [OPS["an insert"]], "preCondition": [{"ns": "@db.c", "q": {"_id": 1}, "res": {"a": 1}}]}}.items()}, setup=C, fails="maybe")

# ---------------------------------------------------------------- the profiler, top and counters

PROFILED = {"find": {"find": "c", "filter": {"a": 1}}, "find with a sort": {"find": "c", "sort": {"a": -1}, "comment": "hey"}, "find by _id": {"find": "c", "filter": {"_id": 1}}, "find with an index": {"find": "i", "filter": {"a": 1}}, "a count": {"count": "c", "query": {"a": 1}}, "distinct": {"distinct": "c", "key": "a"}, "aggregate": agg({"$match": {"a": 1}}, {"$group": {"_id": "$a"}}), "aggregate with $out": agg({"$out": "o"}),
            "insert": ins({"_id": 7}, {"_id": 8}), "insert, a double": ins({"_id": 1}), "two updates": upd({"_id": 1}, {"$set": {"b": 1}}, {"$set": {"b": 2}}), "an upsert": upd({"_id": 50}, {"$set": {"b": 1}}, upsert=True), "a comment on an update": {**upd({"_id": 1}, {"$set": {"b": 1}}), "comment": "hey"}, "two deletes": {"delete": "c", "deletes": [{"q": {"_id": 1}, "limit": 1}, {"q": {"a": 2}, "limit": 0}]},
            "findAndModify": {"findAndModify": "c", "query": {"a": 1}, "update": {"$set": {"b": 1}}}, "findAndModify, remove": {"findAndModify": "c", "query": {"a": 1}, "remove": True}, "bulkWrite": adm({"bulkWrite": 1, "ops": [{"insert": 0, "document": {"_id": 70}}, {"update": 0, "filter": {"_id": 70}, "updateMods": {"$set": {"a": 4}}}, {"delete": 0, "filter": {"_id": 70}}], "nsInfo": [{"ns": "@db.c"}]}),
            "a filter that is wrong": {"find": "c", "filter": {"$bad": 1}}, "a view": {"find": "v"}, "commands": {"ping": 1}, "listCollections": {"listCollections": 1}, "createIndexes": mk({"q": 1}), "create": {"create": "n"}, "drop": {"drop": "c"}, "dbStats": {"dbStats": 1}, "explain": {"explain": {"find": "c"}}, "mapReduce": {"mapReduce": "c", "map": Code("function() { emit(1, 1); }"), "reduce": Code("function() { return 1; }"), "out": {"inline": 1}}}
TOLD = {"op": 1, "ns": 1, "keysExamined": 1, "docsExamined": 1, "nreturned": 1, "nMatched": 1, "nModified": 1, "nUpserted": 1, "ndeleted": 1, "ninserted": 1, "hasSortStage": 1, "cursorExhausted": 1, "planSummary": 1, "errCode": 1, "errName": 1, "nBatches": 1, "keysInserted": 1, "keysDeleted": 1, "command.comment": 1, "command.q": 1, "command.multi": 1, "command.upsert": 1, "command.limit": 1, "upsert": 1, "_id": 0}
for t, cmd in PROFILED.items():
    for kind in ("single", "replset"):
        other("profile", f"what it says of {t}, {'a replica set' if kind == 'replset' else 'one server'}", {"profile": 2}, {"run": cmd, "only": []}, {"run": {"profile": 0}, "only": ["ok"]}, {"find": "system.profile", "sort": {"$natural": 1}, "filter": {"command.profile": {"$exists": False}}, "projection": TOLD}, setup=ONE, on=kind, fails="maybe", state=False)
other("profile", "of a cursor's batches", {"profile": 2}, {"run": {"find": "c", "batchSize": 1, "comment": "hey"}, "as": "f", "only": ["ok"]}, {"run": {"getMore": Ref("f.cursor.id"), "collection": "c"}, "only": ["ok"]}, {"run": {"profile": 0}, "only": ["ok"]}, {"find": "system.profile", "sort": {"$natural": 1}, "filter": {"op": {"$in": ["query", "getmore"]}}, "projection": {**TOLD, "originatingCommand.find": 1, "originatingCommand.comment": 1}}, setup=ONE, state=False)
others("profile", {t: {"profile": 0, **o} if "profile" not in o else o for t, o in {"a level of 5": {"profile": 5}, "a filter that is a number": {"filter": 5}, "a filter that is wrong": {"filter": {"$bad": 1}}, "slowms as text": {"slowms": "x"}, "sampleRate above 1": {"sampleRate": 2}, "an unknown option": {"foo": 1}, "level -1": {"profile": -1}}.items()}, fails="maybe", only=["was", "note"], state=False, alone=True)


def counted(read, deeds):
    """How much counters grew with each thing done."""
    def call(x):
        x.run({"create": "t"})
        x.run(ins({"_id": -1, "a": 0}, coll="t"))
        out = {}
        for title, cmd in deeds.items():
            a = read(x)
            try:
                x.run({k: dbname(v, x.name) for k, v in cmd.items()})
            except Exception:
                pass
            b = read(x)
            out[title] = {k: b[k] - a.get(k, 0) for k in b if b[k] != a.get(k, 0)}
        return out
    return call


SMALL = {"insert": ins({"_id": 1, "a": [1]}, {"_id": 2, "a": [2]}, coll="t"), "find": {"find": "t"}, "update": upd({}, {"$set": {"b": 1}}, coll="t", multi=True), "two updates": upd({"_id": 1}, {"$set": {"b": 2}}, {"$set": {"b": 3}}, coll="t"), "findAndModify": {"findAndModify": "t", "query": {}, "update": {"$set": {"z": 1}}}, "aggregate": agg({"$match": {}}, on="t"), "count": {"count": "t"}, "distinct": {"distinct": "t", "key": "a"}, "delete": {"delete": "t", "deletes": [{"q": {"_id": 1}, "limit": 1}]},
         "createIndexes": mk({"a": 1}, coll="t"), "listIndexes": {"listIndexes": "t"}, "collStats": {"collStats": "t"}, "mapReduce": {"mapReduce": "t", "map": Code("function() { emit(1, 1); }"), "reduce": Code("function() { return 1; }"), "out": {"inline": 1}}, "$lookup": agg({"$lookup": {"from": "t", "localField": "a", "foreignField": "a", "as": "x"}}, on="u"), "explain": {"explain": {"find": "t"}},
         "a filter that is wrong": {"find": "t", "filter": {"$bad": 1}}, "a pipeline update": upd({"_id": 2}, [{"$set": {"b": 9}}], coll="t"), "arrayFilters": upd({"_id": 2}, {"$set": {"a.$[i]": 5}}, coll="t", arrayFilters=[{"i": 2}]), "bulkWrite": adm({"bulkWrite": 1, "ops": [{"insert": 0, "document": {"_id": 70}}, {"insert": 0, "document": {"_id": 71}}, {"delete": 0, "filter": {"_id": 70}}], "nsInfo": [{"ns": "@db.t"}]})}


def of_top(x):
    t = x.run({"top": 1, "$db": "admin"})["totals"].get(f"{x.name}.t", {})
    return {k: v["count"] for k, v in t.items()}


def of_latency(x):
    s = x.run(agg({"$collStats": {"latencyStats": {}}}, on="t"))["cursor"]["firstBatch"][0]["latencyStats"]
    return {k: v["ops"] for k, v in s.items()}


def of_server(x):
    s = x.run({"serverStatus": 1, "$db": "admin"})
    m = s["metrics"]
    return {**{k: v for k, v in s["opcounters"].items() if k in ("insert", "update", "delete", "query", "getmore")}, **{f"documents {k}": v for k, v in m["document"].items()}, **{k: m["queryExecutor"][k] for k in ("scanned", "scannedObjects")}, **{f"{c} {k}": m["commands"].get(c, {}).get(k, 0) for c in ("update", "findAndModify") for k in ("pipeline", "arrayFilters")}}


other("top", "what counts as what", counted(of_top, SMALL), alone=True)
stage("$collStats", "latencyStats: what counts as what", counted(of_latency, SMALL), alone=True)
other("serverStatus", "what its counters count", counted(of_server, {k: v for k, v in SMALL.items() if k not in ("mapReduce", "bulkWrite", "createIndexes", "collStats", "explain")}), alone=True)
stages("$collStats", {t: agg({"$collStats": s}, on=on) for t, (s, on) in {"nothing asked": ({}, "c"), "an unknown field": ({"x": 1}, "c"), "latencyStats as a number": ({"latencyStats": 5}, "c"), "histograms as a number": ({"latencyStats": {"histograms": 5}}, "c"), "a scale of text": ({"storageStats": {"scale": "x"}}, "c"), "count of a view": ({"count": {}}, "v"), "storageStats of a view": ({"storageStats": {}}, "v"), "count of nothing": ({"count": {}}, "zz"), "storageStats of nothing": ({"storageStats": {}}, "zz")}.items()},
       setup=ONE, fails="maybe", ignore=["cursor.firstBatch.*.localTime", "cursor.firstBatch.*.host", "cursor.firstBatch.*.storageStats"], state=False)

# ---------------------------------------------------------------- strict clients

STRICT = {"apiVersion": "1", "apiStrict": True}
for t, cmd in {**{k: {k: v} for k, v in {"ping": 1, "hello": 1, "buildInfo": 1, "serverStatus": 1, "count": "c", "collStats": "c", "dbStats": 1, "listCollections": 1, "listIndexes": "c", "validate": "c", "currentOp": 1, "top": 1, "getParameter": 1, "listDatabases": 1, "hostInfo": 1, "nonesuch": 1, "dataSize": "@db.c", "profile": -1, "collMod": "c", "drop": "zz", "dropDatabase": 1, "compact": "c"}.items()},
              "find": {"find": "c"}, **{f"find with {k}": {"find": "c", k: v} for k, v in {"min": {"_id": 1}, "max": {"_id": 1}, "returnKey": True, "showRecordId": True, "tailable": True, "oplogReplay": True, "noCursorTimeout": True, "awaitData": True, "allowPartialResults": True, "let": {"a": 1}, "hint": {"_id": 1}, "collation": {"locale": "en"}, "singleBatch": True, "allowDiskUse": True}.items()},
              **{f"a filter with {next(iter(f))}": {"find": "c", "filter": f} for f in ({"$text": {"$search": "x"}}, {"$where": "1"}, {"$expr": {"$sigmoid": 1}}, {"$jsonSchema": {}}, {"$expr": {"$function": {"body": "function() {}", "args": [], "lang": "js"}}})}, "a projection": {"find": "c", "projection": {"a": {"$sigmoid": 1}}},
              **{f"stage {next(iter(s))} {next(iter(s.values()))}": agg(s) for s in ({"$collStats": {}}, {"$collStats": {"count": {}}}, {"$collStats": {"storageStats": {}}}, {"$collStats": {"count": {}, "latencyStats": {}}}, {"$indexStats": {}}, {"$planCacheStats": {}}, {"$densify": {"field": "a", "range": {"step": 1, "bounds": "full"}}}, {"$sample": {"size": 1}}, {"$fill": {"output": {"a": {"value": 1}}}}, {"$listSessions": {}}, {"$out": "o"}, {"$merge": "o"}, {"$unionWith": "c"}, {"$group": {"_id": 1, "x": {"$median": {"input": "$a", "method": "approximate"}}}},
                                                                             {"$lookup": {"from": "c", "pipeline": [{"$indexStats": {}}], "as": "x"}}, {"$facet": {"a": [{"$collStats": {}}]}}, {"$setWindowFields": {"output": {"x": {"$sum": 1}}}})},
              **{f"aggregate with {k}": agg({"$match": {}}, **{k: v}) for k, v in {"hint": "_id_", "explain": True, "let": {"a": 1}, "allowDiskUse": True, "comment": "x", "collation": {"locale": "en"}}.items()},
              **{f"an index with {k}": mk({"q": 1}, **{k: v}) for k, v in {"unique": True, "sparse": True, "background": True, "bucketSize": 1, "expireAfterSeconds": 1, "hidden": False, "prepareUnique": True, "dropDups": True}.items()}, **{f"an index of the kind {k}": mk({"q": k}) for k in ("text", "2d", "2dsphere", "hashed")},
              **{f"create with {k}": {"create": "n", k: v} for k, v in {"capped": True, "autoIndexId": True, "validator": {"a": 1}, "timeseries": {"timeField": "t"}, "changeStreamPreAndPostImages": {"enabled": False}, "storageEngine": {"wiredTiger": {}}, "temp": True}.items()}, "explain": {"explain": {"find": "c"}}, "explain of another command": {"explain": {"distinct": "c", "key": "a"}}, "update": upd({}, {"$set": {"b": 1}}), "bulkWrite": adm({"bulkWrite": 1, "ops": [{"insert": 0, "document": {"_id": 9}}], "nsInfo": [{"ns": "@db.c"}]})}.items():
    large("Stable API", f"strict: {t}", {"run": {**cmd, **STRICT}, "only": ["ok"]}, setup=C, on="single", fails="maybe", state=False)
larges("Stable API", {f"parameters: {t}": {"ping": 1, **o} for t, o in {"version 2": {"apiVersion": "2"}, "a number": {"apiVersion": 1}, "nothing": {"apiVersion": ""}, "strict without a version": {"apiStrict": True}, "deprecation without a version": {"apiDeprecationErrors": True}, "strict as text": {"apiVersion": "1", "apiStrict": "x"}, "strict as a number": {"apiVersion": "1", "apiStrict": 1}}.items()}, on="single", fails="maybe")
large("Stable API", "a server that asks for a version", adm({"setParameter": 1, "requireApiVersion": True}), {"run": {"ping": 1}, "client": "b"}, {"run": {"ping": 1, "apiVersion": "1"}, "client": "b"}, {"run": {"hello": 1}, "only": ["ok"], "client": "b"}, {"run": adm({"setParameter": 1, "requireApiVersion": False, "apiVersion": "1"}), "client": "b"}, {"ping": 1}, on="testing", alone=True, fails="maybe")

# ---------------------------------------------------------------- functions that sleep, writes that wait

SLOW = {"find": "c", "filter": {"$where": "sleep(100000) || true"}, "comment": "slow"}
SEEN = lambda what: {"run": adm(agg({"$currentOp": {}}, {"$match": what}, {"$project": {"op": 1, "ns": 1, "opid": 1}}, on=1)), "as": "o", "until": {"cursor.firstBatch.0.op": "query"}, "ignore": ["cursor.firstBatch.*.opid"]}
write("find", "a function that sleeps is seen, stopped, and holds up nobody", {"run": SLOW, "client": "b", "background": True, "as": "x"}, SEEN({"command.comment": "slow"}), {"run": {"find": "c", "sort": {"_id": 1}}, "client": "d"}, {"run": adm({"killOp": 1, "op": Ref("o.cursor.firstBatch.0.opid")}), "fails": "maybe", "only": []}, setup=C, timeout=30, alone=True)

# ---------------------------------------------------------------- fail points, on servers that take test commands

LSID = {"lsid": {"id": Binary(uuid.UUID(int=5).bytes, 4)}}


def fail(data, mode=None, name="failCommand"):
    return adm({"configureFailPoint": name, "mode": mode or {"times": 1}, **({"data": data} if data is not None else {})})


POINTS = {
    "an error": [fail({"failCommands": ["ping"], "errorCode": 91}), {"ping": 1}, {"ping": 1}], "twice, with labels": [fail({"failCommands": ["ping"], "errorCode": 9999, "errorLabels": ["a", "b"]}, {"times": 2})] + [{"ping": 1}] * 3, "after two others": [fail({"failCommands": ["ping"], "errorCode": 11600}, {"skip": 2})] + [{"ping": 1}] * 4, "without an error": [fail({"failCommands": ["ping"]}), {"ping": 1}],
    "a write concern error": [fail({"failCommands": ["insert"], "writeConcernError": {"code": 91, "errmsg": "x", "errorLabels": ["RetryableWriteError"]}}), ins({"_id": 9}), ins({"_id": 10})], "a write concern error, retryable": [fail({"failCommands": ["insert"], "writeConcernError": {"code": 91, "errmsg": "x"}}), ins({"_id": 9}, **LSID, txnNumber=Int64(5))],
    "a label for a retryable write": [fail({"failCommands": ["insert"], "errorCode": 91}, {"times": 2}), ins({"_id": 9}, **LSID, txnNumber=Int64(6)), ins({"_id": 9})], "no labels": [fail({"failCommands": ["insert"], "errorCode": 91, "errorLabels": []}), ins({"_id": 9}, **LSID, txnNumber=Int64(7))], "another collection": [fail({"failCommands": ["insert"], "errorCode": 8, "namespace": "@db.other"}), ins({"_id": 9}), ins({"_id": 9}, coll="other")],
    "another program": [fail({"failCommands": ["insert"], "errorCode": 8, "appName": "nope"}), ins({"_id": 9})], "all commands": [fail({"failAllCommands": True, "errorCode": 8, "failCommands": []}, {"times": 1}), {"ping": 1}, {"ping": 1}],
    "in a transaction": [fail({"failCommands": ["find"], "errorCode": 251}), {"find": "c", **LSID, "txnNumber": Int64(20), "startTransaction": True, "autocommit": False}], "at the commit": [ins({"_id": 9}, **LSID, txnNumber=Int64(21), startTransaction=True, autocommit=False), fail({"failCommands": ["commitTransaction"], "errorCode": 91}), *[adm({"commitTransaction": 1, **LSID, "txnNumber": Int64(21), "autocommit": False})] * 2],
    "before a retryable write is kept": [fail({"failBeforeCommitExceptionCode": 91, "closeConnection": False}, name="onPrimaryTransactionalWrite"), *[ins({"_id": 9}, **LSID, txnNumber=Int64(30))] * 2, fail(None, "off", "onPrimaryTransactionalWrite")]}
for t, steps in POINTS.items():
    large("Retryable writes", f"fail points: {t}", *steps, fail(None, "off"), setup=C, on="testing", alone=True, fails="maybe", ignore=["count"])
larges("Retryable writes", {f"fail points, checks: {t}": c for t, c in {**{f"mode {m}": fail({"failCommands": ["zz"], "errorCode": 1}, m) for m in ("blah", {"foo": 1}, {"times": -1}, 3, {"activationProbability": 2}, {"times": 1, "skip": 1}, {"times": "a"}, "alwaysOn")}, "no mode": adm({"configureFailPoint": "failCommand"}), "data that is a number": fail(3), "an unknown one": fail({}, name="nosuch"), "an unknown option": {**fail({"failCommands": []}), "foo": 1}, "elsewhere than in admin": {**fail({"failCommands": []}), "$db": "@db"}, "a name that is a number": fail({}, name=1)}.items()},
       after=[fail(None, "off")], on="testing", alone=True, fails="maybe", ignore=["count"])

# ---------------------------------------------------------------- what the tests of DocumentDB found besides


def token(change, on="c", what=None, then=(), of="c", way="resumeAfter"):
    """Resumes a stream with the token of an insert into `of`, changed in some way."""
    def call(x):
        for c in ("c", "d"):
            x.run({"create": c})
        cur = x.run({"aggregate": 1, "pipeline": [{"$changeStream": {"showExpandedEvents": True}}], "cursor": {}})["cursor"]
        x.run(ins({"_id": 1}, coll="d"))
        x.run(mk({"a": 1}))
        x.run(ins({"_id": 1}))
        got = {}
        for _ in range(50):
            for e in x.run({"getMore": Int64(cur["id"]), "collection": "$cmd.aggregate", "maxTimeMS": 100})["cursor"]["nextBatch"]:
                got[e["operationType"] + e["ns"]["coll"]] = e["_id"]
            if "insertc" in got:
                break
        given = change(dict(got[of if of in got else "insert" + of]))
        if given is None:
            return ["no such token"]
        try:
            r = x.run({"aggregate": 1 if on is None else on, "pipeline": [{"$changeStream": {way: given, **(what or {})}}, *then], "cursor": {}})["cursor"]
            r = r["firstBatch"] or x.run({"getMore": Int64(r["id"]), "collection": on or "$cmd.aggregate", "maxTimeMS": 300})["cursor"]["nextBatch"]
            return [[e["operationType"], (e.get("documentKey") or {}).get("_id")] for e in r]
        except Exception as e:
            return ["refused", (getattr(e, "details", None) or {}).get("code", type(e).__name__), (getattr(e, "details", None) or {}).get("errorLabels")]
    return call


def data(f):
    return lambda t: {**t, "_data": f(t["_data"])}


same = lambda t: t
SPLIT = {"$changeStreamSplitLargeEvent": {}}
for t, f in {"as it is": data(str), "in lower case": data(str.lower), "without its last byte": data(lambda s: s[:-2]), "with bytes behind it": data(lambda s: s + "0405"), "of another kind": data(lambda s: "83" + s[2:]),
             "with only a time": data(lambda s: s[:18]), "_data null": data(lambda s: None), "_data a number": data(lambda s: 5), "_data empty": data(lambda s: ""), "no _data": lambda t: {}, "_typeBits null": lambda t: {**t, "_typeBits": None},
             "_typeBits a number": lambda t: {**t, "_typeBits": 5}}.items():
    for way in ("resumeAfter", "startAfter"):
        large("Change streams", f"{way}, a token {t}", token(f, way=way), timeout=60)
for t, how in {"another collection": {"of": "d"}, "another collection, by the database": {"of": "d", "on": None}, "an event that only expanded streams give": {"of": "createIndexesc"}, "the same, expanded": {"of": "createIndexesc", "what": {"showExpandedEvents": True}},
               "with a stage that splits": {"then": [SPLIT]}, "left out by the pipeline": {"then": [{"$match": {"operationType": "delete"}}]}}.items():
    large("Change streams", f"resuming from {t}", token(same, **how), timeout=60)
for o in ("resumeAfter", "startAfter", "startAtOperationTime", "fullDocument", "fullDocumentBeforeChange", "showExpandedEvents", "allChangesForCluster"):
    large("Change streams", f"option {o} as null", WATCH({o: None}), fails="maybe", only=["ok"])
MODS = {"an index and a validator": {"index": {"name": "a", "expireAfterSeconds": 6}, "validator": {"a": 1}}, "an index by its keys": {"index": {"keyPattern": {"a": 1}, "expireAfterSeconds": 7}}, "an index that stays the same": {"index": {"name": "a", "expireAfterSeconds": 5}},
        "two things of an index, and images": {"index": {"keyPattern": {"a": 1}, "hidden": True, "expireAfterSeconds": 8}, "validationLevel": "moderate", "changeStreamPreAndPostImages": {"enabled": True}}, "prepareUnique": {"index": {"name": "a", "prepareUnique": True}},
        "nothing": {}, "a validator and an index that is not there": {"validator": {"a": 1}, "index": {"name": "zz", "hidden": True}}, "a level and an index of a wrong kind": {"validationLevel": "off", "index": {"name": 5, "hidden": True}},
        "images and _id hidden": {"changeStreamPreAndPostImages": {"enabled": True}, "index": {"name": "_id_", "hidden": True}}, "a validator and a size, though not capped": {"validator": {"a": 1}, "cappedSize": 4096}}
CAPS = {"both limits": {"cappedSize": 8192, "cappedMax": 100}, "the number": {"cappedMax": 50}, "the size, an index and a validator": {"cappedSize": 8192, "index": {"name": "a", "hidden": True}, "validator": {"b": 1}}, "a size that is wrong, and a validator": {"cappedSize": -1, "validator": {"b": 1}}}
for t, m, capped in [(t, m, False) for t, m in MODS.items()] + [(t, m, True) for t, m in CAPS.items()]:
    first = [{"create": "m", **({"capped": True, "size": 4096} if capped else {})}, mk({"a": 1}, coll="m", **({} if capped else {"expireAfterSeconds": 5}))]
    name = f"collMod{' of a capped collection' if capped else ''}: {t}"
    large("Change streams", f"{name}, as an event", events([*first, {"collMod": "m", **m}], stream={"showExpandedEvents": True}, on=None), timeout=60)
    other("collMod", f"{name}, and what is left", *first, {"collMod": "m", **m}, {"run": {"listCollections": 1, "filter": {"name": "m"}}, "ignore": ["cursor.firstBatch.*.info.uuid"]}, {"listIndexes": "m"}, fails="maybe", state=False)
larges("Transactions", {f"null for {', '.join(o)}, {t}": {**c, **LSID, "txnNumber": Int64(1), **{k: None for k in o}} for o in (["txnNumber"], ["autocommit"], ["startTransaction"], ["txnNumber", "autocommit"], ["autocommit", "startTransaction"], ["txnNumber", "autocommit", "startTransaction"])
                        for t, c in {"an insert": ins({"_id": 9}), "a commit": adm({"commitTransaction": 1}), "an abort": adm({"abortTransaction": 1})}.items()}, setup=C, fails="maybe")
larges("Transactions", {f"a number for {next(iter(c))}": {**c, **LSID, "txnNumber": Int64(0)} for c in ({"ping": 1}, {"hello": 1}, {"count": "c"}, {"drop": "c"}, {"create": "k"}, {"listIndexes": "c"}, {"distinct": "c", "key": "a"}, {"dbStats": 1}, {"buildInfo": 1}, {"validate": "c"}, adm({"listDatabases": 1}))},
       setup=C, fails="maybe", only=["ok"])
for c in ("getParameter", "listDatabases", "replSetGetStatus", "currentOp", "fsync"):
    large("Transactions", f"{c} on another database", *within({"find": "c", "limit": 1, "singleBatch": True}, {c: 1}), setup=C, fails="maybe")
large("Transactions", "$unionWith", *within(agg({"$unionWith": "c"})), setup=C, fails="maybe")
for c in ("killSessions", "endSessions", "killAllSessions", "killAllSessionsByPattern"):
    others(c, {f"{t}": {c: v} for t, v in {"null": [None], "null twice": [None, None], "a number": [5], "null and a number": [None, 5]}.items()}, fails="maybe", alone=True)
for t, v in {"nobody ends one's own": [], "nor null": [None]}.items():
    other("killSessions", t, {"run": {"find": "c", "batchSize": 1, **LSID}, "as": "f"}, {"killSessions": v}, {"getMore": Ref("f.cursor.id"), "collection": "c", **LSID}, setup=C, fails="maybe", alone=True)
others("applyOps", {f"{k}: {v!r}": adm({"applyOps": [], k: v}) for k in ("count", "partialTxn", "prepare", "alwaysUpsert", "preCondition") for v in (None, 1, True, "x")}, fails="maybe")
others("applyOps", {"an operation without a name": adm({"applyOps": [{"op": "", "ns": "@db.c", "o": {"_id": 1}}]})}, fails="maybe")
others("killOp", {f"number {n}": adm({"killOp": 1, "op": n}) for n in (Int64(2147483648), Int64(4294967295), Int64(-2147483649), -5, 0.5, "x")}, fails="maybe")
others("profile", {f"profile {v!r}": {"profile": v} for v in (-0.5, 0.9, 1.5, 2.9, 3, -1.0)}, after=[{"profile": 0}], fails="maybe", state=False)
others("profile", {f"filter {v!r}": {"profile": 0, "filter": v} for v in (None, 5, "unset", "x", {})}, after=[{"profile": 0, "filter": "unset"}], fails="maybe", state=False, ignore=["note"])
W = {"c": [{"_id": 1, "a": 1, "b": {"x": 1}}, {"_id": 2, "a": None}, {"_id": 3, "b": 2}]}
writes("find", {f"a hint on a wildcard index: {q}": {"find": "c", "filter": q, "hint": "w"} for q in ({"a": {"$in": []}}, {"a": {"$ne": None}}, {"a": None}, {"a": {"$in": [None]}}, {"a": {"$nin": []}}, {"a": {"$nin": [None]}}, {"a": {"$nin": [None, 1]}}, {"a": {"$ne": 1}}, {"a": {"$exists": True}},
       {"a": {"$exists": False}}, {"a": {"$gt": None}}, {"$and": [{"a": {"$in": []}}, {"b": 2}]}, {"a": {"$elemMatch": {"$in": []}}}, {"a": {"$ne": None}, "b": 2}, {"b": {"$ne": {"x": 1}}}, {})}, setup=W, before=[{"createIndexes": "c", "indexes": [{"key": {"$**": 1}, "name": "w"}]}], fails="maybe", unordered=True)

# ---------------------------------------------------------------- what a second look at MongoDB's own tests found

UNDEF = {"insert": "u", "documents": [{"_id": i, **d} for i, d in enumerate(({"a": None}, {}, {"a": {}}, {"a": 4}, {"a": {"b": None}}))]}


def undefined(x):
    """An answer from an index alone must hold the documents whose field has the old type undefined, which only raw BSON can say."""
    x.db.client[x.name].command("create", "u")
    raw = lambda i: RawBSONDocument(b"\x11\x00\x00\x00\x10_id\x00" + i.to_bytes(4, "little") + b"\x06a\x00\x00")
    x.db.u.insert_many([raw(10), raw(11)])
    x.run(UNDEF)
    x.run(mk({"a": 1}, coll="u"))
    return [[x.db.command({"count": "u", "query": q}), len(list(x.db.u.find(q, {"_id": 0, "a": 1}))), len(list(x.db.u.find(q)))] for q in ({"a": {"$ne": None}}, {"a": {"$nin": [None, 4]}}, {"a": {"$type": "undefined"}}, {"a": {"$exists": True}}, {"a": None}, {"a": {"$gte": None}})]


write("find", "undefined in an answer from an index alone", undefined)
SL = {"s": [{"_id": 1, "a": [{"b": {"c": [1, 2, 3], "d": 1}}, [{"b": {"c": [1, 2, 3], "d": 1}}], {"b": [{"c": [1, 2, 3], "d": 1}]}, {"b": [[{"c": [1, 2, 3], "d": 1}]]}]}]}
writes("find", {f"$slice in arrays in arrays: {p}": {"find": "s", "projection": p} for p in ({"a.b.c": {"$slice": 1}}, {"a.b.c": {"$slice": 1}, "a.b.d": 1}, {"a.b.c": {"$slice": 1}, "a.b.d": 0}, {"a.b.c": {"$slice": 1}, "a.b.d": {"$add": [1, 1]}}, {"a.b.c": {"$slice": [1, 1]}, "x": "$_id"})}, setup=SL)
for name, cmd in {"insert": ins({"a": 1}, {"a": 2}), "update": {"update": "c", "updates": [{"q": {"_id": i}, "u": {"$set": {"b": 1}}} for i in (0, 1)]}, "delete": {"delete": "c", "deletes": [{"q": {"_id": i}, "limit": 1} for i in (0, 1)]}}.items():
    larges("Retryable writes", {f"numbers of statements, {name}: {ids}": {**cmd, **LSID, "txnNumber": Int64(1), "stmtIds": ids} for ids in ([0, 1], [0, 0], [-2, 1], [-1, -1], [0, -1], [5])}, setup=C, fails="maybe", ignore=["electionId", "opTime"], state=False)
MANY = {"insert": lambda ids: ins(*({"_id": 1000 + i} for i in ids)), "update": lambda ids: {"update": "n", "updates": [{"q": {"_id": i}, "u": {"$inc": {"n": 1}}} for i in ids]}, "delete": lambda ids: {"delete": "n", "deletes": [{"q": {"_id": i}, "limit": 1} for i in ids]},
        "bulkWrite": lambda ids: adm({"bulkWrite": 1, "ops": [{"update": 0, "filter": {"_id": i}, "updateMods": {"$inc": {"n": 1}}} for i in ids], "nsInfo": [{"ns": "@db.n"}], "cursor": {"batchSize": 1000}})}
for name, make in MANY.items():
    # parts of a batch, in several orders, and then all of it, twice
    parts = {"in order": [range(100), range(300)], "backwards": [range(299, 149, -1), range(300)], "mixed": [[i * 77 % 300 for i in range(200)], range(299, -1, -1)], "the odd ones first": [range(1, 300, 2), range(0, 300, 2)]}
    larges("Retryable writes", {f"a large batch in parts, {name}: {how}": [{**make(ids), "lsid": {"id": Binary(uuid.uuid5(uuid.UUID(int=6), name + how).bytes, 4)}, "txnNumber": Int64(1), "stmtIds": list(ids)} for ids in (*p, range(300), range(300))]
                                for how, p in parts.items()},   # each has its own session, for cases run at the same time
           setup={"n": [{"_id": i, "n": 0} for i in range(300)]}, ignore=["electionId", "opTime"])
for level in ("local", "majority", "snapshot"):
    large("Transactions", f"a new collection with read concern {level}, and what comes after it", *within({"find": "c", "limit": 1, "singleBatch": True}, {"create": "n"}, ins({"_id": 9}), start={"readConcern": {"level": level}}), setup=C, fails="maybe")
SYS = ("system.profile", "system.views", "system.foo", "system.js")
writes("bulkWrite", {f"into {n}: {next(iter(op))}": adm({"bulkWrite": 1, "ops": [op], "nsInfo": [{"ns": f"@db.{n}"}]}) for n in SYS for op in ({"update": 0, "filter": {"_id": 1}, "updateMods": {"$set": {"s": 1}}}, {"insert": 0, "document": {"_id": 1}}, {"delete": 0, "filter": {"_id": 1}})}, fails="maybe", state=False)
writes("delete", {f"from {n}": {"delete": n, "deletes": [{"q": {}, "limit": 0}]} for n in SYS}, fails="maybe", state=False)
for t, more in {"": {}, ", told to check": {"bypassDocumentValidation": False}, ", told not to": {"bypassDocumentValidation": True}}.items():
    other("applyOps", f"a validator{t}", {"create": "v"}, ins({"_id": 1, "a": 1}, coll="v"), {"collMod": "v", "validator": {"a": 1}}, adm({"applyOps": [{"op": "i", "ns": "@db.v", "o": {"_id": 2}}], **more}),
          adm({"applyOps": [{"op": "u", "ns": "@db.v", "o2": {"_id": 1}, "o": {"$v": 2, "diff": {"u": {"a": 3}}}}], **more}), {"find": "v"}, fails="maybe")
others("filemd5", {f"a state that is {t}": {"filemd5": 1, "root": "fs", "partialOk": True, "md5state": v} for t, v in {"a number": 5, "a text": "x", "null": None, "too short": b"abc"}.items()}, fails="maybe")
area("Users and security")[1]("rolesInfo", {f"built-in roles of {d}": {"rolesInfo": 1, "showBuiltinRoles": True, "$db": d} for d in ("$external",)}, fails="maybe")
others("createIndexes", {f"a text index again, with {t}": {"createIndexes": "f", "indexes": [{"key": {"a": 1, "b": "text"}, "name": "t", **o}]} for t, o in {"version 2": {"textIndexVersion": 2}, "version 3": {"textIndexVersion": 3}, "the usual language": {"default_language": "english"}, "another language": {"default_language": "french"}, "another name": {"name": "z", "textIndexVersion": 2}}.items()},
       before=[{"createIndexes": "f", "indexes": [{"key": {"a": 1, "b": "text"}, "name": "t"}]}], fails="maybe", ignore=["commitQuorum"])

CASES = [c for cases in LISTS for c in cases]

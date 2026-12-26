"""Every update operator with odd operands, on fields of every type: results, error codes and texts, upserts, positional
updates and array filters. Each case replaces the documents, updates, and shows the reply and what is stored."""
import datetime, re
from bson import *
from bson.json_util import dumps
import pymongo
B = Binary
NAN, INF = float("nan"), float("inf")
D = datetime.datetime(2024, 1, 2)
O = ObjectId("65a0a0a0a0a0a0a0a0a0a0a0")
MAX32, MAX64 = 2**31 - 1, Int64(2**63 - 1)
DATA = {"c": []}

def clean(s): return re.sub(r'"\$oid": "(?!65a0a0a0)[0-9a-f]{24}"', '"$oid": "new"', re.sub(r'\{"\$date": "202[5-9][^}]*\}|\{"\$timestamp": \{"t": 1[7-9][^}]*\}\}', '"now"', dumps(s)))
def up(docs, u, q=None, **k):
    """Runs one update statement; docs are given _ids from 0."""
    def f(db):
        db.c.delete_many({})
        if docs: db.c.insert_many([{"_id": i, **d} for i, d in enumerate(docs)])
        r = db.command({"update": "c", "updates": [{"q": q or {}, "u": u, **k}]})
        e = r.get("writeErrors")
        return clean([[e[0]["code"], e[0]["errmsg"]] if e else "ok", r["n"], r["nModified"], r.get("upserted"), list(db.c.find().sort("_id", 1))])
    f.__name__ = clean([docs, u, q, k])
    return f

# fmt: off
OLD = [1, 5, MAX32, Int64(5), MAX64, 1.5, -0.0, 5.0, 1e300, NAN, INF, Decimal128("1.5"), Decimal128("9.999999999999999999999999999999999E+6144"), "a", "", True, None, D, O, Timestamp(1, 2), B(b"x"), Regex("a"), MinKey(), MaxKey(), {}, {"b": 1}, {"b": 1, "c": {"d": 1}}, [], [1], [1, 5, 3, 5], [[1], [2]], [{"b": 1}, {"b": 2, "c": 3}], ["a", None]]
ARG = [0, 1, -1, 2, MAX32, Int64(1), MAX64, 0.5, -0.0, 1e308, NAN, INF, Decimal128("0.1"), Decimal128("5"), "a", "", True, False, None, D, O, Timestamp(1, 1), Timestamp(0, 0), B(b"\x05"), Regex("a"), MinKey(), {}, {"b": 1}, {"$b": 1}, {"b": {"$c": 1}}, [], [1], [1, 5], [{"b": 1}], [{"$b": 1}]]
NUM = [o for o in OLD if isinstance(o, (int, float, Decimal128)) and not isinstance(o, bool)]
# fmt: on
SOME = [1, 1.5, MAX64, Decimal128("1.5"), "a", None, D, {"b": 1}, [1, 5, 3, 5], [{"b": 1}, {"b": 2, "c": 3}]]
CASES = [up([{"a": o}], {op: {"a": v}}) for op in ("$inc", "$mul") for o in NUM for v in ARG if isinstance(v, (int, float, Decimal128)) and not isinstance(v, bool)]
CASES += [up([{"a": o}], {op: {"a": v}}) for op in ("$inc", "$mul") for o in OLD if o not in NUM for v in (1, "a")]
CASES += [up([{"a": o}], {op: {"a": v}}) for op in ("$min", "$max", "$set") for o in SOME for v in ARG]
CASES += [up([{"a": o}], {op: {"a": v}}) for op in ("$unset", "$pop", "$push", "$addToSet", "$pull", "$pullAll", "$currentDate", "$rename", "$setOnInsert", "$bit") for o in [1, "a", {"b": 1}, [], [1, 5, 3, 5], [{"b": 1}, {"b": 2, "c": 3}]] for v in ARG]
CASES += [up([{"a": o}], {op: {p: v}}) for o in OLD for p in ("a.b", "a.1", "a.b.c") for op, v in (("$set", 7), ("$inc", 1), ("$unset", 1), ("$push", 1), ("$min", 0), ("$pull", 1), ("$pop", 1), ("$addToSet", 1), ("$currentDate", True), ("$pullAll", [1]), ("$rename", "z"))]
CASES += [up([{"x": 1}], {op: {"a": v}}) for op in ("$inc", "$mul", "$min", "$max", "$set", "$unset", "$pop", "$push", "$addToSet", "$pull", "$pullAll", "$currentDate", "$rename", "$setOnInsert", "$bit", "$foo") for v in ARG]
CASES += [up([{"x": 1}], {op: v}) for op in ("$inc", "$set", "$pop", "$rename", "$foo", "$setOnInsert", "a", "$", "$comment", "$v", "$pushAll", "$isolated") for v in ARG]
# $bit
CASES += [up([{"a": o}], {"$bit": {"a": v}}) for o in (5, Int64(5), -1, MAX32, 5.0, Decimal128("5"), "a", None, [1]) for v in ({"and": 3}, {"or": 8}, {"xor": 1}, {"and": Int64(3)}, {"or": Int64(2**40)}, {"and": 3, "or": 8}, {"or": 8, "and": 3}, {"and": 1.0}, {"and": "a"}, {"foo": 1}, {}, 1, {"and": Decimal128("1")}, {"and": MAX64})]
CASES += [up([{"x": 1}], {"$bit": {"a": v}}) for v in ({"and": 3}, {"or": 8}, {"xor": Int64(1)}, {})]
# $push and $addToSet with modifiers
PUSH = [{"$each": []}, {"$each": [7]}, {"$each": [7, 1]}, {"$each": 1}, {"$each": None}, {"$each": {}}, {"$each": [[7]]}, {"$each": [{"b": 0}]}, {"$each": [7], "x": 1}, {"x": 1, "$each": [7]}, {"$slice": 1}, {"$position": 0}, {"$sort": 1}, {"$each": [7], "$foo": 1}, {"$each": [{"$b": 1}]}, {"$each": [{"b": {"$c": 1}}]}]
PUSH += [{"$each": [7, 2], "$slice": v} for v in (0, 1, -1, 3, 100, -100, 1.0, 1.5, Int64(2), Int64(2**40), Int64(-(2**63)), "a", None, NAN, Decimal128("2"), [], True)]
PUSH += [{"$each": [7, 2], "$position": v} for v in (0, 1, -1, 100, -100, 1.0, 1.5, Int64(2**40), "a", None, NAN)]
PUSH += [{"$each": [7, 2, {"b": 0}], "$sort": v} for v in (1, -1, 0, 2, 1.0, 1.5, "a", None, True, {}, {"b": 1}, {"b": -1}, {"b": 0}, {"b": 1, "c": -1}, {"": 1}, {"b.c": 1}, {"$b": 1}, {"b.": 1}, [], [1], {"b": "a"}, Int64(1), {"b": True})]
PUSH += [{"$each": [7, 0], "$sort": 1, "$slice": 2}, {"$each": [7, 0], "$sort": -1, "$slice": -2}, {"$each": [7, 0], "$position": 0, "$slice": 2}, {"$each": [7, 0], "$position": 0, "$slice": 2, "$sort": 1}, {"$each": [], "$sort": 1}, {"$each": [], "$slice": 0}, {"$slice": 1, "$each": [9]}]
CASES += [up([d], {op: {"a": v}}) for op in ("$push", "$addToSet") for d in ({"a": [3, 1, 2]}, {"a": [{"b": 2, "c": 1}, {"b": 1}, {"b": 2, "c": 3}]}, {}, {"a": 1}) for v in PUSH]
CASES += [up([{"a": [1, 1.0, "a", {"b": 1, "c": 2}, [1], None, NAN, Decimal128("1")]}], {"$addToSet": {"a": v}}) for v in (1, Int64(1), Decimal128("1.0"), "a", "A", {"b": 1, "c": 2}, {"c": 2, "b": 1}, {"b": 1.0, "c": 2}, [1], [1.0], None, NAN, {"$each": [1, 2, 2, 2.0, "b", "b", None]}, {"$each": [NAN, NAN]})]
# $pull
PULLS = [1, 5, {"$gt": 1}, {"$gte": 3, "$lt": 5}, {"$in": [1, 5]}, {"$nin": [1]}, {"$ne": 5}, {"$exists": True}, {"$exists": False}, {"b": 1}, {"b": {"$gt": 1}}, {"b": 2, "c": 3}, {"c": None}, {"$elemMatch": {"b": 1}}, {"$elemMatch": {"$gt": 1}}, {"b": {"$elemMatch": {"$gt": 1}}}, {"$or": [{"b": 1}, {"b": 2}]}, {"$and": [{"b": 1}]}, {"$not": {"$gt": 1}}, {"$foo": 1}, {}, None, Regex("a"), {"$regex": "a"}, {"$type": "int"}, {"$size": 1}, [1], [], {"$eq": 5}, {"$eq": [1]}, {"$in": [None]}, {"$mod": [2, 1]}, {"$all": [1]}, {"$expr": 1}, {"$where": "1"}, {"$comment": 1}, {"b": 1, "$gt": 1}, "a", NAN, {"b": {"c": 1}}, {"b.c": 1}, {"$jsonSchema": {}}, {"$bitsAllSet": 1}, {"0": 1}]
CASES += [up([{"a": a}], {"$pull": {"a": v}}) for a in ([1, 5, 3, 5, "a", None, NAN, [1], [5, 1]], [{"b": 1}, {"b": 2, "c": 3}, {"b": [1, 5]}, {"b": {"c": 1}}, {}, 7, [{"b": 1}]]) for v in PULLS]
CASES += [up([{"a": [1, 5, 3, 5, "a", None, NAN, [1], {"b": 1, "c": 2}]}], {"$pullAll": {"a": v}}) for v in ([1], [5, 1.0], [None], [[1]], [{"b": 1}], [{"b": 1, "c": 2}], [{"c": 2, "b": 1}], [NAN], [Regex("a")], [], [{"$gt": 1}])]
# paths and conflicts
PATHS = ["", ".", "a.", ".a", "a..b", "$a", "a.$b", "a.$", "$", "a.$.b", "a.$[]", "a.$[x]", "a.$[", "a.$[]x", "$[]", "$[].a", "a.$[].$[]", "a.$.$", "_id", "_id.a", "a.-1", "a.01", "a.00", "a.1.2", "a.5", "a.1500001", "a.1600000", "a.99999999999", "a.0.b", "x.0", "x.0.0", "x.a.b", "a.$ref", "a.$id", "a.$db", "$ref", "a.$foo.b"]
CASES += [up([{"a": [1, {"b": 1}]}], {op: {p: v}}) for p in PATHS for op, v in (("$set", 7), ("$unset", 1), ("$inc", 1), ("$push", 1), ("$rename", "z"), ("$pull", 1), ("$setOnInsert", 1), ("$currentDate", True))]
CASES += [up([{"a": 1, "b": {"c": 1}}], {"$rename": {f: t}}) for f in ("a", "b", "b.c", "z", "b.z", "a.b", "_id", "") for t in ("a", "b", "z", "b.c", "b.z", "a.b", "z.y", "_id", "_id.a", "", "a.", "$a", "b.$", "b.$[]", 1, None)]
CASES += [up([{"a": [1, {"b": 1}]}], {"$rename": {f: t}}) for f in ("a", "a.0", "a.1.b", "x") for t in ("z", "a.1.c", "a.0")]
CONF = [{"$set": {"a": 1}, "$inc": {"a": 1}}, {"$set": {"a": 1, "a.b": 1}}, {"$set": {"a.b": 1, "a": 1}}, {"$set": {"a.b": 1}, "$unset": {"a.b.c": 1}}, {"$set": {"a.b": 1}, "$inc": {"a.c": 1}}, {"$rename": {"a": "b"}, "$set": {"b": 1}}, {"$rename": {"a": "b"}, "$set": {"a": 1}}, {"$rename": {"a": "b", "c": "b"}}, {"$rename": {"a": "b", "b": "c"}}, {"$set": {"a.0": 1, "a.00": 2}}, {"$set": {"a.0": 1}, "$push": {"a": 1}}, {"$set": {"a.$[]": 1, "a.0": 2}}, {"$set": {"a.$[]": 1}, "$inc": {"a.$[]": 2}}, {"$set": {}}, {"$set": {}, "$inc": {}}, {"$set": {}, "b": 1}, {"b": 1, "$set": {"a": 1}}, {}, {"b": 1}, {"_id": 5}, {"_id": 0, "b": 1}, {"_id": 0.0, "b": 1}, {"b.c": 1}, {"b": {"$c": 1}}, {"$b": 1}, {"_id": O, "x": 1}, {"$set": {"_id": 0}}, {"$set": {"_id": 1}}, {"$set": {"_id": 0.0}}, {"$inc": {"_id": 0}}, {"$inc": {"_id": 1}}, {"$unset": {"_id": 1}}, {"$set": {"b": 1, "a": 2, "_a": 3, "B": 4, "10": 5, "9": 6}}, {"$set": {"q.b": 1, "q.a": 1, "p": 1}}, {"$push": {"a": 1}, "$set": {"b": 1}}, {"$set": {"a.3": 3, "a.10": 10, "a.2": 2}}, {"$setOnInsert": {"a": 1}}, {"$setOnInsert": {"a": 1}, "$set": {"a": 2}}, [], [{"$set": {"b": 1}}], [{"$foo": 1}], [{"$match": {}}], [{"$set": {"_id": 5}}], [{"$unset": "_id"}], [{"$unset": "a"}], [{"$replaceWith": {"z": 1}}], [{"$project": {"a": 1}}], [1], 1, "a", None]
CASES += [up([d], u, **k) for d in ({"a": [1, 2]}, {"a": {"b": 5}}, {"a": 1, "b": 2, "c": 3}, {"z": {"y": 1}, "a": 5}) for u in CONF for k in ({}, {"multi": True})]
CASES += [up([], u, q, upsert=True) for u in CONF for q in ({}, {"a": 5}, {"_id": 7})]
CASES += [up([], u, q, upsert=True) for u in ({"$set": {"x": 1}}, {"$inc": {"a": 1}}, {"$setOnInsert": {"a": 9, "y": 1}}, {"x": 1}, {"$push": {"a": 1}}, {"$unset": {"a": 1}}, {"$min": {"a": 1}}, [{"$set": {"x": 1}}]) for q in ({"a": 1}, {"a": {"$eq": 1}}, {"a": {"$gt": 1}}, {"a": {"$in": [1]}}, {"a": {"$in": [1, 2]}}, {"a": {"$all": [1]}}, {"a": {"$all": [1, 2]}}, {"a": {"$all": []}}, {"a": [1, 2]}, {"a": {"b": 1}}, {"a.b": 1}, {"a.b": 1, "a.c": 2}, {"a": 1, "a.b": 1}, {"a.0": 1}, {"a": Regex("x")}, {"a": {"$not": {"$eq": 1}}}, {"a": {"$ne": 1}}, {"a": None}, {"$and": [{"a": 1}, {"b": 2}]}, {"$and": [{"a": 1}, {"a": 1}]}, {"$and": [{"a": 1}, {"a": 2}]}, {"$or": [{"a": 1}]}, {"$or": [{"a": 1}, {"b": 1}]}, {"$nor": [{"a": 1}]}, {"_id": 5}, {"_id": {"$gt": 5}}, {"_id": {"a": 1}}, {"_id.a": 1}, {"_id": [1]}, {"_id": Regex("a")}, {"_id": None}, {"_id": {"$in": [4]}}, {"a": {"$elemMatch": {"b": 1}}}, {"a": {"$exists": True}}, {"a": {"$eq": 1, "$gt": 0}}, {"$expr": {"$eq": ["$a", 1]}}, {"a.$": 1}, {"$a": 1}, {"a": {"$size": 1}}, {"b": 1, "a": 2, "_id": 3}, {"a": {"$eq": Regex("x")}}, {"a": {"$in": [Regex("x")]}}, {"$comment": "x", "a": 1}, {"": 1}, {"a..b": 1}, {"a.": 1})]
# positional
ARR = {"a": [1, 5, 3, 5], "d": [{"q": 1, "w": [1, 2]}, {"q": 2, "w": [3, 4]}, {"q": 2, "w": [5]}], "o": {"l": [1, 2, 3]}, "n": [[1, 2], [3, 4]]}
CASES += [up([ARR], u, q) for q in ({"a": 5}, {"a": {"$gt": 1}}, {"d.q": 2}, {"d": {"$elemMatch": {"q": 2, "w": 5}}}, {"d.w": 4}, {"a": 5, "d.q": 2}, {"d.q": 2, "a": 5}, {"o.l": 2}, {"a": {"$size": 4}}, {}, {"a.1": 5}, {"$or": [{"a": 5}, {"a": 3}]}, {"$or": [{"a": 77}, {"d.q": 2}]}, {"n": 3}, {"n": [3, 4]}, {"n.0": 3}, {"a": {"$ne": 77}}, {"a": {"$all": [3, 5]}}) for u in ({"$set": {"a.$": 9}}, {"$set": {"d.$.q": 9}}, {"$inc": {"o.l.$": 5}}, {"$unset": {"a.$": 1}}, {"$push": {"d.$.w": 7}}, {"$set": {"d.$": {}}}, {"$set": {"d.$.w.$": 7}}, {"$rename": {"d.$.q": "z"}}, {"$pull": {"d.$.w": 4}}, {"$set": {"n.$.0": 7}}, {"$set": {"z.$": 1}}, {"$set": {"a.$": 1, "d.$.q": 2}})]
CASES += [up([], {"$set": {"a.$": 1}}, {"a": 1}, upsert=True), up([], {"$set": {"a.$[]": 1}}, {"a": [1, 2]}, upsert=True), up([], {"$set": {"a.$[]": 1}}, {}, upsert=True), up([{"b": 1}], {"$setOnInsert": {"b.$": 1}}, {"b": 1})]
F = [[], [{"x": 5}], [{"x": {"$gt": 1}}], [{"x.q": 2}], [{"x.q": 2, "x.w": 5}], [{"x.q": 2, "y": 1}], [{"$or": [{"x": 1}, {"x": 3}]}], [{"$and": [{"x": {"$gt": 1}}, {"x": {"$lt": 5}}]}], [{"$or": [{"x": 1}, {"y": 3}]}], [{"$nor": [{"x": 1}]}], [{"x": 5}, {"x": 1}], [{"x": 5}, {"y": 1}], [{"x": 5}, {"z": 1}], [{"X": 5}], [{"1x": 5}], [{"x_1": 5}], [{"x-1": 5}], [{"": 5}], [{}], [1], [{"$x": 1}], [{"$expr": 1}], [{"$expr": {"$eq": ["$x", 1]}}], [{"x": {"$foo": 1}}], [{"x": 5, "x.a": 1}], [{"$and": []}], [{"$comment": "x"}], [{"x": {"$exists": True}}], [{"x": {"$elemMatch": {"$gt": 1}}}], [{"x": {"$not": {"$gt": 1}}}], [{"x.": 1}], [{".x": 1}], [{"$jsonSchema": {}}], [{"$alwaysTrue": 1}], 1, {}, None, "a", [None], [[{"x": 5}]]]
CASES += [up([ARR], u, arrayFilters=f) for f in F for u in ({"$set": {"a.$[x]": 9}}, {"$set": {"d.$[x].q": 9}}, {"$set": {"d.$[x].w.$[y]": 9}}, {"$set": {"a": 1}}, {"$set": {"a.$[]": 9}}, {"a": 1}, [{"$set": {"a": 1}}])]
CASES += [up([d], {op: {p: v}}, arrayFilters=[{"x": 5}] if "[x]" in p else []) for d in (ARR, {"a": 1, "d": 1}, {"a": [], "d": []}, {}, {"a": {"b": 1}, "d": {"q": 1}}) for p in ("a.$[]", "a.$[x]", "d.$[].q", "d.$[].w.$[]", "d.$[].w.$[x]", "n.$[].$[]", "a.$[].b", "d.$[]", "o.$[]", "$[]", "$[x]", "d.$[].zz") for op, v in (("$set", 9), ("$inc", 1), ("$unset", 1), ("$push", 1), ("$pull", 5), ("$min", 0), ("$rename", "z"), ("$pop", 1), ("$mul", 2), ("$bit", {"or": 8}), ("$addToSet", 9), ("$setOnInsert", 1), ("$currentDate", True))]
CASES += [up([ARR], {"$set": {"a.$[]": 9, "a.0": 1}}), up([ARR], {"$set": {"a.$[x]": 9, "a.$[y]": 1}}, arrayFilters=[{"x": 5}, {"y": 3}]), up([ARR], {"$set": {"a.$[x]": 9, "a.$[y]": 1}}, arrayFilters=[{"x": 5}, {"y": 5}]), up([ARR], {"$inc": {"d.$[x].q": 1}, "$set": {"d.$[y].z": 1}}, arrayFilters=[{"x.q": 2}, {"y.q": 2}]), up([ARR], {"$set": {"a.$[x]": 9}, "$inc": {"a.$[]": 1}}, arrayFilters=[{"x": 5}])]
def mod(docs, **k):
    def f(db):
        db.c.delete_many({})
        if docs: db.c.insert_many([{"_id": i, **d} for i, d in enumerate(docs)])
        r = db.command({"findAndModify": "c", **k})
        return clean([r.get("value"), r["lastErrorObject"], list(db.c.find().sort("_id", 1))])
    f.__name__ = clean(["fam", docs, k])
    return f
CASES += [mod([ARR, {"a": [5]}], query=q, **k) for q in ({"a": 5}, {"d.q": 2}, {"a": 77}) for k in ({"update": {"$set": {"z": 1}}}, {"update": {"$set": {"z": 1}}, "new": True}, {"update": {"$set": {"z": 1}}, "new": True, "upsert": True}, {"update": {"$set": {"z": 1}}, "upsert": True}, {"remove": True}, {"update": {"$set": {"a.$": 1}}, "new": True, "fields": {"a": 1}}, {"update": {"$set": {"a.$": 9}}, "fields": {"a.$": 1}}, {"update": {"$set": {"z": 1}}, "fields": {"d.$": 1}, "new": True}, {"update": {"$inc": {"z": "a"}}}, {"update": {"$inc": {"a": 1}}}, {"update": {"$set": {"a.$[x]": 1}}, "arrayFilters": [{"x": 5}], "new": True}, {"update": {"$set": {"z": 1}}, "arrayFilters": [{"x": 5}]}, {"update": {"z": 1}, "new": True}, {"update": {"_id": 9}, "new": True}, {"update": [{"$set": {"z": 1}}], "new": True}, {"remove": True, "fields": {"a": {"$slice": 1}}}, {"remove": True, "new": True}, {"remove": True, "upsert": True}, {}, {"remove": True, "update": {}}, {"update": {"$set": {"z": 1}}, "sort": {"_id": -1}}, {"update": {}, "new": True}, {"update": {"$foo": 1}}, {"update": {"$set": {"z": 1}}, "fields": {"a": 1, "d": 0}})]

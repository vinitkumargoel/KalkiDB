"""What breaks when an application moves to a database that speaks MongoDB's protocol: differences that other such databases
document or that their users report, wrong answers that MongoDB itself once gave, and what real applications send."""
import datetime, struct, threading, time
import bson
from bson import Binary, DBRef, Decimal128, Int64, ObjectId, Regex, SON
from lib import Ref
from wire import Wire

AREA = "Moving an application"
REPORTED, FIXED, SENT = "Differences reported for other databases", "Wrong answers once given by MongoDB", "What applications and libraries send"
FEATURES = {AREA: [REPORTED, FIXED, SENT]}
CASES = []
NAN = float("nan")
def day(n): return datetime.datetime(2026, 1, 1) + datetime.timedelta(days=n)
def case(feature, name, setup, *steps, **more): CASES.append({"area": AREA, "feature": feature, "name": name, "setup": setup, "steps": list(steps), **more})
def find(q=None, **more): return {"find": "c", "filter": q or {}, **more}
def agg(*stages, **more): return {"aggregate": "c", "pipeline": list(stages), "cursor": {}, **more}
def index(key, **more): return {"key": key, "name": "_".join(f"{k}_{v}" for k, v in key.items()), **more}
def make(*indexes): return {"createIndexes": "c", "indexes": list(indexes)}
def group(steps, text, **more): return [{"run": s, "same": text, **more} for s in steps]

def hinted(feature, name, docs, indexes, queries, sort=None, setup=None, unhinted=(), **more):
    """Every query must give the same documents by a scan, by each index and by the plan of our choice, also when asked again."""
    steps = [make(*indexes, *unhinted)] if indexes else []   # `unhinted` are built, but a query that they do not fit would be refused with them as a hint
    for n, q in enumerate(queries):
        plans = [{"hint": {"$natural": 1}}, {}, {}, *({"hint": i["name"]} for i in indexes if not {"sparse", "partialFilterExpression"} & set(i))]
        steps += group([find(q, sort=sort or {"_id": 1}, **p) for p in plans], f"query {n}")
    case(feature, name, setup or {"c": docs}, *steps, **more)

# --- Amazon DocumentDB, Azure Cosmos DB, Firestore and FerretDB: their lists of differences, and reports of their users

hinted(REPORTED, "compound index over two arrays is refused, one array is not", [{"_id": 1, "a": [1, 2], "b": 1}, {"_id": 2, "a": 1, "b": [3, 4]}], [index({"a": 1, "b": 1})], [{"a": 1, "b": 3}, {"a": 2}, {"b": 4}, {"a": {"$gt": 1}, "b": {"$lt": 2}}])
case(REPORTED, "an insert that would make two arrays parallel is refused", {"c": {"docs": [{"_id": 1, "a": [1], "b": 1}], "indexes": [index({"a": 1, "b": 1})]}},
     {"insert": "c", "documents": [{"_id": 2, "a": [1], "b": [2]}]}, {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"b": [1]}}}]}, find(), fails=True)
case(REPORTED, "NUL characters in strings are kept, in field names refused", {"c": {"docs": [{"_id": "a\0b", "v": "x\0y"}, {"_id": "a", "v": "x"}, {"_id": "a\0", "v": "x\0"}], "indexes": [index({"v": 1}, unique=True)]}},
     find(sort={"v": 1}), find({"v": "x\0y"}), find({"v": {"$gt": "x"}}, sort={"v": 1}), find({"v": {"$regex": "x"}}, sort={"_id": 1}), {"distinct": "c", "key": "v"}, agg({"$project": {"n": {"$strLenCP": "$v"}, "u": {"$toUpper": "$v"}}}, {"$sort": {"_id": 1}}))
case(REPORTED, "sparse unique index over an array: missing, null and empty", {"c": {"docs": [], "indexes": [index({"a": 1}, unique=True, sparse=True)]}},
     {"insert": "c", "documents": [{"_id": 1}, {"_id": 2}, {"_id": 3, "a": []}, {"_id": 4, "a": None}, {"_id": 5, "a": [1, 1]}, {"_id": 6, "a": [2, 3]}]},
     *({"insert": "c", "documents": [d]} for d in ({"_id": 7, "a": None}, {"_id": 8, "a": []}, {"_id": 9, "a": [3, 4]}, {"_id": 10, "a": 1.0})), *group([find({"a": None}, sort={"_id": 1}), find({"a": None}, sort={"_id": 1}, hint={"$natural": 1})], "null"), fails=True)
hinted(REPORTED, "$elemMatch inside $all", [{"_id": 1, "a": [{"x": 1, "y": 2}, {"x": 3, "y": 4}]}, {"_id": 2, "a": [{"x": 1, "y": 4}, {"x": 3, "y": 2}]}, {"_id": 3, "a": {"x": 1, "y": 2}}, {"_id": 4}], [index({"a.x": 1}), index({"a.x": 1, "a.y": 1}), index({"a": 1})],
       [{"a": {"$all": [{"$elemMatch": {"x": 1, "y": 2}}, {"$elemMatch": {"x": 3}}]}}, {"a": {"$all": [{"$elemMatch": {"x": {"$lt": 2}, "y": {"$gt": 3}}}]}}, {"a": {"$all": [{"$elemMatch": {"y": 9}}]}}])
case(REPORTED, "an operator beside a plain value in $all is refused", {"c": [{"_id": 1, "a": [1]}]}, find({"a": {"$all": [1, {"$elemMatch": {"$gt": 0}}]}}), find({"a": {"$all": [{"$gt": 0}]}}), find({"a": {"$all": 1}}), fails=True)
case(REPORTED, "names that start with $ below a field, in $in, $nin and $all", {"c": [{"_id": 1, "a": {"b": 1}}]}, *(find({"a": {o: [v]}}) for o in ("$in", "$nin", "$all") for v in ({"$b": 1}, {"b": {"$c": 1}}, {"b": 1})), fails="maybe")
case(REPORTED, "names that start with $ or hold a dot are stored", {"c": []}, {"insert": "c", "documents": [{"_id": 1, "a": {"$b": 1, "c.d": 2}}, {"_id": 2, "$x": 1}, {"_id": 3, "x.y": 1}]}, find(), find({"a.$b": 1}), find({"x.y": 1}),
     agg({"$project": {"v": {"$getField": "x.y"}, "w": {"$getField": {"field": {"$literal": "$b"}, "input": "$a"}}}}), {"update": "c", "updates": [{"q": {"_id": 1}, "u": [{"$replaceWith": {"$setField": {"field": "c.d", "input": "$$ROOT", "value": 5}}}]}]}, find({"_id": 1}), fails="maybe")
case(REPORTED, "empty names in a path", {"c": [{"_id": 1, "": {"": 1}}, {"_id": 2, "a": {"": 2}}, {"_id": 3, "": 3}]}, *(find(q, sort={"_id": 1}) for q in ({"": 3}, {".": 1}, {"a.": 2}, {"a": {"": 2}}, {"": {"$exists": False}})), {"distinct": "c", "key": "a."}, fails="maybe")
case(REPORTED, "$natural backwards, alone and with a limit", {"c": [{"_id": i, "a": -i} for i in range(12)]}, *(find(sort={"$natural": -1}, **m) for m in ({}, {"limit": 3}, {"skip": 2, "limit": 3}, {"batchSize": 20})), find({"a": {"$lt": -3}}, hint={"$natural": -1}), find({"_id": {"$gt": 3}}, sort={"$natural": 1}, limit=2))
case(REPORTED, "projection of a nested field: spelled with dots and as a document", {"c": [{"_id": 1, "a": {"b": 1, "c": {"d": 2, "e": 3}}, "l": [{"b": 1, "c": 2}, 5, [{"b": 3, "c": 4}]], "z": 1}]},
     *(find(projection=p) for p in ({"a.b": 1}, {"a": {"b": 1}}, {"a.c.d": 0}, {"a": {"c": {"d": 0}}}, {"l.b": 1}, {"l": {"b": 1}}, {"l.b": 0}, {"z": 1, "a": {"c": {"e": 1}}}, {"a.c": 1, "a.b": 1}, {"_id": 0, "a.b": 1, "l.c": 1}, {"a": {"b": 1, "x": "$z"}}, {"l": {"$slice": 1}}, {"l": {"$slice": [1, 1]}, "z": 1})))
hinted(REPORTED, "regular expressions with a hint and with options", [{"_id": i, "s": s} for i, s in enumerate(["Alpha", "alpha", "ALPHA beta", "alphabet", "al", "", None, 5, ["alpha", "x"], Regex("^alp"), "a\nlpha", "ålpha", "al.pha"])], [index({"s": 1})],
       [{"s": Regex(p, f)} for p, f in (("^alpha", 0), ("^alpha", "i"), ("^al\\.", 0), ("^lpha", "m"), ("^alp", 0), ("^(alpha|al)$", 0), ("^al pha", "x"), ("a.l", "s"), ("^", 0), ("$", 0), ("^\\Qal.\\E", 0), ("^al*", 0), ("^al?", 0), ("^å", 0))] + [{"s": {"$not": Regex("^alp")}}, {"s": {"$in": [Regex("^ALP"), "al"]}}, {"s": {"$nin": [Regex("^al")]}}])
P = [{"_id": i, "k": i % 3, "l": [i, i + 1], "d": day(i)} for i in range(6)]
case(REPORTED, "$lookup with both a field pair and a pipeline, nested, and on arrays", {"c": P, "o": [{"_id": i, "k": i % 4, "p": i, "t": ["a", "b"][:i % 3]} for i in range(9)]},
     agg({"$lookup": {"from": "o", "localField": "k", "foreignField": "k", "let": {"i": "$_id"}, "pipeline": [{"$match": {"$expr": {"$gt": ["$p", "$$i"]}}}, {"$sort": {"p": 1}}], "as": "j"}}, {"$sort": {"_id": 1}}),
     agg({"$lookup": {"from": "o", "let": {"k": "$k"}, "pipeline": [{"$match": {"$expr": {"$eq": ["$k", "$$k"]}}}, {"$lookup": {"from": "c", "let": {"q": "$p"}, "pipeline": [{"$match": {"$expr": {"$and": [{"$in": ["$$q", "$l"]}, {"$eq": ["$k", "$$k"]}]}}}, {"$sort": {"_id": 1}}], "as": "back"}}, {"$sort": {"_id": 1}}], "as": "j"}}, {"$sort": {"_id": 1}}),
     agg({"$lookup": {"from": "o", "localField": "l", "foreignField": "p", "as": "j"}}, {"$unwind": {"path": "$j", "preserveNullAndEmptyArrays": True}}, {"$sort": {"_id": 1, "j.p": 1}}),
     agg({"$lookup": {"from": "nothing", "localField": "k", "foreignField": "k", "as": "j"}}, {"$match": {"j": []}}, {"$count": "n"}),
     agg({"$lookup": {"from": "o", "localField": "none", "foreignField": "none", "as": "j"}}, {"$project": {"n": {"$size": "$j"}}}, {"$sort": {"_id": 1}}))
case(REPORTED, "strength 1 and 2 collations on find, sort, distinct, count, update and an index", {"c": {"docs": [{"_id": i, "n": n} for i, n in enumerate(["alice", "Alice", "ALICE", "àlice", "Bob", "bob", "zoë", "Zoe"])], "indexes": [{"key": {"n": 1}, "name": "ci", "collation": {"locale": "en", "strength": 2}}]}},
     *({"run": s, "unordered": True} for k in (1, 2, 3) for s in (find({"n": "ALICE"}, collation={"locale": "en", "strength": k}, sort={"_id": 1}), find({"n": {"$gte": "bob"}}, collation={"locale": "en", "strength": k}, sort={"n": 1, "_id": 1}), {"count": "c", "query": {"n": {"$in": ["zoe", "BOB"]}}, "collation": {"locale": "en", "strength": k}})),
     {"update": "c", "updates": [{"q": {"n": "BOB"}, "u": {"$inc": {"v": 1}}, "multi": True, "collation": {"locale": "en", "strength": 2}}]}, {"findAndModify": "c", "query": {"n": "ZOE"}, "sort": {"_id": 1}, "remove": True, "collation": {"locale": "en", "strength": 1}},
     agg({"$group": {"_id": "$n", "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}, {"$project": {"n": 1, "_id": 0}}, collation={"locale": "en", "strength": 1}))
LONG = "a_very_long_field_name_that_an_orm_puts_together"
case(REPORTED, "index names far beyond 127 bytes", {"c": [{"_id": 1}]}, make({"key": {LONG + str(i): 1 for i in range(8)}, "name": "_".join(f"{LONG}{i}_1" for i in range(8))}), {"listIndexes": "c", "cursor": {}}, {"dropIndexes": "c", "index": "_".join(f"{LONG}{i}_1" for i in range(8))})
deep = {"v": 1}
for _ in range(90): deep = {"d": deep}
case(REPORTED, "ninety levels of nesting are stored, found and changed", {"c": []}, {"insert": "c", "documents": [{"_id": 1, **deep}]}, find({"d." * 90 + "v": 1}), {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$inc": {"d." * 90 + "v": 1}}}]}, find({"d." * 90 + "v": 2}, projection={"_id": 1}))
case(REPORTED, "NaN, infinities, negative zero and decimals keep their value", {"c": {"docs": [{"_id": i, "v": v} for i, v in enumerate([NAN, float("inf"), float("-inf"), -0.0, 0, Decimal128("NaN"), Decimal128("Infinity"), Decimal128("-0"), Decimal128("1.10"), 1.1, Int64(2 ** 53 + 1), float(2 ** 53), Decimal128("9007199254740993")])], "indexes": [index({"v": 1})]}},
     find(sort={"v": 1, "_id": 1}), *(find({"v": v}, sort={"_id": 1}) for v in (NAN, 0, Decimal128("NaN"), float("inf"), 1.1, Decimal128("1.1"), 2 ** 53 + 1)), find({"v": {"$lt": 0}}), find({"v": {"$gte": NAN}}, sort={"_id": 1}), agg({"$group": {"_id": "$v", "n": {"$sum": 1}}}, {"$sort": {"n": -1, "_id": 1}}, {"$project": {"n": 1}}),
     agg({"$match": {"_id": {"$gte": 7}}}, {"$project": {"c": {"$ceil": "$v"}, "s": {"$sqrt": {"$abs": "$v"}}, "r": {"$round": ["$v", 1]}, "p": {"$pow": ["$v", 2]}, "m": {"$mod": ["$v", 2]}, "t": {"$toString": "$v"}}}, {"$sort": {"_id": 1}}))
case(REPORTED, "dates before 1970, before year 1 and after 9999", {"c": [{"_id": 1, "d": datetime.datetime(1, 1, 1)}, {"_id": 2, "d": datetime.datetime(1969, 12, 31, 23, 59, 59, 999000)}, {"_id": 3, "d": datetime.datetime(9999, 12, 31)}]},
     agg({"$project": {"y": {"$year": "$d"}, "s": {"$dateToString": {"date": "$d"}}, "l": {"$toLong": "$d"}, "t": {"$dateTrunc": {"date": "$d", "unit": "quarter"}}, "a": {"$dateToParts": {"date": "$d", "iso8601": True}}}}, {"$sort": {"_id": 1}}), find({"d": {"$lt": datetime.datetime(1970, 1, 1)}}, sort={"d": 1}))
case(REPORTED, "$out and $merge replace, merge, keep and fail", {"c": [{"_id": i, "k": i % 2, "v": i} for i in range(4)], "t": {"docs": [{"_id": 1, "old": 1}, {"_id": 9, "old": 9}], "indexes": [index({"v": 1})]}},
     agg({"$merge": {"into": "t", "whenMatched": "keepExisting", "whenNotMatched": "discard"}}), agg({"$merge": {"into": "t", "whenMatched": [{"$set": {"n": {"$add": ["$$new.v", 1]}}}]}}), {"find": "t", "sort": {"_id": 1}}, agg({"$merge": {"into": "t", "whenMatched": "fail"}}), agg({"$out": "t"}), {"find": "t", "sort": {"_id": 1}}, {"listIndexes": "t", "cursor": {}}, fails=True)
case(REPORTED, "a view with a pipeline is read like a collection", {"c": P}, {"create": "v", "viewOn": "c", "pipeline": [{"$match": {"k": {"$lt": 2}}}, {"$set": {"w": {"$multiply": ["$_id", 2]}}}]}, {"find": "v", "filter": {"w": {"$gt": 2}}, "sort": {"_id": -1}, "projection": {"w": 1}}, {"count": "v"}, {"count": "v", "query": {}, "limit": 2, "skip": 1}, {"count": "v", "limit": 0}, {"run": {"distinct": "v", "key": "k"}, "sets": ["values"]},
     {"aggregate": "v", "pipeline": [{"$group": {"_id": None, "s": {"$sum": "$w"}}}], "cursor": {}}, {"insert": "v", "documents": [{"_id": 99}]}, fails=True)
case(REPORTED, "wildcard index answers any field", {"c": {"docs": [{"_id": 1, "a": {"b": 1}}, {"_id": 2, "a": {"b": [1, {"c": 2}]}}, {"_id": 3, "x": None}, {"_id": 4, "a": {}}], "indexes": [{"key": {"$**": 1}, "name": "w"}]}}, *(s for n, q in enumerate([{"a.b": 1}, {"a.b.c": 2}, {"a.b": {"$gt": 0}}, {"x": None}, {"a": {}}, {"x": {"$exists": True}}, {"a.b": {"$in": [1, 5]}}]) for s in group([find(q, sort={"_id": 1}), find(q, sort={"_id": 1}, hint={"$natural": 1})], str(n))))
case(REPORTED, "min, max, returnKey and showRecordId", {"c": {"docs": [{"_id": i, "a": i % 4, "b": i} for i in range(10)], "indexes": [index({"a": 1, "b": 1})]}}, *(find(hint="a_1_b_1", **m) for m in ({"min": {"a": 1, "b": 4}, "max": {"a": 3, "b": 0}}, {"min": {"a": 2, "b": 0}}, {"max": {"a": 1, "b": 6}}, {"returnKey": True}, {"min": {"a": 1, "b": 4}, "sort": {"a": -1, "b": -1}})), find(sort={"_id": 1}, showRecordId=True, limit=3), find(min={"a": 1}), fails=True)
case(REPORTED, "let in find, update, delete, findAndModify and aggregate", {"c": P}, find({"$expr": {"$eq": ["$k", "$$k"]}}, let={"k": 1}, sort={"_id": 1}), {"update": "c", "updates": [{"q": {"$expr": {"$eq": ["$_id", "$$i"]}}, "u": [{"$set": {"n": "$$v"}}]}], "let": {"i": 2, "v": "x"}}, {"findAndModify": "c", "query": {"$expr": {"$eq": ["$_id", "$$i"]}}, "update": [{"$set": {"n": "$$i"}}], "new": True, "let": {"i": 3}},
     {"delete": "c", "deletes": [{"q": {"$expr": {"$gt": ["$_id", "$$i"]}}, "limit": 0}], "let": {"i": 3}}, agg({"$project": {"o": {"$add": ["$_id", "$$i"]}}}, {"$sort": {"_id": 1}}, let={"i": 100}))
case(REPORTED, "positional updates: $, $[], $[name] and nested arrays", {"c": [{"_id": 1, "l": [{"k": 1, "v": [1, 2]}, {"k": 2, "v": [3, 4]}, {"k": 2, "v": []}]}]},
     *({"update": "c", "updates": [{"q": q, "u": u, **({"arrayFilters": f} if f else {})}]} for q, u, f in (({"l.k": 2}, {"$set": {"l.$.hit": True}}, 0), ({}, {"$inc": {"l.$[].k": 10}}, 0), ({}, {"$push": {"l.$[e].v": 9}}, [{"e.k": {"$gte": 12}}]), ({}, {"$inc": {"l.$[].v.$[n]": 100}}, [{"n": {"$gt": 2}}]), ({"l": {"$elemMatch": {"k": 12, "v": 109}}}, {"$unset": {"l.$": 1}}, 0))), find())
case(REPORTED, "a retried write is done once and answered again", {"c": [{"_id": 1, "n": 0}]}, *(s for t, w in ((1, {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$inc": {"n": 1}}}]}), (2, {"insert": "c", "documents": [{"_id": 2}, {"_id": 3}]}), (3, {"findAndModify": "c", "query": {"_id": 1}, "update": {"$inc": {"n": 1}}, "new": True}), (4, {"delete": "c", "deletes": [{"q": {"n": 2}, "limit": 1}]}))
     for s in [{**w, "lsid": {"id": Binary(b"retry-one-write!", 4)}, "txnNumber": Int64(t)}] * 2), find(sort={"_id": 1}), on="replset", ignore=["retriedStmtIds"])
case(REPORTED, "bulk writes: ordered stops, unordered goes on, and upserts are listed", {"c": [{"_id": 1}]}, *({"insert": "c", "documents": [{"_id": b}, {"_id": 1}, {"_id": b + 1}], "ordered": o} for b, o in ((10, True), (20, False))),
     {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"a": 1}}}, {"q": {"_id": 50}, "u": {"$set": {"a": 1}}, "upsert": True}, {"q": {}, "u": {"$bad": 1}}, {"q": {"_id": 51}, "u": {"a": 2}, "upsert": True}], "ordered": False}, find(sort={"_id": 1}), fails=True)
case(REPORTED, "tailing a capped collection", {"c": {"options": {"capped": True, "size": 4096, "max": 3}, "docs": [{"_id": i} for i in range(5)]}}, {"run": find(tailable=True, awaitData=True, batchSize=2), "as": "t"}, {"getMore": Ref("t.cursor.id"), "collection": "c"}, {"insert": "c", "documents": [{"_id": 7}]}, {"getMore": Ref("t.cursor.id"), "collection": "c", "maxTimeMS": 500}, find())
case(REPORTED, "change streams with updateLookup, images, a filter and resuming", {"c": {"options": {"changeStreamPreAndPostImages": {"enabled": True}}, "docs": [{"_id": 1, "a": 1, "l": [1, 2, 3]}]}},
     {"run": agg({"$changeStream": {"fullDocument": "updateLookup", "fullDocumentBeforeChange": "whenAvailable"}}, {"$match": {"operationType": {"$ne": "delete"}}}), "as": "s", "ignore": ["cursor.postBatchResumeToken"]},
     {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"a": 2}, "$push": {"l": 4}, "$unset": {"q": 1}}}]}, {"insert": "c", "documents": [{"_id": 2}]}, {"delete": "c", "deletes": [{"q": {"_id": 2}, "limit": 1}]}, {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"z": 1}}]},
     {"run": {"getMore": Ref("s.cursor.id"), "collection": "c", "maxTimeMS": 3000}, "as": "m", "all": False, "ignore": ["cursor.postBatchResumeToken", "cursor.nextBatch.*._id", "cursor.nextBatch.*.wallTime", "cursor.nextBatch.*.clusterTime"]}, on="replset")

# --- Found by MongoDB's own users and fixed since; numbers are the reports in MongoDB's tracker

T1 = [{"_id": 1, "a": None}, {"_id": 2}, {"_id": 3, "a": 5}, {"_id": 4, "a": Int64(5)}, {"_id": 5, "a": [None]}]
case(FIXED, "SERVER-112772 $expr behind $group is not moved before it", {"c": T1}, *(agg({"$group": {"_id": "$a", "n": {"$sum": 1}}}, {"$match": {"$expr": e}}, {"$sort": {"n": 1, "_id": 1}}, {"$project": {"n": 1}}) for e in ({"$eq": ["$_id", None]}, {"$eq": [{"$type": "$_id"}, "int"]}, {"$ne": ["$_id", None]}, {"$lte": ["$_id", 5]})))
case(FIXED, "SERVER-106023 $or over partial indexes does not reuse a plan for other values", {"c": [{"_id": 1, "a": 0, "b": 0, "m": 0}, *({"_id": i, "a": "x", "b": i, "m": 1} for i in range(2, 9))]},
     make(*({**index(k), "partialFilterExpression": {"$or": [{"a": {"$lt": ""}}, {"$and": [{"_id": {"$eq": 0}}, {"a": {"$eq": 0}}]}]}} for k in ({"a": 1}, {"a": 1, "m": 1}, {"b": 1, "a": 1}))),
     *(s for i, z in ((0, 1), (1, 0), (0, 0), (1, "x")) for s in group([agg({"$match": {"$or": [{"a": z, "m": 0}, {"_id": i, "a": z}, {"b": 0, "a": {"$gte": z}}]}}, {"$sort": {"b": 1}}, **h) for h in ({}, {}, {"hint": {"$natural": 1}})], f"{i} {z}")))
EN = {"locale": "en"}
hinted(FIXED, "SERVER-92806 and SERVER-51120 a collated index is used for numbers only, also in $elemMatch and merged sorts", [{"_id": 47, "o": {"a": ["lowercase"]}}, {"_id": 78, "o": {"a": ["lowercase"]}}, {"_id": 79, "o": {"a": [5, "Z"]}}], [index({"o.a": 1}, collation=EN), index({"o.a": 1, "x": 1}, collation=EN)],
       [{"o.a": {"$elemMatch": {"$gte": v}}} for v in ("UPPERCASE", Int64(4), "UPPERCASE", {"q": 1})] + [{"o.a": {"$in": ["Z", 5]}}, {"$or": [{"o.a": "Z"}, {"o.a": 5}]}])
hinted(FIXED, "SERVER-101260 $elemMatch on a dotted field compared to null", [{"_id": i, "b": b} for i, b in enumerate([[[[]]], [[]], [], [1], [{"x": 1}], [{"x": {"y": None}}], [{"x": []}], [{"x": [{}]}], [{"x": [{"y": 1}]}], None])], [index({"b.x.y": 1})], [{"b": {"$elemMatch": {"x.y": v}}} for v in (None, {"$ne": None}, {"$exists": False}, {"$in": [None, 1]})] + [{"b.x.y": None}, {"b.x.y": {"$exists": False}}])
case(FIXED, "SERVER-100299 $skip and $limit behind a filter that is always true", {"c": [{"_id": i, "m": i} for i in range(1, 5)]}, *(agg({"$match": m}, {"$sort": {"m": 1}}, {"$skip": 1}, {"$limit": 1}, *more) for m in ({"$nor": [{"t": {"$in": []}}]}, {}, {"$expr": True}) for more in ([], [{"$limit": 3}], [{"$skip": 1}])))
case(FIXED, "SERVER-92146 and SERVER-110803 $top, $bottom and their N forms with the same or another order", {"c": {"docs": [{"_id": i, "a": a, **({"b": b} if b else {})} for i, (a, b) in enumerate([(None, 0), (1, 3), (1, 5), (1, 4), (2, 7), (2, 1)])], "indexes": [index({"a": 1, "b": 1})]}},
     *(agg(*pre, {"$group": {"_id": "$a", **{f"{o[1:]}{n}": {o: {"sortBy": s, "output": "$b", **({"n": 1} if o[-1] == "N" else {})}} for o in ("$top", "$bottom", "$topN", "$bottomN") for n, s in enumerate(({"a": -1, "b": -1}, {"b": 1}))}}}, {"$sort": {"_id": 1}}) for pre in ([], [{"$sort": {"a": 1, "b": 1}}], [{"$sort": {"a": 1, "b": -1}}])))
hinted(FIXED, "SERVER-78260 $ne in $elemMatch beside $or", [{"_id": 0, "arr": [{"a": 1}, {"a": 2}], "c": 4, "d": 5, "a": 1}, *({"_id": i, "arr": [{"a": 99}], "c": 99, "d": 99} for i in range(1, 60))], [index({"arr.a": 1, "c": 1, "d": 1})],
       [{"arr": {"$elemMatch": {"a": {"$ne": 1}}}, "$or": [{"c": 4, "d": 5}, {"c": 6, "d": 7}]}, {"arr": {"$not": {"$elemMatch": {"a": 1}}}, "$or": [{"c": 4}, {"c": 99, "_id": 7}]}])
hinted(FIXED, "SERVER-107527 $exists and an index in the order of another field", [{"_id": 1, "a": 11, "b": 2}, {"_id": 2, "a": 11, "b": None}, {"_id": 3, "a": 11}, {"_id": 4, "a": 9}], [index({"a": 1, "b": 1}), index({"a": 1, "b": -1})], [{"b": {"$exists": x}} for x in (True, False)] + [{"b": None}, {"b": {"$ne": None}}, {"a": 11, "b": {"$exists": True, "$eq": None}}], sort={"a": 1, "_id": 1})
hinted(FIXED, "SERVER-121822 ranges on _id of a clustered collection", None, [], [{"_id": q} for q in ({"$lt": 5}, {"$lt": 5.5}, {"$lte": 5}, {"$gt": "a"}, {"$lt": "b"}, {"$lt": [1]}, {"$gte": None}, {"$gt": 3, "$lt": 5}, {"$in": [1, "a", 9]}, {"$not": {"$lt": 5}}, {"$lt": day(3)})],
       setup={"c": {"options": {"clusteredIndex": {"key": {"_id": 1}, "unique": True}}, "docs": [{"_id": v} for v in (1, 3, 5, 5.5, 8, "a", "b", day(1), day(5), {"x": 1}, True, None)]}})
case(FIXED, "SERVER-110423 and SERVER-111486 $group beside a sparse index still counts what lacks the field", {"c": {"docs": T1 + [{"_id": 9, "a": 1, "b": 2}], "indexes": [index({"a": 1}, sparse=True), index({"a": 1, "b": 1}, sparse=True), index({"a": -1})]}},
     *(agg(*pre, {"$group": {"_id": "$a", **acc}}, {"$sort": {"_id": 1}}) for pre in ([], [{"$sort": {"a": 1}}]) for acc in ({}, {"f": {"$sum": 1}})), {"distinct": "c", "key": "a"})
case(FIXED, "SERVER-113319 a filter behind a renamed field", {"c": [{"_id": i, "a": {"b": i % 3, "c": [{"d": i}]}, "x": i} for i in range(6)]}, *(agg(p, {"$match": m}, {"$sort": {"_id": 1}}) for p, m in (({"$project": {"y": "$a"}}, {"$expr": {"$eq": ["$y.b", 1]}}), ({"$project": {"y": "$a"}}, {"y.c.d": {"$gt": 3}}), ({"$project": {"y": "$a.c"}}, {"y.d": 2}), ({"$set": {"x": "$a.b", "a": "$x"}}, {"x": 1, "a": {"$gt": 2}}),
     ({"$project": {"y": {"z": "$a.b"}}}, {"y.z": 2}), ({"$replaceWith": {"_id": "$_id", "q": "$a"}}, {"q.b": 0}))))
hinted(FIXED, "SERVER-131802, SERVER-108945 and SERVER-121207 a condition or its opposite, and empty paths in $elemMatch", [{"_id": 1, "a": 1, "l": [{"": 1}, 2]}, {"_id": 2, "a": 2, "l": [{"": 3}]}, {"_id": 3, "a": None, "l": []}, {"_id": 4}], [index({"a": 1}), index({"l": 1})],
       [{"$or": [{"a": 1}, {"a": {"$ne": 1}}]}, {"$or": [{"a": 1}, {"a": {"$ne": 1}}, {"l": 2}]}, {"$or": [{"a": {"$gt": 1}}, {"a": {"$not": {"$gt": 1}}, "l": 2}]}, {"l": {"$elemMatch": {"": 1}}}, {"$or": [{"l": {"$elemMatch": {"": {"$gt": 2}}}}, {"a": 1}], "_id": {"$gt": 0}}, {"$nor": [{"a": 1}, {"a": {"$ne": 1}}]}, {"$and": [{"$or": [{"a": 1}, {"a": 2}]}, {"$or": [{"a": 1}, {"a": {"$ne": 2}}]}]}])
case(FIXED, "SERVER-137006 $merge treats documents as documents", {"c": [{"_id": 1, "k": {"$gt": 0}, "v": "new"}, {"_id": 2, "k": 5, "v": "two"}], "t": {"docs": [{"_id": 7, "k": 5}, {"_id": 8, "k": 6}], "indexes": [index({"k": 1}, unique=True)]}}, agg({"$merge": {"into": "t", "on": "k"}}), {"find": "t", "sort": {"_id": 1}}, fails="maybe", ignore=["cursor.firstBatch.*._id"])
case(FIXED, "SERVER-102693 a filter with _id twice", {"c": [{"_id": i, "a": i} for i in range(5)]}, *(find(q, sort={"_id": 1}) for q in ({"$and": [{"_id": 1}, {"_id": 2}]}, {"$and": [{"_id": {"$gt": 1}}, {"_id": 3}]}, {"_id": 1, "$or": [{"_id": 1}, {"_id": 2}]}, {"_id": {"$in": [1, 2]}, "$and": [{"_id": {"$ne": 1}}]}, {"$and": [{"_id": 2}, {"_id": 2.0}]})), {"delete": "c", "deletes": [{"q": {"$and": [{"_id": 1}, {"_id": 2}]}, "limit": 0}]}, find(sort={"_id": 1}))
case(FIXED, "SERVER-99349 $fill and $densify with equal and missing sort values", {"c": [{"_id": 1, "t": 1, "v": 1}, {"_id": 2, "t": 3}, {"_id": 3, "t": 7, "v": 7}, {"_id": 4, "t": 9}]}, agg({"$fill": {"sortBy": {"t": 1}, "output": {"v": {"method": "linear"}}}}, {"$sort": {"_id": 1}}), agg({"$fill": {"sortBy": {"t": 1}, "output": {"v": {"method": "locf"}}}}, {"$sort": {"_id": 1}}), agg({"$densify": {"field": "t", "range": {"step": 2, "bounds": "full"}}}, {"$project": {"_id": 0}}))
case(FIXED, "SERVER-126021 a field name twice in one document", {"c": []}, {"insert": "c", "documents": [{"_id": 1, "a": 1}]}, agg({"$project": SON([("a", 1), ("b", "$a"), ("c", {"$literal": {"x": 1}})])}), {"aggregate": 1, "pipeline": [{"$documents": [{"a": 1}]}, {"$set": {"a": {"$arrayToObject": [[["k", 1], ["k", 2]]]}}}], "cursor": {}})
hinted(FIXED, "SERVER-125555 and SERVER-83322 $not in $elemMatch, and a compound wildcard index with a field outside it", [{"_id": i, "a": [i, i + 3], "b": {"c": i % 3}, "z": i % 2} for i in range(12)], [index({"a": 1})], [{"a": {"$elemMatch": {"$not": {"$gte": 4}}}}, {"a": {"$elemMatch": {"$not": {"$in": [1, 2]}, "$lt": 5}}}, {"z": 1, "b.c": 2, "q": None}, {"z": 0, "b.c": {"$gt": 0}, "a": 5}], unhinted=[{"key": {"z": 1, "b.$**": 1}, "name": "cw"}])
case(FIXED, "SERVER-128253 many $in values and a sort that explodes them", {"c": {"docs": [{"_id": i, "a": i % 7, "b": i % 5, "s": -i} for i in range(80)], "indexes": [index({"a": 1, "b": 1, "s": 1})]}}, *(s for n, l in enumerate((3, 40)) for s in group([find({"a": {"$in": list(range(l))}, "b": {"$in": list(range(l))}}, sort={"s": 1}, limit=9, **h) for h in ({}, {"hint": {"$natural": 1}})], str(n))))

# --- What Mongoose, Beanie, MongoEngine, Laravel, Meteor, Rocket.Chat and others send

R, OID = DBRef("o", 1), ObjectId("65f000000000000000000001")
case(SENT, "DBRef fields in filters, sorts, indexes and pipelines", {"c": [{"_id": 1, "r": R, "l": [R, DBRef("o", 2)]}, {"_id": 2, "r": DBRef("o", 2, "other"), "l": []}], "o": [{"_id": 1, "v": "one"}, {"_id": 2, "v": "two"}]}, make(index({"r.$id": 1}), index({"l.$id": 1})),
     find({"r.$id": 1}), find({"r": R}), find({"l.$id": {"$in": [2]}}), find({"l": {"$elemMatch": {"$ref": "o", "$id": 1}}}), find(sort={"r.$id": -1}, projection={"r.$id": 1}), {"distinct": "c", "key": "r.$id"}, {"count": "c", "query": {"r.$ref": "o", "r.$db": {"$exists": True}}},
     agg({"$lookup": {"from": "o", "localField": "r.$id", "foreignField": "_id", "as": "r"}}, {"$unwind": "$r"}, {"$sort": {"_id": 1}}), agg({"$lookup": {"from": "o", "let": {"i": "$l.$id"}, "pipeline": [{"$match": {"$expr": {"$in": ["$_id", "$$i"]}}}, {"$sort": {"_id": 1}}], "as": "l"}}, {"$sort": {"_id": 1}}), agg({"$group": {"_id": "$r.$id", "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}), agg({"$set": {"i": "$r.$ref"}}, {"$unset": "l"}, {"$sort": {"_id": 1}}), fails="maybe")
case(SENT, "other names that start with $ are still refused in pipelines", {"c": [{"_id": 1}]}, *(agg(s) for s in ({"$project": {"x": "$a.$b"}}, {"$project": {"a.$b": 1}}, {"$group": {"_id": "$a.$idx"}}, {"$facet": {"$id": []}}, {"$sort": {"a.$x": 1}}, {"$set": {"$ref": 1}})), fails=True)
case(SENT, "$_internalSchemaXor from Mongoose", {"c": [{"_id": i, **d} for i, d in enumerate(({"a": 1}, {"b": 1}, {"a": 1, "b": 1}, {}))]}, find({"$_internalSchemaXor": [{"a": 1}, {"b": 1}]}, sort={"_id": 1}), {"update": "c", "updates": [{"q": {"$_internalSchemaXor": [{"a": 1}, {"b": 1}]}, "u": {"$set": {"hit": 1}}, "multi": True}]}, fails="maybe")
def nested(n): return {"$_internalSchemaXor": [{"a": n % 3}, nested(n - 1)]} if n else {"b": 1}
XOR = "$_internalSchemaXor"
case(SENT, "$_internalSchemaXor, nested and long", {"c": [{"_id": i, "a": i % 4, "b": i % 2, "l": [i, i + 1]} for i in range(12)]}, *(find(nested(n), sort={"_id": 1}) for n in (1, 2, 10, 40, 60)),
     *(find({XOR: v}, sort={"_id": 1}) for v in ([{"_id": i} for i in range(3000)], [{"a": {"$gte": i % 5}} for i in range(3000)], [{"a": 1}], [{"a": 1}, {"a": 1}], [{"$or": [{"a": 1}, {"b": 0}]}, {"$expr": {"$eq": ["$a", 1]}}, {"l": 5}], [{"$and": [{"a": 1}]}, {"$nor": [{"a": 1}]}])),
     find({"$nor": [{XOR: [{"a": 1}, {"b": 1}]}]}, sort={"_id": 1}), find({"l": {"$elemMatch": {XOR: [{"x": 1}, {"y": 1}]}}}), agg({"$match": {XOR: [{"a": 1}, {"b": 1}]}}, {"$group": {"_id": "$a", "n": {"$sum": 1}}}, {"$match": {XOR: [{"_id": 1}, {"n": 3}]}}, {"$sort": {"_id": 1}}), fails="maybe")
case(SENT, "$_internalSchemaXor with indexes, wrong ones, and where it may not be", {"c": [{"_id": i, "a": i % 4, "b": i % 2, "l": [i, i + 1]} for i in range(12)]}, make(index({"a": 1, "b": 1})), find({XOR: [{"a": 1}, {"b": 1}]}, projection={"_id": 0, "a": 1, "b": 1}, sort={"a": 1, "b": 1}), find({"a": {"$gt": 0}, XOR: [{"a": 1}, {"b": None}]}, sort={"_id": 1}),
     *(find({XOR: x}) for x in ([], 1, {"a": 1}, [1], [{"$x": 1}], [{"a": {"$x": 1}}], [{"$expr": {"$divide": [1, 0]}}, {"a": 1}])), {"createIndexes": "c", "indexes": [index({"b": 1}, partialFilterExpression={XOR: [{"a": 1}, {"b": 1}]})]},
     {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$pull": {"l": {XOR: [{"x": 1}, {"y": 1}]}}}}]}, {"update": "c", "updates": [{"q": {XOR: [{"a": 9}, {"b": 9}]}, "u": {"$set": {"_id": 99}}, "upsert": True}]}, {"create": "v", "validator": {XOR: [{"a": 1}, {"b": 1}]}}, {"insert": "v", "documents": [{"_id": 1, "a": 1}, {"_id": 2, "a": 1, "b": 1}, {"_id": 3, "a": 5}], "ordered": False}, fails=True)
case(SENT, "a job queue: taken once by priority, retried and finished", {"c": {"docs": [{"_id": i, "name": "mail", "priority": i % 3, "nextRunAt": day(-i), "lockedAt": None} for i in range(6)], "indexes": [index({"name": 1, "nextRunAt": 1, "priority": -1, "lockedAt": 1, "disabled": 1})]}},
     *[{"findAndModify": "c", "query": {"$or": [{"name": "mail", "lockedAt": None, "nextRunAt": {"$lte": day(1)}, "disabled": {"$ne": True}}, {"name": "mail", "lockedAt": {"$lte": day(-1)}}]}, "sort": {"nextRunAt": 1, "priority": -1}, "update": {"$set": {"lockedAt": day(0)}}, "new": True}] * 8, {"count": "c", "query": {"lockedAt": None}})
case(SENT, "sessions with a TTL index, changed to another time", {"c": {"docs": [{"_id": "s1", "expires": day(9000), "session": "{\"a\":1}"}], "indexes": [index({"expires": 1}, expireAfterSeconds=0)]}}, {"update": "c", "updates": [{"q": {"_id": "s2"}, "u": {"$set": {"expires": day(9001), "session": "{}"}}, "upsert": True}]}, find({"_id": "s1", "$or": [{"expires": {"$exists": False}}, {"expires": {"$gt": day(0)}}]}),
     {"createIndexes": "c", "indexes": [index({"expires": 1}, expireAfterSeconds=60)]}, {"collMod": "c", "index": {"name": "expires_1", "expireAfterSeconds": 60}}, {"listIndexes": "c", "cursor": {}}, fails=True)
case(SENT, "GridFS as drivers make it", {"fs.files": {"docs": [{"_id": OID, "length": Int64(5), "chunkSize": 3, "uploadDate": day(0), "filename": "a.txt", "metadata": {"t": 1}}], "indexes": [index({"filename": 1, "uploadDate": 1})]}, "fs.chunks": {"docs": [{"_id": ObjectId(), "files_id": OID, "n": n, "data": d} for n, d in ((1, b"lo"), (0, b"hel"))], "indexes": [index({"files_id": 1, "n": 1}, unique=True)]}},
     {"find": "fs.chunks", "filter": {"files_id": OID}, "sort": {"n": 1}, "projection": {"_id": 0}}, {"find": "fs.files", "filter": {"filename": "a.txt"}, "sort": {"uploadDate": -1}, "skip": 0, "limit": 1}, {"insert": "fs.chunks", "documents": [{"files_id": OID, "n": 1, "data": b""}]}, {"filemd5": OID, "root": "fs"}, fails=True)
case(SENT, "listing collections, views and system.views the way ORMs do", {"c": {"docs": P, "indexes": [index({"k": 1})]}}, {"create": "v", "viewOn": "c", "pipeline": []}, {"run": {"listCollections": 1, "nameOnly": True, "cursor": {}}, "sets": ["cursor.firstBatch"]}, {"run": {"listCollections": 1, "filter": {"type": "collection", "name": Regex("^[^s]")}, "cursor": {}}, "ignore": ["cursor.firstBatch.*.info.uuid"], "sets": ["cursor.firstBatch"]},
     *({"run": {"aggregate": n, "pipeline": [{"$collStats": {"count": {}}}, {"$project": {"count": 1, "ns": 1}}], "cursor": {}}, "fails": "maybe"} for n in ("c", "system.views", "missing")), {"listIndexes": "system.views", "cursor": {}}, {"run": {"listIndexes": "missing", "cursor": {}}, "fails": True})
case(SENT, "distinct: the name of the key is only looked at when there is something to read", {"c": [{"_id": 1, "a": 1}]}, *({"distinct": n, "key": k, "query": q} for n in ("c", "missing") for k in ("a", "$a", "a.$b", "") for q in ({}, {"a": 1})), fails="maybe")
case(SENT, "paging: count, skip and limit, $facet and $count together", {"c": {"docs": [{"_id": i, "t": ["x", "y"][i % 2], "s": f"item {i:03}"} for i in range(45)], "indexes": [index({"t": 1, "s": 1})]}}, *(find({"t": "x"}, sort={"s": -1}, skip=s, limit=10) for s in (0, 10, 20, 30)), {"count": "c", "query": {"t": "x"}}, agg({"$match": {"t": "y"}}, {"$facet": {"rows": [{"$sort": {"s": 1}}, {"$skip": 5}, {"$limit": 5}], "total": [{"$count": "n"}], "none": [{"$match": {"q": 1}}, {"$count": "n"}]}}),
     agg({"$match": {"t": "x"}}, {"$group": {"_id": 1, "n": {"$sum": 1}}}), agg({"$match": {"t": "nothing"}}, {"$group": {"_id": 1, "n": {"$sum": 1}}}))
case(SENT, "saving a document that was read: replacement, upsert by query and version check", {"c": [{"_id": 1, "__v": 0, "l": [1]}]}, *({"update": "c", "updates": [u]} for u in ({"q": {"_id": 1, "__v": 0}, "u": {"$push": {"l": {"$each": [2, 3]}}, "$inc": {"__v": 1}}}, {"q": {"_id": 1, "__v": 0}, "u": {"$set": {"l": []}}}, {"q": {"_id": 1}, "u": {"_id": 1, "x": 1}}, {"q": {"n.m": 1}, "u": {"$setOnInsert": {"_id": 5}, "$set": {"k": 1}}, "upsert": True}, {"q": {"_id": 1}, "u": {"_id": 2, "x": 1}})), find(sort={"_id": 1}), fails=True)
PROFILED = ["op", "ns", "command", "nMatched", "nModified", "ninserted", "ndeleted", "upsert"]
case(SENT, "what the profiler notes for each statement, as MongoEngine reads it", {"c": {"docs": P, "indexes": [index({"k": 1})]}}, {"profile": 2}, {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"a": 1}}}, {"q": {"k": 1}, "u": {"$set": {"a": 2}}, "multi": True, "hint": "k_1"}], "comment": "two"}, {"delete": "c", "deletes": [{"q": {"_id": 5}, "limit": 1}]}, find({"k": 0}, hint="k_1", comment="read"), {"run": {"dbStats": 1}, "only": ["db"]}, {"ping": 1}, {"profile": 0},
     {"find": "system.profile", "filter": {"ns": "@db.c"}, "sort": {"$natural": 1}, "projection": {**{k: 1 for k in PROFILED}, "_id": 0}}, state=False, alone=True, ignore=["cursor.firstBatch.*.command.lsid", "cursor.firstBatch.*.command.$clusterTime"])
case(SENT, "a collection named system.users outside admin", {}, {"insert": "system.users", "documents": [{"_id": 1, "n": "x"}]}, {"update": "system.users", "updates": [{"q": {"_id": 1}, "u": {"$set": {"n": "y"}}}]}, {"find": "system.users"}, {"insert": "system.roles", "documents": [{"_id": 1}]}, {"insert": "system.other", "documents": [{"_id": 1}]}, {"insert": "system.profile", "documents": [{"_id": 1}]}, fails=True)

def expiring(x):
    """Measurements leave a bucket at a time: one that is old itself, in a bucket that reaches into the present, stays."""
    x.run({"setParameter": 1, "ttlMonitorSleepSecs": 1, "$db": "admin"})
    try:
        x.run({"create": "t", "timeseries": {"timeField": "t", "granularity": "seconds"}, "expireAfterSeconds": 600}); now = datetime.datetime.now(datetime.timezone.utc).replace(tzinfo=None)
        x.run({"insert": "t", "documents": [{"_id": n, "t": now - datetime.timedelta(seconds=s)} for n, s in (("old", 9000), ("recent", 900), ("new", 5))]})
        end = time.time() + 20
        while x.run({"count": "t"})["n"] > 2 and time.time() < end: time.sleep(.1)
        time.sleep(2.5); return sorted(d["_id"] for d in x.run({"find": "t"})["cursor"]["firstBatch"])
    finally: x.run({"setParameter": 1, "ttlMonitorSleepSecs": 60, "$db": "admin"})
case(SENT, "old measurements of a time series leave with their bucket", {}); CASES[-1].update(call=expiring, alone=True, state=False); del CASES[-1]["steps"]

def meet(x):
    """Drivers name themselves in a connection's first hello. That must work while other connections make collections."""
    stop, bad = threading.Event(), []
    def kept(f):   # an error in a thread would only be printed, and the case would pass
        def run(*a):
            try: f(*a)
            except Exception as e: bad.append(f"{type(e).__name__}: {e}")
        return run
    @kept
    def ddl(n):
        w = Wire(x.port)
        while not stop.is_set():
            for i in range(60): w.run({"create": f"c{i}", "$db": f"{x.name}_{n}"})
            w.run({"dropDatabase": 1, "$db": f"{x.name}_{n}"})
    makers = [threading.Thread(target=ddl, args=(n,)) for n in range(3)]
    for t in makers: t.start()
    hello = {"hello": 1, "saslSupportedMechs": "admin.nobody", "client": {"driver": {"name": "test", "version": "1"}, "os": {"type": "Linux"}}, "$db": "admin"}
    @kept
    def join():
        for _ in range(250):
            w = Wire(x.port); r = w.run(hello); w.close()
            if r["ok"] != 1: bad.append(r["errmsg"])
    clients = [threading.Thread(target=join) for _ in range(4)]
    for t in clients: t.start()
    for t in clients: t.join()
    stop.set()
    for t in makers: t.join()
    return bad[:1]
case(SENT, "connecting while databases are made and dropped", {}); CASES[-1].update(call=meet, state=False); del CASES[-1]["steps"]

def monitor(x):
    """A driver's monitor asks once and is then told again and again (exhaustAllowed). Node.js drops its whole pool if that ends."""
    w = Wire(x.port); hello = {"hello": 1, "$db": "admin"}; now = w.run(hello)["topologyVersion"]
    def ask(cmd): body = b"\0\0\1\0\0" + bson.encode(cmd); w.id += 1; w.sock.sendall(struct.pack("<iiii", 16 + len(body), w.id, 0, 2013) + body); return w.id
    def told(last):
        size, id_, to, _ = struct.unpack("<iiii", w.read(16)); r = w.read(size - 16); d = bson.decode(r[5:])
        return id_, [r[0], to == last, d["ok"], d.get("isWritablePrimary"), d.get("topologyVersion") == now]
    out = []
    for cmd, n in ((hello, 1), ({**hello, "topologyVersion": {**now, "counter": Int64(99)}, "maxAwaitTimeMS": 100}, 1), ({**hello, "topologyVersion": {**now, "processId": ObjectId()}, "maxAwaitTimeMS": 200}, 4)):
        last, start = ask(cmd), time.time()
        for _ in range(n): last, r = told(last); out.append(r)
    return [*out, .5 < time.time() - start < 2]
case(SENT, "a driver's monitor is told of the topology without asking again", {}); CASES[-1].update(call=monitor, state=False); del CASES[-1]["steps"]

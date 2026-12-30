"""What speed.py times one at a time, by feature. Each entry is (feature, collection's indexes, command); add one for every new feature that does work per document.
The collections are d, with DOCS documents, and small, with 1000."""
import datetime, random
from bson import Int64

DOCS = 50_000
START = datetime.datetime(2024, 1, 1)
CITIES = ["Oslo", "Lima", "Pune", "Kyiv", "Bonn", "Baku", "Doha", "Rome"]
WORDS = "river stone cloud engine paper silver garden window market bridge forest signal copper meadow harbor lantern".split()

def documents():
    R = random.Random(1)
    for i in range(DOCS):
        yield {"_id": i, "n": R.randrange(1000), "u": i * 7919 % DOCS, "price": R.randrange(100000) / 100, "city": R.choice(CITIES), "t": START + datetime.timedelta(minutes=i), "tags": R.sample(WORDS, 3),
               "o": {"x": R.randrange(100), "y": {"z": i % 10}}, "lines": [{"sku": R.randrange(500), "q": R.randrange(9)} for _ in range(3)], "text": " ".join(R.choices(WORDS, k=12)),
               "loc": {"type": "Point", "coordinates": [R.uniform(-180, 180), R.uniform(-80, 80)]}, "big": Int64(i << 33)}
def small(): return ({"_id": i, "k": i, "name": f"item {i}", "parent": i // 3 if i else None} for i in range(1000))

def agg(*stages): return {"aggregate": "d", "pipeline": list(stages), "cursor": {"batchSize": 1000}}
def each(expression): return agg({"$group": {"_id": None, "r": {"$max": expression}}})
def find(f, **k): return {"find": "d", "filter": f, "batchSize": 1000, **k}
FIRST = {"$limit": 10_000}
QUERIES = [
    ("find by _id", [], find({"_id": 777})),
    ("find with an index", [{"n": 1}], find({"n": 77})),
    ("find with a compound index and sort", [{"city": 1, "t": -1}], find({"city": "Pune"}, sort={"t": -1}, limit=50)),
    ("find covered by an index", [{"n": 1, "price": 1}], find({"n": {"$lt": 20}}, projection={"_id": 0, "n": 1, "price": 1})),
    ("find on a multikey index", [{"tags": 1}], find({"tags": "river", "n": 5})),
    ("find with $or on two indexes", [{"n": 1}, {"u": 1}], find({"$or": [{"n": 5}, {"u": 9}]})),
    ("find with $or in the order of a sort", [{"city": 1, "t": -1}], find({"$or": [{"city": "Oslo"}, {"city": "Pune", "n": {"$lt": 500}}]}, sort={"t": -1}, limit=50)),
    ("find with a long $in", [{"u": 1}], find({"u": {"$in": list(range(0, DOCS, 10))}}, projection={"_id": 0, "u": 1})),
    ("full scan, number", [], find({"price": -1})),
    ("full scan, nested field", [], find({"o.y.z": 11})),
    ("full scan, $regex", [], find({"text": {"$regex": "zebra"}})),
    ("full scan, $regex before a number", [], find({"text": {"$regex": "river.*stone$"}, "n": -1})),
    ("full scan, $in and $nin", [], find({"n": {"$in": [-1, -2, -3]}, "city": {"$nin": ["Oslo"]}})),
    ("full scan, $elemMatch", [], find({"lines": {"$elemMatch": {"sku": 7, "q": 99}}})),
    ("full scan, $expr", [], find({"$expr": {"$gt": ["$n", {"$add": ["$price", 5000]}]}})),
    ("full scan, $jsonSchema", [], find({"$jsonSchema": {"properties": {"n": {"bsonType": "string"}}}})),
    ("sort without an index", [], find({}, sort={"price": 1}, limit=20)),
    ("collation", [], find({"city": "OSLOX"}, collation={"locale": "en", "strength": 2})),
    ("$text", [{"text": "text"}], find({"$text": {"$search": "river lantern"}}, limit=100)),
    ("$text with a word left out", [{"text": "text"}], find({"$text": {"$search": "river -zebra"}}, projection={"_id": 1})),
    ("$near", [{"loc": "2dsphere"}], find({"loc": {"$near": {"$geometry": {"type": "Point", "coordinates": [10, 50]}}}}, limit=20)),
    ("$geoWithin", [{"loc": "2dsphere"}], find({"loc": {"$geoWithin": {"$centerSphere": [[10, 50], 0.05]}}})),
    ("wildcard index", [{"o.$**": 1}], find({"o.x": 50})),
    ("count with a filter", [], {"count": "d", "query": {"n": {"$gt": 500}}}),
    ("distinct", [], {"distinct": "d", "key": "city"}),
    ("$group with few groups", [], agg({"$group": {"_id": "$city", "s": {"$sum": "$price"}, "m": {"$max": "$n"}}})),
    ("$group by a computed field", [], agg({"$set": {"k": {"$cond": [{"$lt": ["$price", 300]}, "low", {"$cond": [{"$lt": ["$price", 600]}, "middle", "high"]}]}}}, {"$group": {"_id": "$k", "s": {"$sum": "$n"}, "c": {"$sum": 1}}})),
    ("$group that reads many fields", [], agg({"$group": {"_id": "$city", "a": {"$sum": "$price"}, "b": {"$max": "$n"}, "c": {"$min": "$u"}, "d": {"$max": "$o.x"}, "e": {"$max": "$big"}}})),
    ("$group with many groups", [], agg({"$group": {"_id": "$u", "s": {"$sum": 1}}}, {"$count": "c"})),
    ("$group with $addToSet and $push", [], agg({"$group": {"_id": "$city", "a": {"$addToSet": "$n"}}}, {"$project": {"c": {"$size": "$a"}}})),
    ("$median", [], agg({"$group": {"_id": "$city", "m": {"$median": {"input": "$price", "method": "approximate"}}}})),
    ("$unwind and $group", [], agg({"$unwind": "$lines"}, {"$group": {"_id": "$lines.sku", "q": {"$sum": "$lines.q"}}})),
    ("$project with arithmetic", [], agg({"$project": {"v": {"$multiply": ["$price", {"$add": ["$n", 1]}]}}}, {"$match": {"v": -1}})),
    ("$sort and $limit", [], agg({"$sort": {"price": -1}}, {"$limit": 10})),
    ("$lookup by _id", [], agg({"$limit": 5000}, {"$lookup": {"from": "small", "localField": "n", "foreignField": "_id", "as": "r"}}, {"$match": {"r": []}})),
    ("$lookup without an index", [], agg({"$limit": 2000}, {"$lookup": {"from": "small", "localField": "n", "foreignField": "k", "as": "r"}}, {"$match": {"r": []}})),
    ("$lookup with a value computed from let", [], agg({"$limit": 2000}, {"$lookup": {"from": "small", "let": {"n": "$n"}, "pipeline": [{"$match": {"$expr": {"$eq": ["$_id", {"$add": ["$$n", 1]}]}}}], "as": "r"}}, {"$match": {"r": []}})),
    ("$lookup, let only at the end", [], agg({"$limit": 500}, {"$lookup": {"from": "small", "let": {"n": "$n"}, "pipeline": [{"$group": {"_id": "$parent", "k": {"$sum": "$k"}}}, {"$match": {"$expr": {"$eq": ["$_id", "$$n"]}}}], "as": "r"}}, {"$match": {"r": 5}})),
    ("$match on a renamed field", [{"o.x": 1}], agg({"$set": {"x": "$o.x"}}, {"$match": {"x": 7}}, {"$count": "n"})),
    ("$unwind and $count", [], agg({"$unwind": "$tags"}, {"$count": "n"})),
    ("40 stages of $set and $unset", [], agg(FIRST, *[s for i in range(20) for s in ({"$set": {"a": {"$add": ["$n", i]}}}, {"$unset": "b"})], {"$group": {"_id": None, "x": {"$sum": "$a"}}})),
    ("$lookup, the same for all", [], agg({"$limit": 2000}, {"$lookup": {"from": "small", "pipeline": [{"$match": {"parent": 7}}], "as": "r"}}, {"$match": {"r": []}})),
    ("$graphLookup", [], agg({"$limit": 200}, {"$graphLookup": {"from": "small", "startWith": "$n", "connectFromField": "parent", "connectToField": "_id", "as": "r"}}, {"$count": "c"})),
    ("$facet", [], agg({"$facet": {"a": [{"$group": {"_id": "$city"}}], "b": [{"$count": "c"}]}})),
    ("$group by a computed date, with sums of numbers", [], agg({"$set": {"k": {"$cond": [{"$lt": ["$t", START + datetime.timedelta(days=9)]}, 1, {"$cond": [{"$lt": ["$t", START + datetime.timedelta(days=20)]}, 2, 3]}]}}}, {"$group": {"_id": "$k", "s": {"$sum": {"$subtract": ["$u", "$n"]}}, "c": {"$sum": {"$cond": [{"$gt": ["$n", 500]}, 1, 0]}}}})),
    ("$group on part of an index", [{"n": 1, "t": 1, "u": 1, "big": 1}], agg({"$match": {"n": {"$lt": 300}, "u": {"$gt": 100}}}, {"$group": {"_id": "$n", "s": {"$sum": "$u"}}}, {"$count": "c"})),
    ("count on part of an index", [{"n": 1, "t": 1, "u": 1}], {"count": "d", "query": {"n": {"$lt": 300}, "u": {"$gt": 25000}}}),
    ("sort that an index gives in part", [{"city": 1, "n": 1}], find({"city": "Pune"}, sort={"n": -1, "_id": 1}, limit=50)),
    ("sort by one index, few matches in another", [{"n": 1}, {"t": 1}], find({"n": 5}, sort={"t": -1}, limit=10)),
    ("$facet of groups by a computed field", [], agg({"$set": {"k": {"$cond": [{"$lt": ["$price", 300]}, "low", "high"]}}}, {"$facet": {"a": [{"$group": {"_id": None, "s": {"$sum": "$n"}}}], "b": [{"$group": {"_id": "$k", "s": {"$sum": "$n"}}}]}})),
    ("$bucketAuto", [], agg({"$bucketAuto": {"groupBy": "$price", "buckets": 10}})),
    ("$setWindowFields", [], agg(FIRST, {"$setWindowFields": {"partitionBy": "$city", "sortBy": {"t": 1}, "output": {"s": {"$sum": "$n", "window": {"documents": [-10, 0]}}}}}, {"$match": {"s": -1}})),
    ("$densify", [], agg({"$limit": 50}, {"$densify": {"field": "n", "range": {"step": 1, "bounds": [0, 10000]}}}, {"$count": "c"})),
    ("$fill", [], agg(FIRST, {"$fill": {"sortBy": {"_id": 1}, "output": {"gap": {"method": "locf"}}}}, {"$count": "c"})),
    ("$unionWith", [], agg({"$unionWith": "small"}, {"$count": "c"})),
    ("$out", [], agg({"$limit": 5000}, {"$out": "out"})),
    ("$merge", [], agg({"$limit": 2000}, {"$merge": "merged"})),
    ("expression: strings", [], each({"$strLenCP": {"$concat": [{"$toUpper": "$city"}, {"$substrCP": ["$text", 3, 9]}]}})),
    ("expression: $regexMatch", [], each({"$regexMatch": {"input": "$text", "regex": "zeb"}})),
    ("expression: dates", [], each({"$dateTrunc": {"date": "$t", "unit": "week", "timezone": "Europe/Oslo"}})),
    ("expression: $dateToString", [], each({"$dateToString": {"date": "$t", "format": "%Y-%m-%d %H"}})),
    ("expression: arrays", [], each({"$reduce": {"input": {"$map": {"input": "$lines", "in": {"$multiply": ["$$this.q", 2]}}}, "initialValue": 0, "in": {"$add": ["$$value", "$$this"]}}})),
    ("expression: $filter", [], each({"$size": {"$filter": {"input": "$lines", "cond": {"$gt": ["$$this.q", 4]}}}})),
    ("expression: trigonometry", [], each({"$sin": {"$degreesToRadians": "$price"}})),
    ("expression: decimal", [], each({"$multiply": [{"$toDecimal": "$n"}, 3]})),
    ("update many, $inc", [], {"update": "d", "updates": [{"q": {"n": {"$lt": 50}}, "u": {"$inc": {"o.x": 1}}, "multi": True}]}),
    ("update many, pipeline", [], {"update": "d", "updates": [{"q": {"n": {"$lt": 50}}, "u": [{"$set": {"p2": {"$multiply": ["$price", 2]}}}], "multi": True}]}),
    ("update with arrayFilters", [], {"update": "d", "updates": [{"q": {"n": {"$lt": 20}}, "u": {"$inc": {"lines.$[e].q": 1}}, "arrayFilters": [{"e.q": {"$gt": 3}}], "multi": True}]}),
    ("findAndModify", [], {"findAndModify": "d", "query": {"_id": 5}, "update": {"$inc": {"c": 1}}}),
]

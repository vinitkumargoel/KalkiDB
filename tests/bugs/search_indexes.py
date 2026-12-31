"""Atlas-style search: search and vector indexes, $search, $searchMeta, $vectorSearch and $listSearchIndexes."""
from lab import *

s = Server()
db = pymongo.MongoClient(f"mongodb://127.0.0.1:{s.port}/?directConnection=true").shop
wrong = []


def check(what, got, want):
    if got != want:
        wrong.append(what)
        print("WRONG", what, "\n  got ", got, "\n  want", want)


def error(what, f, code=None):
    try:
        r = f()
        wrong.append(what)
        print("WRONG", what, "no error:", r)
    except pymongo.errors.OperationFailure as e:
        if code is not None and e.code != code:
            check(what, e.code, code)


c = db.products
c.insert_many([
    {"_id": 1, "title": "Red running shoes", "body": "Light shoes for a morning run", "tags": ["sport", "shoes"], "brand": "Acme", "price": 80, "v": [1.0, 0.0, 0.0]},
    {"_id": 2, "title": "Blue rain jacket", "body": "A jacket that keeps the rain out", "tags": ["outdoor"], "brand": "Acme", "price": 120, "v": [0.0, 1.0, 0.0]},
    {"_id": 3, "title": "Trail running jacket", "body": "For runners in the rain", "tags": ["sport", "outdoor"], "brand": "Zed", "price": 200, "v": [0.7, 0.7, 0.0]},
    {"_id": 4, "title": "Coffee mug", "body": "Holds coffee", "tags": [], "brand": "Zed", "price": 10, "v": [0.0, 0.0, 1.0]},
])
ids = lambda pipe: [d["_id"] for d in c.aggregate(pipe)]

check("no index yet", list(c.list_search_indexes()), [])
error("search without an index", lambda: ids([{"$search": {"text": {"query": "rain", "path": "body"}}}]), 27)
check("created", c.create_search_index({"definition": {"mappings": {"dynamic": True, "fields": {
    "title": [{"type": "string"}, {"type": "autocomplete"}], "body": {"type": "string", "analyzer": "lucene.english"}, "brand": [{"type": "token"}, {"type": "string"}]}}}}), "default")
c.create_search_index({"name": "vec", "type": "vectorSearch", "definition": {"fields": [
    {"type": "vector", "path": "v", "numDimensions": 3, "similarity": "cosine"}, {"type": "filter", "path": "brand"}]}})
listed = list(c.list_search_indexes())
check("listed", [(i["name"], i["type"], i["status"], i["queryable"]) for i in listed], [("default", "search", "READY", True), ("vec", "vectorSearch", "READY", True)])
check("command with a cursor", len(db.command("listSearchIndexes", "products", cursor={})["cursor"]["firstBatch"]), 2)
check("by name", [i["name"] for i in c.aggregate([{"$listSearchIndexes": {"name": "vec"}}])], ["vec"])
error("same name twice", lambda: c.create_search_index({"name": "vec", "definition": {"mappings": {"dynamic": True}}}), 68)
error("bad definition", lambda: c.create_search_index({"name": "x", "definition": {"mappings": {}}}))
error("unknown analyzer", lambda: c.create_search_index({"name": "x", "definition": {"mappings": {"dynamic": True}, "analyzer": "mine"}}))
error("no such collection", lambda: db.command("createSearchIndexes", "nothing", indexes=[{"definition": {"mappings": {"dynamic": True}}}]), 26)

t = lambda q, path="body", **kw: {"$search": {"text": {"query": q, "path": path, **kw}}}
check("text", sorted(ids([t("rain")])), [2, 3])
check("english stems", sorted(ids([t("runner running")])), [1, 3])
check("several paths", sorted(ids([t("coffee jacket", ["title", "body"])])), [2, 3, 4])
check("wildcard path", sorted(ids([t("coffee", {"wildcard": "*"})])), [4])
check("unmapped path", ids([t("rain", "nothing")]), [])
check("fuzzy", sorted(ids([t("jaket", "title", fuzzy={"maxEdits": 1})])), [2, 3])
scores = list(c.aggregate([t("rain jacket", "title"), {"$project": {"s": {"$meta": "searchScore"}}}]))
check("best first", [d["_id"] for d in scores], [2, 3])
check("scores fall", scores[0]["s"] > scores[1]["s"] > 0, True)
check("sort by meta", ids([t("rain jacket", "title"), {"$sort": {"s": {"$meta": "searchScore"}}}]), [2, 3])
check("limit", ids([t("rain jacket", "title"), {"$limit": 1}]), [2])
check("skip", ids([t("rain jacket", "title"), {"$skip": 1}, {"$limit": 5}]), [3])
check("phrase", ids([{"$search": {"phrase": {"query": "rain jacket", "path": "title"}}}]), [2])
check("phrase apart", ids([{"$search": {"phrase": {"query": "trail jacket", "path": "title"}}}]), [])
check("phrase slop", ids([{"$search": {"phrase": {"query": "trail jacket", "path": "title", "slop": 1}}}]), [3])
a = lambda q, **kw: {"$search": {"autocomplete": {"query": q, "path": "title", **kw}}}
check("autocomplete", sorted(ids([a("run")])), [1, 3])
check("autocomplete two", ids([a("trail ru")]), [3])
check("autocomplete sequential", ids([a("running trail", tokenOrder="sequential")]), [])
check("wildcard", ids([{"$search": {"wildcard": {"query": "Ac*", "path": "brand"}}}, {"$sort": {"_id": 1}}]), [1, 2])
check("regex", ids([{"$search": {"regex": {"query": "Z.d", "path": "brand"}}}, {"$sort": {"_id": 1}}]), [3, 4])
check("equals token", sorted(ids([{"$search": {"equals": {"value": "Zed", "path": "brand"}}}])), [3, 4])
check("in", sorted(ids([{"$search": {"in": {"value": [80, 10], "path": "price"}}}])), [1, 4])
check("range", sorted(ids([{"$search": {"range": {"path": "price", "gte": 80, "lt": 200}}}])), [1, 2])
check("exists", sorted(ids([{"$search": {"exists": {"path": "price"}}}])), [1, 2, 3, 4])
check("near", ids([{"$search": {"near": {"path": "price", "origin": 115, "pivot": 10}}}]), [2, 1, 3, 4])
comp = {"$search": {"compound": {"must": [{"text": {"query": "jacket", "path": "title"}}], "mustNot": {"equals": {"value": "Zed", "path": "brand"}}, "filter": [{"range": {"path": "price", "gt": 1}}]}}}
check("compound", ids([comp]), [2])
check("should", ids([{"$search": {"compound": {"should": [{"text": {"query": "coffee", "path": "title"}}, {"text": {"query": "mug", "path": "title", "score": {"boost": {"value": 3}}}}]}}}]), [4])
check("only mustNot", sorted(ids([{"$search": {"compound": {"mustNot": [{"text": {"query": "jacket", "path": "title"}}]}}}])), [1, 4])
check("constant score", [d["s"] for d in c.aggregate([t("rain", score={"constant": {"value": 5}}), {"$project": {"s": {"$meta": "searchScore"}}}])], [5.0, 5.0])
check("sort option", ids([{"$search": {"exists": {"path": "price"}, "sort": {"price": -1}}}]), [3, 2, 1, 4])
h = list(c.aggregate([{"$search": {"text": {"query": "rain", "path": "body"}, "highlight": {"path": "body"}}}, {"$project": {"h": {"$meta": "searchHighlights"}}}, {"$sort": {"_id": 1}}]))
check("highlight", [x["value"] for x in h[0]["h"][0]["texts"] if x["type"] == "hit"], ["rain"])
check("count", list(c.aggregate([{"$searchMeta": {"text": {"query": "rain", "path": "body"}, "count": {"type": "total"}}}])), [{"count": {"total": 2}}])
f = list(c.aggregate([{"$searchMeta": {"facet": {"facets": {"b": {"type": "string", "path": "brand"}, "p": {"type": "number", "path": "price", "boundaries": [0, 100, 300]}}}}}]))[0]
check("facet strings", f["facet"]["b"]["buckets"], [{"_id": "Acme", "count": 2}, {"_id": "Zed", "count": 2}])
check("facet numbers", f["facet"]["p"]["buckets"], [{"_id": 0, "count": 2}, {"_id": 100, "count": 2}])
error("two operators", lambda: ids([{"$search": {"text": {"query": "a", "path": "body"}, "exists": {"path": "price"}}}]))
error("search not first", lambda: ids([{"$match": {}}, t("rain")]), 40602)

vs = lambda q, **kw: {"$vectorSearch": {"index": "vec", "path": "v", "queryVector": q, "numCandidates": 10, "limit": 3, **kw}}
r = list(c.aggregate([vs([1, 0, 0]), {"$project": {"s": {"$meta": "vectorSearchScore"}}}]))
check("vector", [d["_id"] for d in r], [1, 3, 2])
check("vector score", r[0]["s"], 1.0)
check("vector filter", ids([vs([1, 0, 0], filter={"brand": "Zed"})]), [3, 4])
check("vector filter in", ids([vs([1, 0, 0], filter={"$or": [{"brand": {"$in": ["Zed"]}}]}, exact=True)]), [3, 4])
error("filter not indexed", lambda: ids([vs([1, 0, 0], filter={"price": 10})]))
error("dimensions", lambda: ids([vs([1, 0])]))
from bson.binary import BinaryVectorDtype
check("binary query", ids([vs(Binary.from_vector([0.0, 0.0, 1.0], BinaryVectorDtype.FLOAT32))])[0], 4)
c.insert_one({"_id": 5, "title": "new", "v": Binary.from_vector([0.0, 0.1, 1.0], BinaryVectorDtype.FLOAT32), "brand": "Zed"})
check("binary stored, and seen at once", ids([vs([0, 0, 1])])[:2], [4, 5])

check("rank fusion", ids([{"$rankFusion": {"input": {"pipelines": {"a": [t("rain jacket", "title")], "b": [vs([0, 1, 0])]}}}}, {"$limit": 1}]), [2])
check("score fusion", ids([{"$scoreFusion": {"input": {"pipelines": {"a": [t("coffee", "title")], "b": [vs([0, 0, 1])]}, "normalization": "none"}}}, {"$limit": 1}]), [4])
check("in unionWith", ids([{"$match": {"_id": 1}}, {"$unionWith": {"coll": "products", "pipeline": [t("coffee")]}}]), [1, 4])
check("in lookup", [len(d["x"]) for d in c.aggregate([{"$match": {"_id": 1}}, {"$lookup": {"from": "products", "pipeline": [t("coffee")], "as": "x"}}])], [1])
check("lookup with let", [[x["_id"] for x in d["x"]] for d in c.aggregate([{"$match": {"_id": 1}}, {"$lookup": {"from": "products", "let": {"i": "$_id"}, "pipeline": [t("coffee")], "as": "x"}}])], [[4]])
error("lookup with localField", lambda: ids([{"$lookup": {"from": "products", "localField": "_id", "foreignField": "_id", "pipeline": [t("coffee")], "as": "x"}}]))
many = db.many
many.insert_many([{"_id": i, "v": [1.0, ((i * 7919) % 500) / 100.0]} for i in range(500)])
many.create_search_index({"type": "vectorSearch", "definition": {"fields": [{"type": "vector", "path": "v", "numDimensions": 2, "similarity": "cosine"}]}})
want = [d["_id"] for d in sorted(many.find(), key=lambda d: d["v"][1])]
for limit in (1, 3, 40, 200):
    got = [d["_id"] for d in many.aggregate([{"$vectorSearch": {"index": "default", "path": "v", "queryVector": [1, 0], "exact": True, "limit": limit}}])]
    check(f"nearest {limit} of many", got, want[:limit])
print(str(db.command("explain", {"aggregate": "products", "pipeline": [t("rain")], "cursor": {}}))[:300])

error("a search score needs a search", lambda: list(c.aggregate([{"$project": {"s": {"$meta": "searchScore"}}}])), 40218)
c.create_index([("title", "text")])
error("also after $text", lambda: list(c.find({"$text": {"$search": "rain"}}, {"s": {"$meta": "searchScore"}})))
error("also sorted by it", lambda: list(c.find({"$text": {"$search": "rain"}}).sort([("s", {"$meta": "searchScore"})])))
c.drop_index("title_text")
# updates, renames, drops and restarts
c.update_search_index("default", {"mappings": {"dynamic": False, "fields": {"title": {"type": "string"}}}})
check("updated", ids([t("rain")]), [])
c.rename("goods")
c = db.goods
check("renamed", [i["name"] for i in c.list_search_indexes()], ["default", "vec"])
c.drop_search_index("vec")
check("dropped", [i["name"] for i in c.list_search_indexes()], ["default"])
error("drop missing", lambda: c.drop_search_index("vec"), 27)
s.stop()
s.start()
check("after restart", ids([t("jacket", "title"), {"$sort": {"_id": 1}}]), [2, 3])
c.drop()
c.insert_one({"_id": 1})
check("gone with the collection", list(c.list_search_indexes()), [])
verdict(bool(wrong), f"wrong: {wrong}")

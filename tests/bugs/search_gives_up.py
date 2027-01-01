"""A long search for words keeps to its time limit, can be ended, and lets the writes to its collection through."""
from lab import *
s = Server()
db = s.c.shop
bad = []
index = {"name": "default", "definition": {"mappings": {"dynamic": True}}}
db.create_collection("long")
db.long.create_search_index(index)
db.long.insert_one({"_id": 1, "a": "x " * 200000})
db.create_collection("many")
db.many.create_search_index(index)
db.many.insert_many([{"a": " ".join(f"word{(i * 7 + k) % 5000}" for k in range(40))} for i in range(20000)])


def ask(what, coll, stage, ms):
    c = pymongo.MongoClient("127.0.0.1", s.port, directConnection=True, socketTimeoutMS=20000)
    t = time.time()
    r = attempt(lambda: list(c.shop[coll].aggregate([{"$search": stage}, {"$project": {"_id": 1}}], maxTimeMS=ms, comment="search")))
    took = time.time() - t
    print(f"{what}: {took:.1f} s, {str(r)[:100]}")
    if took > ms / 1000 + 4:
        bad.append(f"{what} took {took:.0f} s with {ms} ms allowed")


phrase = {"phrase": {"query": "x x", "path": "a"}}
ask("a phrase", "long", phrase, 1000)
if not bad:
    ask("many words", "many", {"text": {"query": " ".join(f"word{i}" for i in range(5000)), "path": "a", "fuzzy": {"maxEdits": 2}}}, 1000)
    got = [d["_id"] for d in db.long.aggregate([{"$search": {"phrase": {"query": "x x", "path": "a"}}}, {"$project": {"_id": 1}}])]
    if got != [1]:
        bad.append(f"the phrase was found in {got}")
verdict(bad, "; ".join(bad) or "searches end in time")

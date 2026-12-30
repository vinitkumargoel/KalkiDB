"""repro.py [number]: each difference that was found, as small as it gets, on both servers. Ends with 1 while any of them is there."""
import datetime, sys, uuid
import bson
from bson import Binary, Code, Int64
from both import *

UTC = datetime.timezone.utc
b = Both("foodrepro")
def fresh(**colls):
    b.each(lambda d: d.client.drop_database(d.name))
    for c, docs in colls.items(): b.each(lambda d: d[c].insert_many([dict(x) for x in docs]))
def run(cmd, db=None):
    """What a server answers, without what is about the server."""
    def one(s):
        r = s.run(db or b.db, cmd)
        return [plain(d) for d in r["docs"]] if "docs" in r else {k: v for k, v in plain(r["reply"]).items() if k != "ok"} if "reply" in r else f"error {r.get('code')}: {r.get('errmsg', r)}"[:160]
    return one(b.a), one(b.b)
def agg(c, *p): return {"aggregate": c, "pipeline": list(p), "cursor": {}}
def update(c, u): return {"update": c, "updates": [{"q": {"_id": 1}, "u": u}]}

def field_order():
    """A stage sets a field to something missing and a later stage gives it a value. MongoDB keeps its place, KalkiDB puts it last. The stored bytes differ, and so does a hash over them."""
    for name, p in (("a field that was there", [{"$set": {"prev": "$nothing"}}, {"$set": {"prev": 9}}]), ("a new field", [{"$set": {"q": "$nothing", "r": 1}}, {"$set": {"q": 2}}]), ("a nested one", [{"$set": {"o.x": "$$REMOVE"}}, {"$set": {"o.x": 9}}])):
        fresh(l=[{"_id": 1, "prev": 2, "body": 3, "o": {"x": 1, "y": 2}}]); run(update("l", p)); yield name, run({"find": "l"})
def hashed_code():
    """$toHashedIndexKey of JavaScript code with a scope, alone or inside of a document. Hashed indexes and hashed shard keys use the same hash."""
    for name, v in (("code with a scope", Code("x+1", {"x": 1})), ("in a document", {"a": Code("x", {})}), ("code without one: the same", Code("x"))):
        fresh(l=[{"_id": 1, "v": v}]); yield name, run(agg("l", {"$project": {"h": {"$toHashedIndexKey": "$v"}}}))
def twice_an_hour():
    """$dateAdd and $dateSubtract to a time that a clock shows twice, when the offset at the start is neither of the usual two."""
    fresh(l=[{"_id": 1}])
    for name, op, z, d, unit, n in (("Morocco, six weeks back into the start of Ramadan", "$dateSubtract", "Africa/Casablanca", (2026, 3, 29, 1, 30), "week", 6), ("Samoa, six years on, over its move across the date line", "$dateAdd", "Pacific/Apia", (2011, 4, 2, 13, 30), "year", 6), ("Samoa, six years back", "$dateSubtract", "Pacific/Apia", (2017, 4, 1, 14, 30), "year", 6)):
        yield name, run(agg("l", {"$project": {"d": {op: {"startDate": datetime.datetime(*d, tzinfo=UTC), "unit": unit, "amount": n, "timezone": z}}}}))
def merge_event():
    """$merge with whenMatched: "replace" and a document that is as the stored one, but lacks _id or doesn't have it in front (as after a $project that makes _id): MongoDB writes it again and change streams tell of it, KalkiDB does neither."""
    for name, p, on in (("by other fields, without _id", {"$project": {"_id": 0}}, {"on": ["dev", "n"]}), ("_id made by a $project", {"$project": {"_id": {"$concat": ["$dev", "$lot"]}, "dev": 1, "n": 1, "lot": 1}}, {}), ("_id in front: the same", {"$set": {"_id": "AL1"}}, {})):
        fresh(src=[{"_id": "AL1", "dev": "A", "n": 1, "lot": "L1"}], scans=[{"_id": "AL1", "dev": "A", "n": 1, "lot": "L1"}]); b.each(lambda d: d.scans.create_index([("dev", 1), ("n", 1)], unique=True)); out = []
        for s in (b.a, b.b):
            with s.c[b.db].scans.watch(max_await_time_ms=300) as w:
                s.run(b.db, agg("src", p, {"$merge": {"into": "scans", "whenMatched": "replace", **on}})); e = w.try_next() or w.try_next(); out.append(e["operationType"] if e else "no event")
        yield name, tuple(out)
def depth_field():
    """$graphLookup with a depthField that writes over the field with the links. MongoDB writes the depth first and then follows what is left, KalkiDB follows the links of the stored document."""
    fresh(l=[{"_id": 1, "k": "a", "from": {"lot": "b"}}, {"_id": 2, "k": "b", "from": {"lot": "c"}}, {"_id": 3, "k": "c"}])
    for f in ("from", "from.lot", "d"): yield f"depthField: {f}", run(agg("l", {"$match": {"_id": 1}}, {"$graphLookup": {"from": "l", "startWith": "$k", "connectFromField": "from.lot", "connectToField": "k", "as": "r", "depthField": f}}, {"$project": {"found": {"$size": "$r"}}}))
def depth_id():
    """$graphLookup with depthField: "_id"."""
    fresh(l=[{"_id": 1, "k": "a"}, {"_id": 2, "k": "a"}]); yield "depthField: _id", run(agg("l", {"$match": {"_id": 1}}, {"$graphLookup": {"from": "l", "startWith": "$k", "connectFromField": "k", "connectToField": "k", "as": "r", "depthField": "_id"}}, {"$project": {"found": {"$size": "$r"}}}))
def merge_let():
    """$merge with a let variable that is missing, and a pipeline that uses it, when nothing matches: MongoDB always refuses, KalkiDB only once a document matches."""
    for w in ("discard", "fail"): fresh(l=[{"_id": 1}]); yield f"whenNotMatched: {w}", run(agg("l", {"$merge": {"into": "other", "let": {"k": "$nothing"}, "whenMatched": [{"$set": {"x": "$$k"}}], "whenNotMatched": w}}))
def repeated_bulk():
    """A bulkWrite command that is sent again, not ordered, with an error in it: the second answer has the failed ones last. Drivers go by idx and don't notice."""
    fresh(l=[{"_id": 0}]); c = {"bulkWrite": 1, "ops": [{"insert": 0, "document": {"_id": i}} for i in (1, 1, 2)], "nsInfo": [{"ns": f"{b.db}.l"}], "ordered": False, "txnNumber": Int64(1), "lsid": {"id": Binary(uuid.uuid4().bytes, 4)}}
    for name in ("first", "again"): yield name, tuple([d["idx"] for d in x] for x in run(c, "admin"))

ALL = [field_order, hashed_code, twice_an_hour, merge_event, depth_field, depth_id, merge_let, repeated_bulk]
if __name__ == "__main__":
    bad = 0
    for i, f in enumerate(ALL, 1):
        if len(sys.argv) > 1 and int(sys.argv[1]) != i: continue
        print(f"\n{i}. {f.__doc__}")
        for name, (x, y) in f():
            same = repr(x) == repr(y); bad += not same
            print(f"   {name}: " + (f"the same, {show(x, 200)}" if same else f"\n      MongoDB  {show(x, 300)}\n      KalkiDB  {show(y, 300)}"))
    b.each(lambda d: d.client.drop_database(d.name)); sys.exit(1 if bad else 0)

"""Makes the data and every request, as ready OP_MSG messages, so that both servers get the same bytes.
usage: gen.py <folder>   (then bench.py)"""
import datetime, math, os, random, struct, sys
from multiprocessing import Pool
import bson
from bson import ObjectId
from bson.son import SON
N, SMALL, OPS, LEVELS = 1_000_000, 100_000, 80_000, [0, 1, 2, 4, 6, 8]
D0 = datetime.datetime(2026, 1, 1); FAR = datetime.datetime(2090, 1, 1)
STATUS = ["open", "paid", "sent", "back", "lost"]; COLORS = [f"color{i}" for i in range(2000)]
_r = random.Random(5); WORDS = sorted({"".join(_r.choice("bdfgklmnprtvz") + _r.choice("aiou") for _ in range(4)) + "k" for _ in range(5200)})[:5000]
FIRST = sorted({"".join(_r.choice("bdfgklmnprtvz") + _r.choice("aeiou") for _ in range(3)).capitalize() for _ in range(3000)})[:1000]
def oid(i): return ObjectId(struct.pack(">I", 0x65000000 + i // 1000) + b"\x7a\x11\xc3\x5e\x09" + struct.pack(">I", i << 8)[:3])
def email(i): return f"user{(i * 7919) % 100_000_007:09d}@example.com"
def token(i): return f"{(i * 0x9E3779B97F4A7C15) % 2**64:016x}"
def doc(i, v=0):
    r = random.Random(i * 10 + v); lon, lat = round(r.uniform(-180, 180), 5), round(r.uniform(-60, 70), 5)
    d = {"_id": oid(i), "email": email(i) if not v else f"v{v}" + email(i), "group": r.randrange(1000), "amount": r.randrange(10_000_000) / 100, "created": D0 + datetime.timedelta(seconds=i * 30 + v),
         "status": r.choice(STATUS), "city": f"city{r.randrange(500):03d}", "tags": [f"tag{t:04d}" for t in r.sample(range(2000), 4)],
         "items": [{"sku": f"sku{r.randrange(20000):05d}", "qty": r.randrange(1, 100)} for _ in range(3)], "token": token(i * 3 + v),
         "attrs": {"color": r.choice(COLORS), "size": r.randrange(100_000), "weight": r.randrange(100_000) / 10}, "title": " ".join(r.choice(WORDS) for _ in range(8)),
         "loc": {"type": "Point", "coordinates": [lon, lat]}, "pos": [lon, lat], "expires": FAR + datetime.timedelta(seconds=r.randrange(100_000_000)),
         "name": (lambda s: r.choice([s, s.upper(), s.lower()]))(r.choice(FIRST) + r.choice(FIRST)), "visits": 0}
    if r.random() < .1: d["nick"] = f"nick{r.randrange(1_000_000):06d}"
    return d
def msg(cmd, seq=None):
    b = b"\0\0\0\0\0" + bson.encode(SON(list(cmd.items()) + [("$db", "bench")]))
    if seq: s = seq[0].encode() + b"\0" + b"".join(seq[1]); b += b"\1" + struct.pack("<i", len(s) + 4) + s
    return struct.pack("<iiii", 16 + len(b), 1, 0, 2013) + b
def ins(c, ids): return msg({"insert": c}, ("documents", [bson.encode(doc(i)) for i in ids]))
def upd(c, i, v):
    d = doc(i, v); del d["_id"], d["visits"]
    u = {"$set": d} if "nick" in d else {"$set": d, "$unset": {"nick": ""}}
    return msg({"update": c}, ("updates", [bson.encode({"q": {"_id": oid(i)}, "u": u})]))
def inc(c, i): return msg({"update": c}, ("updates", [bson.encode({"q": {"_id": oid(i)}, "u": {"$inc": {"visits": 1}}})]))
def dele(c, i): return msg({"delete": c}, ("deletes", [bson.encode({"q": {"_id": oid(i)}, "limit": 1})]))
def find(f, sort=None, limit=0, skip=0, proj=None, **k):
    c = {"find": "docs", "filter": f}
    if sort: c["sort"] = SON(sort)
    if proj: c["projection"] = proj
    if skip: c["skip"] = skip
    if limit: c["limit"] = limit
    c.update(k); c.update(singleBatch=True, batchSize=limit or 100_000); return c
def count(f, **k): return {"aggregate": "docs", "pipeline": [{"$match": f}, {"$group": {"_id": 1, "n": {"$sum": 1}}}], "cursor": {}, **k}
CI = {"locale": "en", "strength": 2}; KM = 1 / 6378.1
asc, desc = 1, -1
def ball(r, km): return {"$geoWithin": {"$centerSphere": [[r.uniform(-170, 170), r.uniform(-55, 65)], km * KM]}}
def pt(r): return [round(r.uniform(-170, 170), 4), round(r.uniform(-55, 65), 4)]
def date(r, a=0.05, b=.95): return D0 + datetime.timedelta(seconds=int(30 * N * r.uniform(a, b)))
I = lambda r: r.randrange(N)
# index: (keys, options, {query: (what it does, how to make one, number of requests, connections for the load run)})
INDEXES = {
 "id": (None, {}, {
   "point": ("Find one by _id", lambda r: find({"_id": oid(I(r))}, limit=1)),
   "in100": ("Find 100 by _id with $in", lambda r: find({"_id": {"$in": [oid(I(r)) for _ in range(100)]}})),
   "range100": ("Range of 100 by _id, in order", lambda r: find({"_id": {"$gte": oid(I(r))}}, [("_id", 1)], 100)),
   "latest": ("Latest 20 by _id", lambda r: find({}, [("_id", -1)], 20))}),
 "single": ([("amount", 1)], {}, {
   "exact": ("Exact match (about 1 document)", lambda r: find({"amount": doc(I(r))["amount"]})),
   "range100": ("Range, about 100 documents", lambda r: (lambda a: find({"amount": {"$gte": a, "$lt": a + 10}}))(r.uniform(0, 99_000))),
   "count10k": ("Count a range of about 10,000", lambda r: (lambda a: count({"amount": {"$gte": a, "$lt": a + 1000}}))(r.uniform(0, 99_000))),
   "top20": ("Sort: highest 20 of all", lambda r: find({}, [("amount", -1)], 20)),
   "skip10k": ("Paging: skip 10,000, take 20", lambda r: find({}, [("amount", 1)], 20, 10_000)),
   "keyset": ("Paging: next 20 after a value", lambda r: find({"amount": {"$gt": r.uniform(0, 99_000)}}, [("amount", 1)], 20)),
   "othersort": ("Range of about 1,000, 20 newest by a field not in the index", lambda r: (lambda a: find({"amount": {"$gte": a, "$lt": a + 100}}, [("created", -1)], 20))(r.uniform(0, 99_000)))}),
 "compound": ([("group", 1), ("created", -1)], {}, {
   "eq_sort20": ("Match first field, sort by second, take 20", lambda r: find({"group": r.randrange(1000)}, [("created", -1)], 20)),
   "eq_sort_rev": ("The same, sorted the other way", lambda r: find({"group": r.randrange(1000)}, [("created", 1)], 20)),
   "eq_range": ("Match first field, range on second (about 100)", lambda r: (lambda a: find({"group": r.randrange(1000), "created": {"$gte": a, "$lt": a + datetime.timedelta(seconds=3 * N)}}, [("created", -1)]))(date(r, 0, .9))),
   "skip500": ("Paging: match, sort, skip 500, take 20", lambda r: find({"group": r.randrange(1000)}, [("created", -1)], 20, 500)),
   "count1k": ("Count one value of the first field (about 1,000)", lambda r: count({"group": r.randrange(1000)})),
   "covered1k": ("Answer from the index alone, about 1,000 rows", lambda r: find({"group": r.randrange(1000)}, [("created", -1)], proj={"_id": 0, "group": 1, "created": 1}))}),
 "compound3": ([("status", 1), ("city", 1), ("amount", -1)], {}, {
   "eq2_sort20": ("Match two fields, sort by third, take 20", lambda r: find({"status": r.choice(STATUS), "city": f"city{r.randrange(500):03d}"}, [("amount", -1)], 20)),
   "eq_in_sort20": ("Match one, any of 3 values of the second, sort by third, take 20", lambda r: find({"status": r.choice(STATUS), "city": {"$in": [f"city{x:03d}" for x in r.sample(range(500), 3)]}}, [("amount", -1)], 20)),
   "eq2_range": ("Match two fields, range on third (about 40)", lambda r: (lambda a: find({"status": r.choice(STATUS), "city": f"city{r.randrange(500):03d}", "amount": {"$gte": a, "$lt": a + 10_000}}))(r.uniform(0, 90_000))),
   "nofirst": ("Match only the second field (about 2,000, counted)", lambda r: count({"city": f"city{r.randrange(500):03d}"}), 100, 1)}),
 "string": ([("city", 1)], {}, {
   "count2k": ("Count one of 500 values (about 2,000)", lambda r: count({"city": f"city{r.randrange(500):03d}"})),
   "distinct": ("List the 500 distinct values", lambda r: {"distinct": "docs", "key": "city"}, 1)}),
 "array": ([("tags", 1)], {}, {
   "one": ("Documents with a tag, 20 by _id (of about 2,000)", lambda r: find({"tags": f"tag{r.randrange(2000):04d}"}, [("_id", 1)], 20)),
   "all2": ("Documents with both of two tags", lambda r: find({"tags": {"$all": doc(I(r))["tags"][:2]}})),
   "count_in3": ("Count documents with any of 3 tags (about 6,000)", lambda r: count({"tags": {"$in": [f"tag{x:04d}" for x in r.sample(range(2000), 3)]}}))}),
 "array_compound": ([("items.sku", 1), ("items.qty", 1)], {}, {
   "sku": ("Orders with an item (about 150)", lambda r: find({"items.sku": f"sku{r.randrange(20000):05d}"})),
   "elem": ("Orders with 90 or more of an item ($elemMatch)", lambda r: find({"items": {"$elemMatch": {"sku": f"sku{r.randrange(20000):05d}", "qty": {"$gte": 90}}}}))}),
 "unique": ([("email", 1)], {"unique": True}, {
   "exact": ("Exact match (1 document)", lambda r: find({"email": email(I(r))}, limit=1)),
   "in20": ("20 values with $in", lambda r: find({"email": {"$in": [email(I(r)) for _ in range(20)]}})),
   "prefix": ("Starts with (regular expression, about 100)", lambda r: find({"email": {"$regex": "^" + email(I(r))[:9]}}))}),
 "sparse": ([("nick", 1)], {"sparse": True}, {
   "exact": ("Exact match", lambda r: find({"nick": f"nick{r.randrange(1_000_000):06d}"})),
   "exists20": ("Has the field, first 20 in order", lambda r: find({"nick": {"$exists": True, "$gte": f"nick{r.randrange(990_000):06d}"}}, [("nick", 1)], 20))}),
 "partial": ([("amount", 1)], {"partialFilterExpression": {"status": "open"}}, {
   "range": ("Range within the indexed part (about 100)", lambda r: (lambda a: find({"status": "open", "amount": {"$gte": a, "$lt": a + 50}}))(r.uniform(0, 99_000))),
   "top20": ("Highest 20 within the indexed part", lambda r: find({"status": "open"}, [("amount", -1)], 20))}),
 "hashed": ([("token", "hashed")], {}, {"exact": ("Exact match", lambda r: find({"token": token(I(r) * 3)}))}),
 "wildcard": ([("attrs.$**", 1)], {}, {
   "exact": ("Exact match on one of the fields (about 500, first 20 by _id)", lambda r: find({"attrs.color": r.choice(COLORS)}, [("_id", 1)], 20)),
   "range": ("Range on another field (about 100)", lambda r: (lambda a: find({"attrs.size": {"$gte": a, "$lt": a + 10}}))(r.randrange(99_000)))}),
 "text": ([("title", "text")], {}, {
   "count": ("Count documents with a word (about 1,600)", lambda r: count({"$text": {"$search": r.choice(WORDS)}})),
   "score20": ("Any of two words, best 20 by score", lambda r: find({"$text": {"$search": " ".join(r.sample(WORDS, 2))}}, [("s", {"$meta": "textScore"})], 20, proj={"s": {"$meta": "textScore"}})),
   "phrase": ("A phrase of two words", lambda r: find({"$text": {"$search": '"' + " ".join(doc(I(r))["title"].split()[:2]) + '"'}}))}),
 "geo_sphere": ([("loc", "2dsphere")], {}, {
   "near20": ("Nearest 20", lambda r: find({"loc": {"$near": {"$geometry": {"type": "Point", "coordinates": pt(r)}}}}, limit=20)),
   "within": ("Within 100 km", lambda r: find({"loc": ball(r, 100)})),
   "polygon": ("Inside a rectangle of 2 by 2 degrees", lambda r: (lambda p: find({"loc": {"$geoWithin": {"$geometry": {"type": "Polygon", "coordinates": [[p, [p[0] + 2, p[1]], [p[0] + 2, p[1] + 2], [p[0], p[1] + 2], p]]}}}}))(pt(r)))}),
 "geo_flat": ([("pos", "2d")], {}, {
   "near20": ("Nearest 20", lambda r: find({"pos": {"$near": pt(r)}}, limit=20)),
   "box": ("Inside a box of 2 by 2", lambda r: (lambda p: find({"pos": {"$geoWithin": {"$box": [p, [p[0] + 2, p[1] + 2]]}}}))(pt(r)))}),
 "ttl": ([("expires", 1)], {"expireAfterSeconds": 0}, {
   "range": ("Range of dates (about 100)", lambda r: (lambda a: find({"expires": {"$gte": a, "$lt": a + datetime.timedelta(seconds=10_000)}}))(FAR + datetime.timedelta(seconds=r.randrange(99_000_000))))}),
 "collation": ([("name", 1)], {"collation": CI}, {
   "exact": ("Exact match, any case (about 1)", lambda r: find({"name": doc(I(r))["name"].lower()}, collation=CI)),
   "keyset": ("Sorted, any case: next 20 after a value", lambda r: find({"name": {"$gt": r.choice(FIRST)}}, [("name", 1)], 20, collation=CI))}),
}
CUMULATIVE = ["single", "compound", "unique", "array", "string", "ttl", "compound3", "hashed"]
def requests(idx, q):
    t = INDEXES[idx][2][q]; n = t[2] if len(t) > 2 else 500; r = random.Random(f"{idx}.{q}"); return [t[1](r) for _ in range(n)]
def conns(idx, q): t = INDEXES[idx][2][q]; return t[3] if len(t) > 3 else 64
def _load(a): return b"".join(ins("docs", range(x, x + 1000)) for x in range(a, a + 20_000, 1000))
def _small(a): return b"".join(ins("w", range(x, x + 1000)) for x in range(a, a + 10_000, 1000))
def _ops(a):
    kind, c, i, v = a
    return b"".join(ins(c, [j]) if kind == "ins" else upd(c, j, v) if kind == "upd" else inc(c, j) if kind == "inc" else dele(c, j) for j in i)
def chunks(kind, c, ids, v=0): return [(kind, c, ids[k:k + 4000], v) for k in range(0, len(ids), 4000)]
if __name__ == "__main__":
    out = sys.argv[1]; os.makedirs(out, exist_ok=True)
    def save(name, parts):
        with open(f"{out}/{name}.msg", "wb") as f: f.writelines(parts)
    with Pool(4) as p:
        save("load", p.imap(_load, range(0, N, 20_000))); save("small", p.imap(_small, range(0, SMALL, 10_000)))
        new = lambda k: range(N + k * OPS, N + (k + 1) * OPS)
        some = lambda n, seed: random.Random(seed).sample(range(n), OPS)
        for k in range(len(LEVELS)):
            save(f"ins{k}", p.imap(_ops, chunks("ins", "docs", new(k)))); save(f"upd{k}", p.imap(_ops, chunks("upd", "docs", some(N, k), k + 1))); save(f"inc{k}", p.imap(_ops, chunks("inc", "docs", some(N, 50 + k))))
        save("wins", p.imap(_ops, chunks("ins", "w", new(0)))); save("wupd", p.imap(_ops, chunks("upd", "w", some(SMALL, 90), 9))); save("wdel", p.imap(_ops, chunks("del", "w", some(SMALL, 91))))
    for i, (_, _, qs) in INDEXES.items():
        for q in qs: save(f"q.{i}.{q}", [msg(c) for c in requests(i, q)])

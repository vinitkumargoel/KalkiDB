"""corners.py [part of a name]: what ordinary use seldom meets: unusual readers of the playback log, scores in views, waiting readers. Compares both servers."""
import datetime as dt, sys, threading, time
from bson import Int64, Timestamp
from bson.son import SON
from pair import CLOCK, CODEC, Pair, client, show
from streaming import World, make_indexes, packed

p = Pair("vs_corners")
CASES = {}


def case(f): CASES[f.__name__.replace("_", " ")] = f; return f


class S:
    """One server; run() gives the reply without the server's clock, and next() goes on with a cursor."""
    def __init__(self, side): self.side, self.db, self.c, self.ses = side, side.db, side.c, side.c.start_session()

    def run(self, _db=None, **cmd):
        r = (self.c[_db] if _db else self.db).command(SON(cmd), session=self.ses, codec_options=CODEC, check=False)
        r = SON((k, v) for k, v in r.items() if k not in CLOCK)
        if "cursor" in r and r["cursor"].get("id"): self.last = r["cursor"]["id"]
        if "cursor" in r: r["cursor"].pop("id", None) if not r["cursor"].get("id") else r["cursor"].__setitem__("id", "open")
        if "errmsg" in r and hasattr(self, "last"): r["errmsg"] = r["errmsg"].replace(str(self.last), "ID")
        return r

    def next(self, coll="log", **k): return self.run(getMore=Int64(self.last), collection=coll, **k)

    def log(self, n=5, size=100_000, **o):
        self.db.drop_collection("log"); self.run(create="log", capped=True, size=size, **o)
        if n: self.run(insert="log", documents=[{"_id": i, "s": i % 3} for i in range(n)])


def ids(r): return r["cursor"].get("firstBatch", r["cursor"].get("nextBatch")) if "cursor" in r else r


@case
def options_of_a_tailable_find(s):
    s.log()
    out = []
    for o in ({"limit": 3}, {"limit": 3, "batchSize": 2}, {"skip": 3}, {"maxTimeMS": 500}, {"collation": {"locale": "de"}}, {"showRecordId": True}, {"returnKey": True}, {"noCursorTimeout": True}, {"allowPartialResults": True}, {"min": {"_id": 1}, "hint": {"_id": 1}}, {"hint": {"_id": 1}}, {"hint": "_id_"},
              {"readConcern": {"level": "majority"}}, {"readConcern": {"level": "snapshot"}}, {"readConcern": {"level": "linearizable"}}, {"singleBatch": True}, {"projection": {"s": {"$add": ["$s", 1]}}}, {"let": {"a": 1}, "filter": {"$expr": {"$gt": ["$s", "$$a"]}}}, {"sort": {}}, {"filter": {"$text": {"$search": "a"}}}, {"filter": {"_id": 3}}, {"filter": {"_id": {"$in": [1, 2]}}},
              {"$_requestResumeToken": True, "hint": {"$natural": 1}}, {"allowDiskUse": True}, {"rawData": True}, {"comment": "x"}, {"filter": {"$where": "this.s == 1"}}, {"filter": {"$nor": [{"s": 1}]}}):
        r = s.run(find="log", tailable=True, **o); out.append((str(o), r))
        if r.get("cursor", {}).get("id"): out.append(s.next()); s.run(insert="log", documents=[{"_id": f"{len(out)}", "s": 1}]); out.append(s.next()); s.run(delete="log", deletes=[{"q": {"_id": f"{len(out) - 1}"}, "limit": 1}])
    return out


@case
def tailable_where_it_does_not_belong(s):
    s.log(); s.db.drop_collection("plain"); s.db.plain.insert_one({"_id": 1}); s.db.drop_collection("v"); s.run(create="v", viewOn="log", pipeline=[])
    return [s.run(find=c, tailable=True, **o) for c in ("plain", "v", "none") for o in ({}, {"awaitData": True})] + [s.run(find="log", awaitData=True), s.run(explain={"find": "log", "tailable": True}).get("ok"), s.run(getMore=Int64(5), collection="log")]


@case
def time_limits_of_a_reader(s):
    s.log(3); out = []
    out.append(s.run(find="log", tailable=True)); out.append(s.next(maxTimeMS=100))
    out.append(s.run(find="log", tailable=True, awaitData=True)); t = time.time(); out.append(s.next(maxTimeMS=300)); out.append(.25 < time.time() - t < .6)
    t = time.time(); out.append(s.next()); out.append(.8 < time.time() - t < 1.5)
    out.append(s.run(find="log", tailable=True, awaitData=True, maxTimeMS=200)); t = time.time(); out.append(s.next(maxTimeMS=500)); out.append(.4 < time.time() - t < .8)
    return out


def waiting(s, f, wait=3000, filt=None, before=None):
    """What a reader that waits gets when f happens after 0.3 s, and whether it got it at once."""
    if before is None: s.log(3)
    s.run(find="log", tailable=True, awaitData=True, filter=filt or {})
    other = client(s.side.c._topology_settings and URIS[s.side.name])
    t = threading.Timer(.3, lambda: f(other[s.db.name])); t.start(); a = time.time(); r = s.next(maxTimeMS=wait); took = time.time() - a; t.join()
    return [r, "at once" if took < .6 else "waited" if took < wait / 1000 + .5 else "too long"]


import pair
URIS = {"mongodb": pair.MONGODB, "kalkidb": pair.KALKIDB}


@case
def a_waiting_reader_and_an_insert(s): return waiting(s, lambda d: d.log.insert_one({"_id": 9}))
@case
def a_waiting_reader_and_an_insert_it_does_not_want(s): return waiting(s, lambda d: d.log.insert_one({"_id": 9}), 900, {"_id": {"$lt": 5}})
@case
def a_waiting_reader_and_a_drop(s): return str(waiting(s, lambda d: d.log.drop())[0].get("code")) + waiting(s, lambda d: d.log.drop())[1]
@case
def a_waiting_reader_and_a_rename(s): s.db.drop_collection("log9"); return waiting(s, lambda d: d.log.rename("log9"), 900)
@case
def a_waiting_reader_and_killCursors(s):
    s.log(3); s.run(find="log", tailable=True, awaitData=True); cid = s.last; o = client(URIS[s.side.name]); got = []
    t = threading.Timer(.3, lambda: got.append(o[s.db.name].command("killCursors", "log", cursors=[Int64(cid)])["cursorsKilled"] == [cid])); t.start(); a = time.time(); r = s.next(maxTimeMS=2000); t.join()
    return [r.get("code"), time.time() - a < .7, got]
@case
def a_waiting_reader_and_collMod(s): return waiting(s, lambda d: (d.command("collMod", "log", cappedSize=50_000), time.sleep(.1), d.log.insert_one({"_id": 9})), 900)
@case
def a_waiting_reader_and_an_index(s): return waiting(s, lambda d: (d.log.create_index("s"), d.log.insert_one({"_id": 9})), 900)
@case
def a_waiting_reader_and_update(s): return waiting(s, lambda d: d.log.update_one({"_id": 2}, {"$set": {"s": 7}}), 900)
@case
def a_waiting_reader_that_is_overrun(s): return waiting(s, lambda d: d.log.insert_many([{"_id": 100 + i, "p": "x" * 900} for i in range(20)]), 2000, before=s.log(3, 4096))[0].get("code")


@case
def a_reader_whose_last_document_is_deleted(s):
    s.log(5); s.run(find="log", tailable=True); s.run(delete="log", deletes=[{"q": {"_id": 4}, "limit": 1}]); s.run(insert="log", documents=[{"_id": 5}]); return s.next()
@case
def a_reader_and_everything_deleted(s):
    s.log(5); s.run(find="log", tailable=True); s.run(delete="log", deletes=[{"q": {}, "limit": 0}]); a = s.next(); s.run(insert="log", documents=[{"_id": 5}]); return [a, s.next()]
@case
def a_reader_of_an_index_scan(s):
    s.log(5); s.run(createIndexes="log", indexes=[{"key": {"s": 1}, "name": "s"}]); a = s.run(find="log", tailable=True, filter={"s": 1}); s.run(insert="log", documents=[{"_id": 9, "s": 1}]); return [a, s.next()]


@case
def creating_capped_collections(s):
    out = []
    for o in ({"capped": True}, {"capped": True, "size": 0}, {"capped": True, "size": 1}, {"capped": True, "size": 4096.7}, {"capped": True, "size": -1}, {"capped": True, "size": 5000, "max": 0}, {"capped": True, "size": 5000, "max": -4}, {"capped": True, "size": 5000, "max": 2**31}, {"size": 5000}, {"max": 5}, {"capped": False, "size": 5000}, {"capped": True, "max": 5},
              {"capped": True, "size": 5000, "timeseries": {"timeField": "t"}}, {"capped": True, "size": 5000, "clusteredIndex": {"key": {"_id": 1}, "unique": True}}, {"capped": True, "size": 5000, "expireAfterSeconds": 5}, {"capped": True, "size": 5000, "changeStreamPreAndPostImages": {"enabled": True}}, {"capped": True, "size": 5000, "validator": {"a": 1}, "validationAction": "warn"},
              {"capped": True, "size": 5000, "collation": {"locale": "de"}}, {"capped": True, "size": 2**50}, {"capped": True, "size": 2**51}, {"capped": 1, "size": 5000}, {"capped": True, "size": "5000"}):
        s.db.drop_collection("k"); out.append((str(o), s.run(create="k", **o), [{k: v for k, v in x["options"].items()} for x in s.db.list_collections(filter={"name": "k"})]))
    return out


@case
def writing_from_pipelines_into_the_log(s):
    s.log(0, 4096); s.db.drop_collection("src"); s.db.src.insert_many([{"_id": i, "p": "x" * 300} for i in range(30)])
    out = [s.run(aggregate="src", pipeline=[{"$sort": {"_id": 1}}, {x: "log"}], cursor={}) for x in ("$merge", "$out")]
    return out + [s.run(find="log", projection={"_id": 1}), [x["options"] for x in s.db.list_collections(filter={"name": "log"})]]


@case
def refused_or_not_on_the_log(s):
    s.log(5)
    out = [s.run(renameCollection="vs_corners.log", to="vs_other.log", _db="admin"), s.run(find="log", tailable=True)]
    s.log(5)
    out += [s.run(collMod="log", changeStreamPreAndPostImages={"enabled": True}), s.run(collMod="log", expireAfterSeconds=5), s.run(collMod="log", cappedSize="5"), s.run(collMod="log", cappedMax=1.5), s.run(collMod="src", cappedMax=5), s.run(convertToCapped="log"), s.run(convertToCapped="log", size=0), s.run(convertToCapped="none", size=5000),
            s.run(convertToCapped="log", size=5000, max=2), s.run(cloneCollectionAsCapped="log", toCollection="log", size=5000), s.run(cloneCollectionAsCapped="none", toCollection="z", size=5000), s.run(compact="log", force=True).get("code"), s.run(delete="log", deletes=[{"q": {}, "limit": 0}]), s.run(update="log", updates=[{"q": {"_id": 1}, "u": {"_id": 1, "long": "x" * 6000}}])]
    return out


@case
def the_log_in_a_snapshot(s):
    s.log(5, 4096); s.ses.start_transaction(); a = s.run(find="log"); s.db.log.insert_many([{"_id": 50 + i, "p": "x" * 900} for i in range(9)]); b = [s.run(find="log"), s.run(aggregate="log", pipeline=[{"$count": "n"}], cursor={}), s.run(find="log", sort={"$natural": -1}, limit=1), s.run(find="log", filter={"_id": 2})]
    s.ses.abort_transaction(); return [a, *b]


@case
def the_log_and_expiry(s):
    s.log(0); s.run(createIndexes="log", indexes=[{"key": {"t": 1}, "name": "t", "expireAfterSeconds": 0}]); s.c.admin.command("setParameter", 1, ttlMonitorSleepSecs=1)
    s.db.log.insert_many([{"_id": i, "t": dt.datetime(2020, 1, 1) if i < 3 else dt.datetime(2099, 1, 1)} for i in range(6)]); time.sleep(4); return s.run(find="log")


@case
def the_log_in_a_change_stream(s):
    s.log(0, 4096, max=3)
    with s.db.log.watch(full_document="updateLookup") as w:
        for i in range(6): s.db.log.insert_one({"_id": i})
        s.db.log.delete_one({"_id": 4}); s.db.log.update_one({"_id": 5}, {"$set": {"a": 1}}); s.run(collMod="log", cappedMax=2); s.db.log.insert_one({"_id": 7}); out = []
        w._max = 0
        end = time.time() + 2
        while time.time() < end:
            e = w.try_next()
            if e: out.append([e["operationType"], e.get("documentKey"), e.get("fullDocument")])
    return out


@case
def resuming_a_scan_of_the_log(s):
    s.log(9); r = s.run(find="log", hint={"$natural": 1}, batchSize=3, **{"$_requestResumeToken": True}); tok = r["cursor"].get("postBatchResumeToken")
    a = s.run(find="log", hint={"$natural": 1}, **{"$_requestResumeToken": True, "$_resumeAfter": tok}); s.run(delete="log", deletes=[{"q": {"_id": 2}, "limit": 1}]); b = s.run(find="log", hint={"$natural": 1}, **{"$_requestResumeToken": True, "$_resumeAfter": tok})
    clean = lambda x: {**x, "cursor": {k: v for k, v in x["cursor"].items() if k != "postBatchResumeToken"}} if "cursor" in x else x
    return [clean(r), sorted(tok or []), clean(a), clean(b)]


@case
def scores_in_views(s):
    out = []
    s.db.drop_collection("videos"); s.db.videos.insert_many([{"_id": i, "title": f"night {i}", "vec": [i, 1]} for i in range(4)]); s.db.videos.create_index([("title", "text")])
    sc = {"$score": {"score": {"$similarityCosine": [[1, 0], "$vec"]}, "normalization": "none"}}
    for n, pl in {"score": [sc], "scoreFusion": [{"$scoreFusion": {"input": {"pipelines": {"a": [sc]}, "normalization": "none"}}}], "rankFusion": [{"$rankFusion": {"input": {"pipelines": {"a": [{"$sort": {"_id": 1}}]}}}}], "score inside $lookup": [{"$lookup": {"from": "videos", "pipeline": [sc], "as": "x"}}], "score inside $unionWith": [{"$unionWith": {"coll": "videos", "pipeline": [sc]}}],
                  "score inside $facet": [{"$facet": {"a": [sc]}}], "text": [{"$match": {"$text": {"$search": "night"}}}], "sample": [{"$sample": {"size": 1}}], "changeStream": [{"$changeStream": {}}], "similarity": [{"$set": {"s": {"$similarityCosine": [[1, 0], "$vec"]}}}]}.items():
        s.db.drop_collection("v"); out.append((n, s.run(create="v", viewOn="videos", pipeline=pl)))
        s.db.drop_collection("v"); s.run(create="v", viewOn="videos", pipeline=[]); out.append((n, "collMod", s.run(collMod="v", viewOn="videos", pipeline=pl)))
    s.db.drop_collection("v"); s.run(create="v", viewOn="videos", pipeline=[{"$match": {"_id": {"$gt": 0}}}])
    for n, pl in {"score on a view": [sc, {"$set": {"x": {"$meta": "score"}}}], "scoreFusion on a view": [{"$scoreFusion": {"input": {"pipelines": {"a": [sc]}, "normalization": "none"}}}], "rankFusion on a view": [{"$rankFusion": {"input": {"pipelines": {"a": [{"$sort": {"_id": 1}}]}}}}], "text on a view": [{"$match": {"$text": {"$search": "night"}}}]}.items():
        out.append((n, s.run(aggregate="v", pipeline=pl, cursor={})))
    return out


@case
def fusion_with_odd_parts(s):
    out = []; ok = [{"$sort": {"_id": 1}}]
    for n, a in {"no pipelines": {}, "a name with a dot": {"a.b": ok}, "a name with $": {"$a": ok}, "an empty name": {"": ok}, "not ranked": {"a": [{"$match": {}}]}, "empty": {"a": []}, "project": {"a": ok + [{"$project": {"_id": 1}}]}, "limit": {"a": ok + [{"$skip": 1}, {"$limit": 1}]}, "sample": {"a": [{"$sample": {"size": 2}}]}, "geoNear": {"a": [{"$geoNear": {"near": [1, 1], "distanceField": "d"}}]}, "unionWith": {"a": ok + [{"$unionWith": "videos"}]},
                 "score then": {"a": [{"$score": {"score": "$_id", "normalization": "none"}}]}, "unknown stage": {"a": [{"$nope": 1}]}, "natural": {"a": [{"$sort": {"$natural": 1}}]}, "vectorSearch": {"a": [{"$vectorSearch": {"index": "v", "path": "vec", "queryVector": [1, 2], "numCandidates": 5, "limit": 2}}]}}.items():
        for st in ("$rankFusion", "$scoreFusion"):
            i = {"pipelines": a} | ({"normalization": "none"} if st == "$scoreFusion" else {})
            out.append((st, n, s.run(aggregate="videos", pipeline=[{st: {"input": i}}, {"$set": {"x": {"$meta": "score"}}}, {"$sort": {"_id": 1}}], cursor={})))
    for n, c in {"weights of others": {"weights": {"z": 1}}, "negative": {"weights": {"a": -1}}, "text": {"weights": {"a": "x"}}, "NaN": {"weights": {"a": float("nan")}}, "expression and weights": {"method": "expression", "expression": "$$a", "weights": {"a": 1}}, "expression missing": {"method": "expression"}, "expression without method": {"expression": 1}, "expression gives text": {"method": "expression", "expression": "x"}, "unknown method": {"method": "max"}, "$$a": {"method": "expression", "expression": {"$multiply": ["$$a", 2]}}}.items():
        for st in ("$rankFusion", "$scoreFusion"):
            i = {"pipelines": {"a": ok if st == "$rankFusion" else [{"$score": {"score": "$_id", "normalization": "none"}}]}} | ({"normalization": "none"} if st == "$scoreFusion" else {})
            out.append((st, n, s.run(aggregate="videos", pipeline=[{st: {"input": i, "combination": c, "scoreDetails": True}}, {"$set": {"x": {"$meta": "score"}, "d": {"$meta": "scoreDetails"}}}, {"$sort": {"_id": 1}}], cursor={})))
    return out


@case
def paid_twice_by_two_sessions(s):
    s.db.drop_collection("ledger"); s.db.ledger.create_index("key", unique=True); o = s.c.start_session(); s.ses.start_transaction(); o.start_transaction()
    a = s.run(insert="ledger", documents=[{"_id": 1, "key": "k"}])
    try: s.db.ledger.insert_one({"_id": 2, "key": "k"}, session=o); b = "both"
    except Exception as e: b = [e.code, sorted(e._error_labels)]
    s.ses.commit_transaction(); return [a, b]


if __name__ == "__main__":
    want = " ".join(sys.argv[1:]); bad = 0
    for n, f in CASES.items():
        if want not in n: continue
        res = []
        for side in (p.m, p.k):
            try: res.append(f(S(side)))
            except Exception as e: res.append(f"{type(e).__name__}: {e}"[:300])
        a, b = res
        pa, pb = [x if isinstance(x, list) else [x] for x in res]
        diff = [i for i in range(max(len(pa), len(pb))) if i >= len(pa) or i >= len(pb) or pair.plain(list(pa[i]) if isinstance(pa[i], tuple) else pa[i]) != pair.plain(list(pb[i]) if isinstance(pb[i], tuple) else pb[i])]
        print("same  " if not diff else "DIFFERS", n)
        for i in diff[:12]: print("    mongodb", show(pa[i] if i < len(pa) else "-", 420)); print("    kalkidb", show(pb[i] if i < len(pb) else "-", 420))
        bad += bool(diff)
    print(f"{bad} differ")

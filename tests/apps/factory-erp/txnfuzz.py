#!/usr/bin/env python3
"""Long transactions of random changes and reports: what a transaction wrote must show in everything it reads, by any index, join or group,
and must be gone when it is undone. A second session looks from outside. Both servers get the same, replies are compared.

    python3 txnfuzz.py mongodb://127.0.0.1:27101 mongodb://127.0.0.1:27102 --seconds 45 --seed 1
"""
import argparse, random, sys, time
from bson import SON, Decimal128, Int64
from pymongo import DeleteMany, DeleteOne, InsertOne, ReplaceOne, UpdateMany, UpdateOne
import setup
from base import *
from fuzz import Gen, history, near
from lockstep import Pair

class Changes(Gen):
    """Changes of orders as the screens of an ERP make them: nested lines, arrays with rules, upserts, moves between states."""
    def __init__(self, seed): super().__init__(seed); self.n = 0
    def order(self, i=None):
        r = self.r; self.n += 1
        return {"_id": i or f"N{self.n:06}", "cust": f"C{r.randrange(20):02}", "status": r.choice(["open", "part", "sent", "Done"]), "due": self.day(), "prio": r.choice([1, 2, 2.0, None, "high", Int64(3)]), "tags": r.sample(["a", "b", "c", "d"], r.randrange(4)), "total": dec(r.randrange(10 ** 6) / D(100)), "no": r.randrange(3000),
            "lines": [{"ln": k, "item": f"RAW{r.randrange(60):03}", "qty": r.choice([dec(r.randrange(100)), r.randrange(100), r.random() * 9]), "ship": [{"d": self.day(), "q": r.randrange(9)} for _ in range(r.randrange(3))]} for k in range(1, r.randrange(1, 6))], **({"ext": f"E{r.randrange(4000)}"} if r.random() < .5 else {})}
    def filt(self):
        r = self.r; f = lambda: r.choice([lambda: {"_id": f"N{r.randrange(1, self.n + 5):06}"}, lambda: {"_id": {"$in": [f"N{r.randrange(1, self.n + 5):06}" for _ in range(8)]}}, lambda: {"cust": f"C{r.randrange(20):02}"}, lambda: {"status": r.choice(["open", "part", {"$in": ["sent", "Done"]}, {"$ne": "open"}])}, lambda: {"no": {"$gte": (k := r.randrange(3000)), "$lt": k + 60}}, lambda: {"lines.item": f"RAW{r.randrange(60):03}"},
            lambda: {"lines": {"$elemMatch": {"item": {"$gte": f"RAW{r.randrange(60):03}"}, "qty": {"$gt": r.randrange(90)}}}}, lambda: {"lines.ship.q": {"$gt": 6}}, lambda: {"tags": r.choice(["a", ["a", "b"], {"$all": ["a", "c"]}, {"$size": 2}, []])}, lambda: {"prio": r.choice([2, None, {"$type": "string"}, {"$gt": 1}])}, lambda: {"due": {"$gte": self.day()}}, lambda: {"total": {"$lt": r.randrange(9000)}},
            lambda: {"ext": {"$exists": r.random() < .5}}, lambda: {"ext": f"E{r.randrange(4000)}"}, lambda: {"$expr": {"$gt": [{"$size": {"$cond": [{"$isArray": "$lines"}, "$lines", []]}}, 3]}}, lambda: {"$or": [{"no": {"$lt": 40}}, {"cust": "C03", "status": "open"}]}])()
        return {"$and": [f(), f()]} if r.random() < .4 else f()
    def upd(self):
        r = self.r
        return r.choice([lambda: ({"$set": {"status": r.choice(["open", "part", "sent"])}}, None), lambda: ({"$inc": {"lines.$[l].qty": 1}, "$set": {"lines.$[l].seen": True}}, [{"l.item": {"$lt": "RAW030"}}]), lambda: ({"$push": {"lines": {"$each": [{"ln": 9, "item": f"RAW{r.randrange(60):03}", "qty": dec(1), "ship": []}], "$sort": {"item": 1, "ln": 1}, "$slice": -6}}}, None),
            lambda: ({"$pull": {"lines": {"ln": {"$gt": 3}}}}, None), lambda: ({"$addToSet": {"tags": {"$each": ["d", "e"]}}, "$inc": {"no": r.randrange(-50, 50)}}, None), lambda: ({"$pullAll": {"tags": ["a", "e"]}}, None), lambda: ({"$pop": {"lines": r.choice([1, -1])}, "$currentDate": {}}, None), lambda: ({"$rename": {"ext": "old"}, "$min": {"total": dec("55.50")}}, None), lambda: ({"$mul": {"total": dec("1.077")}, "$max": {"no": 100}}, None),
            lambda: ({"$push": {"lines.$[l].ship.$[s].log": r.randrange(9)}}, [{"l.ln": {"$lte": 2}}, {"s.q": {"$gte": 4}}]), lambda: ([{"$set": {"total": {"$sum": {"$map": {"input": {"$cond": [{"$isArray": "$lines"}, "$lines", []]}, "in": {"$multiply": ["$$this.qty", 3]}}}}, "n": {"$size": {"$cond": [{"$isArray": "$lines"}, "$lines", []]}}}}, {"$unset": "old"}], None), lambda: ([{"$set": {"lines": {"$sortArray": {"input": {"$cond": [{"$isArray": "$lines"}, "$lines", []]}, "sortBy": {"qty": -1, "ln": 1}}}, "status": {"$cond": [{"$gt": ["$no", 1000]}, "part", "$status"]}}}], None),
            lambda: ({"$set": {"ext": f"E{r.randrange(4000)}"}}, None), lambda: ({"$unset": {"ext": "", "lines.0.ship": ""}}, None), lambda: ({"$set": {"lines.7.item": "RAW001"}}, None), lambda: ({"$set": {"a.b.c": self.n}, "$bit": {"flags": {"or": 5}}}, None)])()
    def change(self):
        """A function that makes one change, with what it is for the report."""
        r = self.r; k = r.randrange(11); f = self.filt(); u, af = self.upd(); d = self.order(); s = [("no", 1), ("_id", 1)]
        def g(what, h): return what, h
        if k == 0: ds = [self.order() for _ in range(r.randrange(1, 30))]; return g(["insertMany", ds[:2]], lambda c, s_: len(c.insert_many([dict(x) for x in ds], session=s_).inserted_ids))
        if k <= 3: return g(["updateMany", f, u, af], lambda c, s_: (lambda x: [x.matched_count, x.modified_count])(c.update_many(f, u, array_filters=af, session=s_)))
        if k == 4: return g(["deleteMany", f], lambda c, s_: c.delete_many({"$and": [f, {"no": {"$mod": [3, 0]}}]}, session=s_).deleted_count)
        if k == 5: after, p = r.random() < .5, r.choice([None, {"lines": {"$slice": 1}}, {"status": 1, "total": 1}, {"lines.item": 1, "x": {"$size": {"$ifNull": ["$tags", []]}}}]); return g(["findOneAndUpdate", f, u, af, after, p], lambda c, s_: c.find_one_and_update(f, u, array_filters=af, sort=s, return_document=after, projection=p, session=s_))
        if k == 6: return g(["findOneAndDelete", f], lambda c, s_: c.find_one_and_delete(f, sort=s, session=s_))
        if k == 7: i = f"N{r.randrange(1, self.n):06}"; d = self.order(i); return g(["replace", d], lambda c, s_: (lambda x: [x.matched_count, x.modified_count, x.upserted_id])(c.replace_one({"_id": i}, d, upsert=True, session=s_)))
        if k == 8: e_ = f"E{r.randrange(4000)}"; i = f"U{self.n}"; return g(["upsert", e_], lambda c, s_: (lambda x: [x.matched_count, x.upserted_id])(c.update_one({"ext": e_}, {"$setOnInsert": {"_id": i, "lines": [], "no": 7}, "$inc": {"hits": 1}}, upsert=True, session=s_)))
        ops = [InsertOne(self.order()), UpdateMany(self.filt(), {"$inc": {"no": 1}}), UpdateOne({"_id": f"N{r.randrange(1, self.n):06}"}, u, array_filters=af), DeleteOne({"_id": f"N{r.randrange(1, self.n):06}"}), ReplaceOne({"_id": f"N{r.randrange(1, self.n):06}"}, {"no": 5, "ext": f"E{r.randrange(4000)}"})]; r.shuffle(ops); o = r.random() < .5
        return g(["bulk", str(ops), o], lambda c, s_: (lambda x: [x.inserted_count, x.matched_count, x.modified_count, x.deleted_count])(c.bulk_write([type(x)({**x._doc}) if isinstance(x, InsertOne) else x for x in ops], ordered=o, session=s_)))
    def look(self):
        """A read of the changed orders in one of many ways."""
        r = self.r; f = self.filt(); st = SON([(r.choice(["no", "due", "cust", "total", "prio", "status"]), r.choice([1, -1])), ("_id", 1)]); S = {"$sort": {"_id": 1}}
        k = r.randrange(9)
        if k == 0: return ["find", f, st], lambda c, s: list(c.find(f, session=s).sort(list(st.items())).skip(r_).limit(40)) if (r_ := 3) else None
        if k == 1: return ["count", f], lambda c, s: c.count_documents(f, session=s)
        if k == 2: key = r.choice(["cust", "lines.item", "tags", "prio", "ext", "status"]); return ["distinct", key, f], lambda c, s: sorted(map(repr, (float(x) if isinstance(x, (int, float)) else x for x in c.distinct(key, f, session=s))))
        p = [{"$match": f}] + r.choice([lambda: [{"$group": {"_id": r.choice(["$cust", "$status", {"$month": "$due"}, "$prio"]), "n": {"$sum": 1}, "t": {"$sum": "$total"}, "no": {"$max": "$no"}}}, S], lambda: [{"$unwind": "$lines"}, {"$group": {"_id": "$lines.item", "q": {"$sum": "$lines.qty"}, "n": {"$sum": 1}, "s": {"$sum": {"$size": {"$cond": [{"$isArray": "$lines.ship"}, "$lines.ship", []]}}}}}, S],
            lambda: [{"$lookup": {"from": "orders", "localField": "cust", "foreignField": "cust", "pipeline": [{"$match": {"status": "open"}}, {"$sort": {"no": 1, "_id": 1}}, {"$limit": 2}, {"$project": {"no": 1}}], "as": "same"}}, {"$sort": {"_id": 1}}, {"$limit": 30}, {"$project": {"same": 1}}], lambda: [{"$sort": st}, {"$limit": 25}, {"$project": {"no": 1, "prio": 1}}],
            lambda: [{"$lookup": {"from": "orders", "let": {"n": "$no"}, "pipeline": [{"$match": {"$expr": {"$and": [{"$gt": ["$no", "$$n"]}, {"$lt": ["$no", {"$add": ["$$n", 5]}]}]}}}, {"$count": "n"}], "as": "next"}}, S, {"$limit": 20}, {"$project": {"next": 1}}], lambda: [{"$setWindowFields": {"partitionBy": "$cust", "sortBy": {"_id": 1}, "output": {"run": {"$sum": "$total", "window": {"documents": ["unbounded", "current"]}}}}}, S, {"$limit": 50}, {"$project": {"run": 1}}],
            lambda: [{"$graphLookup": {"from": "orders", "startWith": "$no", "connectFromField": "no", "connectToField": "hits", "as": "g", "maxDepth": 1}}, S, {"$limit": 5}, {"$project": {"n": {"$size": "$g"}}}]])()
        h = r.choice([None, None, {"$natural": 1}]); return ["aggregate", p, h], lambda c, s: list(c.aggregate(p, session=s, **({"hint": h} if h else {}), **({"batchSize": 5} if k == 4 else {})))

def main():
    a = argparse.ArgumentParser(); a.add_argument("mongodb"); a.add_argument("kalkidb"); a.add_argument("--seconds", type=float, default=45); a.add_argument("--seed", type=int, default=1); a.add_argument("--rows", type=int, default=5000); a.add_argument("--out", default="/tmp/txnfuzz.jsonl"); a = a.parse_args()
    p = Pair([a.mongodb, a.kalkidb], 1, "/dev/null", f"txn{a.seed}"); out = open(a.out, "w"); g = Changes(a.seed); r = g.r; bad = Counter(); steps = 0
    first = [g.order() for _ in range(a.rows)]
    for x in first: x.pop("ext", None)
    def fill(e):
        e.client.drop_database(e.db.name); c = e.db.orders; c.insert_many([dict(x) for x in first])
        c.create_indexes([IndexModel([("ext", 1)], unique=True, partialFilterExpression={"ext": {"$type": "string"}}), IndexModel([("cust", 1), ("status", 1), ("no", -1)]), IndexModel([("no", 1)]), IndexModel([("lines.item", 1), ("lines.qty", 1)]), IndexModel([("tags", 1)]), IndexModel([("due", 1)], sparse=True), IndexModel([("hits", 1)])])
        e.sess = e.client.start_session()
    from pymongo import IndexModel
    list(p.pool.map(fill, p.e))
    def both(what, f):
        """What went differently, but for ends of sums; of errors the code is compared."""
        def go(e):
            try: return f(e)
            except PyMongoError as x: d = getattr(x, "details", None) or {}; return {"error": type(x).__name__, "code": getattr(x, "code", None), "writeErrors": [[w.get("index"), w.get("code")] for w in d.get("writeErrors", [])], "text": str(x)[:300]}
        x, y = p.pool.map(go, p.e); nonlocal steps; steps += 1
        if isinstance(x, dict) and isinstance(y, dict) and "error" in x and "error" in y: same = {**x, "text": 0} == {**y, "text": 0}
        else: same = near(x, y)
        if not same:
            bad[what[0]] += 1
            from bson import json_util
            if sum(bad.values()) < 30: out.write(json_util.dumps({"what": f"step {steps} {what[0]}", "kind": "rows", "command": {"x": what}, "mongodb": x, "kalkidb": y}) + "\n"); out.flush()
        return x, same
    end = time.time() + a.seconds; txns = Counter()
    while time.time() < end and sum(bad.values()) < 30:
        inside = r.random() < .8
        if inside: list(p.pool.map(lambda e: e.sess.start_transaction(ReadConcern("snapshot")), p.e))
        dead = False
        for _ in range(r.randrange(3, 40)):
            if r.random() < .5: what, f = g.change()
            else: what, f = g.look()
            x, ok = both([("txn " if inside else "") + what[0]] + what[1:], lambda e: f(e.db.orders, e.sess if inside else None))
            if inside and r.random() < .15: what, f2 = g.look(); both(["outside " + what[0]] + what[1:], lambda e: f2(e.db.orders, None))
            if not ok or isinstance(x, dict) and "error" in x:
                if inside: dead = True; break
                # an updateMany that fails has changed the documents it came to first, and each server has its own order: begin again alike
                txns["alike again"] += 1; ds = list(p.e[0].db.orders.find()); p.e[1].db.orders.delete_many({}); p.e[1].db.orders.insert_many(ds)
        if inside:
            keep = not dead and r.random() < .6; txns["kept" if keep else "undone"] += 1
            both(["commit" if keep else "abort"], lambda e: e.sess.commit_transaction() if keep else e.sess.abort_transaction())
        if r.random() < .1: both(["all"], lambda e: list(e.db.orders.find().sort("_id", 1)))
    both(["all"], lambda e: list(e.db.orders.find().sort("_id", 1))); v = p.e[1].db.command("validate", "orders", full=True)
    print(f"seed {a.seed}: {steps:,} steps in {dict(txns)} (transactions kept, undone, and failures outside of them); differences: {dict(bad) or 'none'}; validate: {v['valid']}"); sys.exit(bool(bad))
if __name__ == "__main__": main()

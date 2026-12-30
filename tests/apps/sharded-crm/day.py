"""One fixed history of a CRM, the same steps on both: every answer, every document and every change event is compared.

python3 day.py [seed] [steps] [--show N] [--times]
"""
import argparse, copy, datetime, random, sys, threading, time
import bson
from bson import Decimal128, Int64, MinKey, MaxKey
from bson.son import SON
from pymongo import ReturnDocument, InsertOne, UpdateOne, UpdateMany, DeleteOne, DeleteMany, ReplaceOne, WriteConcern, ReadPreference
from pymongo.read_concern import ReadConcern
from pymongo.errors import PyMongoError
import servers, crm, pair as lib
from pair import Pair, layout, plain

A = argparse.ArgumentParser(); A.add_argument("seed", type=int, nargs="?", default=1); A.add_argument("steps", type=int, nargs="?", default=1500)
A.add_argument("--show", type=int, default=12); A.add_argument("--times", action="store_true"); A.add_argument("--uris", nargs=2)

class Day:
    def __init__(self, clients, seed, name="crm"):
        self.p, self.data, self.R, self.name = Pair(clients), crm.Data(seed), random.Random(seed * 7 + 1), name
        self.moves = 0
    def go(self, what, fn, **kw): return self.p.do(what, lambda c: fn(c[self.name]), **kw)
    def txn(self, what, fn, **kw):
        def run(c):
            with c.start_session() as s:
                return s.with_transaction(lambda s: fn(c[self.name], s), read_concern=ReadConcern(kw.get("rc", "snapshot")), write_concern=WriteConcern("majority"))
        return self.p.do(what, run, note=kw.get("note"), sort=kw.get("sort", False))
    def setup(self):
        docs = crm.fill(self.data)
        list(self.p.pool.map(lambda n: crm.create(self.p.c[n], self.name), lib.NAMES))
        for coll, d in docs.items(): self.go(f"import {coll}", lambda db: len(db[coll].insert_many(copy.deepcopy(d), ordered=False).inserted_ids))
        self.go("view", lambda db: db.create_collection("pipeline", viewOn="deals", pipeline=[{"$match": {"stage": {"$nin": ["won", "lost"]}}}, {"$lookup": {"from": "accounts", "localField": "account", "foreignField": "_id", "as": "acc"}}, {"$set": {"acc": {"$first": "$acc.name"}}}]).name)
        for coll in docs:
            if coll != "emails": self.compare_layout(coll)
    def compare_layout(self, coll): self.p.do(f"layout of {coll}", lambda c: layout(c, f"{self.name}.{coll}" if coll != "emails" or c.config.collections.find_one({"_id": f"{self.name}.{coll}"}) else f"{self.name}.system.buckets.{coll}"))
    # --- writes
    def w_new_account(self):
        x = self.data.account(); self.go("new account", lambda db: db.accounts.insert_one(copy.deepcopy(x)).inserted_id)
    def w_new_deal(self):
        d = self.data.deal(); v = self.data.activity(d)
        def f(db, s):
            db.deals.insert_one(copy.deepcopy(d), session=s); db.activities.insert_one(copy.deepcopy(v), session=s)
            r = db.accounts.update_one({"_id": d["account"]}, {"$inc": {"open": 1}, "$set": {"last": d["_id"]}}, session=s)
            return [r.matched_count, r.modified_count, db.deals.count_documents({"account": d["account"]}, session=s)]
        self.txn("new deal in a transaction", f, note=d["_id"])
    def w_stage(self):
        d, st = self.R.choice(self.data.deals), self.R.choice(crm.STAGES); at = self.data.day()
        up = [{"$set": {"history": {"$concatArrays": ["$history", [{"from": "$stage", "to": st, "at": at}]]}, "stage": st, "v": {"$add": ["$v", 1]}, "total": {"$sum": {"$map": {"input": "$lines", "in": {"$multiply": ["$$this.qty", "$$this.price"]}}}}}}]
        q = {"_id": d["_id"], **self.R.choice([{}, {"tenant": d["tenant"]}, {"stage": {"$ne": st}}])}
        self.go("change a stage", lambda db: db.deals.find_one_and_update(q, up, return_document=ReturnDocument.AFTER, projection=self.R0.choice([None, {"history": {"$slice": -1}, "lines": 0}])), note=(q, st), order=True)
    def w_region(self):
        a, z = self.R.choice(self.data.accounts), self.R.choice(list(crm.ZONES) + ["ZZ", None])
        how = self.R.randrange(6); q = {"_id": a["_id"]} if self.R.random() < .5 else {"_id": a["_id"], "tenant": a["tenant"], "region": a["region"]}
        def f(db):
            c = db.accounts
            if how == 0: return c.update_one(q, {"$set": {"region": z}, "$inc": {"moved": 1}}).raw_result.get("nModified")
            if how == 1: return c.find_one_and_update(q, {"$set": {"region": z}}, return_document=ReturnDocument.AFTER)
            if how == 2: return c.update_one(q, [{"$set": {"region": z, "was": "$region"}}]).raw_result.get("nModified")
            if how == 3: return c.update_many(q, {"$set": {"region": z}}).raw_result.get("nModified")
            if how == 4:
                r = c.bulk_write([UpdateOne(q, {"$set": {"region": z}}), UpdateOne({"_id": a["_id"]}, {"$inc": {"moved": 1}})], ordered=True).bulk_api_result
                return {k: r[k] for k in ("nMatched", "nModified")}
            return c.find_one_and_replace(q, {"region": z, "tenant": a["tenant"], "name": "replaced", "size": 1, "at": a["at"]}, return_document=ReturnDocument.AFTER)
        self.go(f"account to another region ({how})", f, note=(q, z))
        if how != 3: a["region"] = z
    def w_region_txn(self):
        a, z = self.R.choice(self.data.accounts), self.R.choice(list(crm.ZONES)); a["region"] = z; stop = self.R.random() < .2
        def f(db, s):
            r = db.accounts.find_one_and_update({"_id": a["_id"]}, {"$set": {"region": z}}, session=s, return_document=ReturnDocument.AFTER)
            seen = [d["region"] for d in db.accounts.find({"_id": a["_id"]}, session=s)]
            n = db.deals.update_many({"account": a["_id"]}, {"$set": {"region": z}}, session=s).modified_count
            g = list(db.accounts.aggregate([{"$match": {"tenant": a["tenant"]}}, {"$group": {"_id": "$region", "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}], session=s))
            if stop: s.abort_transaction()
            return [r, seen, n, g]
        self.txn("move an account in a transaction", f, note=(a["_id"], z, stop))
    def w_reassign(self):
        t = self.R.choice(self.data.tasks); o = f"u{self.R.randrange(12)}"; how = self.R.randrange(3)
        def f(db):
            if how == 0: return db.tasks.update_one({"_id": t["_id"], "tenant": t["tenant"]}, {"$set": {"owner": o}, "$push": {"notes": f"to {o}"}}).raw_result.get("nModified")
            if how == 1: return db.tasks.find_one_and_update({"_id": t["_id"]}, {"$set": {"owner": o, "due": t["due"] + datetime.timedelta(days=1)}}, projection={"owner": 1, "due": 1}, return_document=ReturnDocument.AFTER)
            return db.tasks.update_many({"_id": t["_id"]}, {"$set": {"done": True}, "$inc": {"prio": 1}}).modified_count
        self.go(f"give a task away ({how})", f, note=t["_id"])
    def w_claim(self):
        t = self.data.tenant(); o = f"u{self.R.randrange(12)}"; q = {"tenant": t, "done": False} if self.R.random() < .6 else {"done": False, "prio": {"$gte": 2}}
        self.go("claim the next task", lambda db: db.tasks.find_one_and_update(q, {"$set": {"done": True, "by": o}}, sort=[("prio", -1), ("due", 1), ("_id", 1)]), note=q)
    def w_merge_contacts(self):
        a, b = self.R.sample(self.data.contacts, 2)
        def f(db, s):
            y = db.contacts.find_one_and_delete({"_id": b["_id"]}, session=s)
            if not y: return "gone"
            r = db.contacts.update_one({"_id": a["_id"]}, {"$push": {"phones": {"$each": y.get("phones", []), "$slice": -5, "$sort": {"no": 1}}}, "$addToSet": {"merged": y["email"]}, "$max": {"seen": y["seen"]}}, session=s)
            n = db.contacts.update_many({"boss": b["_id"]}, {"$set": {"boss": a["_id"]}}, session=s).modified_count
            return [r.modified_count, n]
        self.txn("merge two contacts", f, note=(a["_id"], b["_id"]))
    def w_import(self):
        new = [self.data.contact() for _ in range(self.R.randrange(3, 30))]; old = self.R.sample(self.data.contacts, 3)
        ops = [InsertOne(copy.deepcopy(c)) for c in new]
        for o in old: ops.insert(self.R.randrange(len(ops)), InsertOne({**o, "_id": o["_id"] + "x"}))        # the same e-mail address again
        ordered = self.R.random() < .4
        self.go("import contacts, some twice", lambda db: plain(db.contacts.bulk_write(copy.deepcopy(ops), ordered=ordered).bulk_api_result), note=ordered)
    def w_bulk(self):
        R, ops = self.R, []
        for _ in range(R.randrange(2, 25)):
            d = R.choice(self.data.deals); one = {"_id": d["_id"]} if R.random() < .5 else {"_id": d["_id"], "tenant": d["tenant"]}
            ops.append(R.choice([lambda: UpdateOne(one, {"$inc": {"v": 1}}), lambda: UpdateMany({"account": d["account"]}, {"$push": {"lines": {"sku": "gift", "qty": 1, "price": 0}}}), lambda: DeleteOne(one),
                lambda: UpdateOne({"_id": d["_id"], "tenant": d["tenant"]}, {"$set": {"stage": "lead"}, "$setOnInsert": {"revived": True}}, upsert=True), lambda: ReplaceOne(one, {"tenant": d["tenant"], "account": d["account"], "stage": "won", "amount": 5, "owner": "u1", "lines": []}),
                lambda: UpdateOne(one, {"$set": {"lines.$[l].price": 1}}, array_filters=[{"l.qty": {"$gt": 4}}]), lambda: UpdateOne({"_id": d["_id"], "amount": {"$gt": 5}}, {"$mul": {"amount": 2}})])())
        ordered = R.random() < .5
        def f(db): r = plain(db.deals.bulk_write(ops, ordered=ordered).bulk_api_result); r["upserted"] = sorted(r["upserted"], key=str); return r
        self.go("bulk changes of deals", f, note=(ordered, ops))
    def w_client_bulk(self):
        R = self.R; d, t, c = R.choice(self.data.deals), R.choice(self.data.tasks), self.data.contact(); n = self.name
        ops = [UpdateOne({"_id": d["_id"], "tenant": d["tenant"]}, {"$inc": {"v": 1}}, namespace=f"{n}.deals"), InsertOne(copy.deepcopy(c), namespace=f"{n}.contacts"), UpdateOne({"_id": t["_id"]}, {"$set": {"owner": "u3"}}, namespace=f"{n}.tasks"),
               UpdateOne({"_id": "imports"}, {"$inc": {"n": 1}}, upsert=True, namespace=f"{n}.counters"), DeleteMany({"deal": d["_id"], "kind": "note"}, namespace=f"{n}.activities"), InsertOne({**c, "_id": c["_id"] + "again"}, namespace=f"{n}.contacts")]
        R.shuffle(ops); ordered = R.random() < .5
        def f(db):
            try: r = db.client.bulk_write(copy.deepcopy(ops), ordered=ordered, verbose_results=True)
            except Exception as e:
                if not hasattr(e, "partial_result"): raise
                r = e.partial_result; return [[(w["idx"], w["code"]) for w in e.write_errors], r.inserted_count, r.modified_count, r.deleted_count, r.upserted_count]
            return [r.inserted_count, r.modified_count, r.deleted_count, r.upserted_count, {k: v.modified_count for k, v in r.update_results.items()}]
        self.go("one bulkWrite over five collections", f, note=(ordered, ops))
    def w_upsert(self):
        R = self.R; t = R.choice(self.data.ids + ["new1", "new2"]); e = f"{R.choice('abz')}{R.randrange(40)}@up.example"
        q, u = R.choice([({"tenant": t, "email": e}, {"$set": {"name": "Up"}}), ({"email": e}, {"$set": {"name": "No tenant"}}), ({"tenant": t, "email": {"$in": [e]}}, {"$inc": {"n": 1}}), ({"tenant": t}, {"$setOnInsert": {"email": e}, "$inc": {"hits": 1}}), ({"tenant": t, "email": e, "n": 5}, [{"$set": {"n": 6, "name": "$email"}}])])
        many = R.random() < .3 and "email" in q; ident = {"_id": f"up-{t}-{e}"}
        def f(db):
            u2 = {**u, "$setOnInsert": {**u.get("$setOnInsert", {}), **ident}} if isinstance(u, dict) else [*u, {"$set": {"_id": {"$ifNull": ["$_id", ident["_id"]]}}}]
            r = (db.contacts.update_many if many else db.contacts.update_one)(q, u2, upsert=True); return [r.matched_count, r.modified_count, r.upserted_id]
        if q.keys() == {"tenant"}: q = {**q, "email": e}; u.pop("$setOnInsert")
        self.go("upsert a contact", f, note=(q, u, many))
    def w_delete(self):
        R = self.R; a = R.choice(self.data.accounts)
        q, coll = R.choice([({"account": a["_id"], "stage": "lost"}, "deals"), ({"tenant": a["tenant"], "seen": {"$lt": crm.T0 + datetime.timedelta(days=9)}}, "contacts"), ({"tenant": a["tenant"], "done": True, "prio": 0}, "tasks"), ({"_id": R.choice(self.data.activities)["_id"]}, "activities")])
        self.go(f"delete from {coll}", lambda db: db[coll].delete_many(q).deleted_count, note=q)
    def w_emails(self):
        d = [self.data.email() for _ in range(self.R.randrange(1, 60))]; self.go("e-mails arrive", lambda db: len(db.emails.insert_many(copy.deepcopy(d), ordered=False).inserted_ids))
    def w_emails_gone(self):
        t = self.data.tenant(); self.go("e-mails of a box are deleted", lambda db: db.emails.delete_many({"m.tenant": t, "m.box": "b1"}).deleted_count, note=t)
    def w_rollup(self):
        t = self.data.tenant(); when = self.R.choice(["merge", "replace", "keepExisting", [{"$set": {"n": {"$add": ["$n", "$$new.n"]}, "runs": {"$add": [{"$ifNull": ["$runs", 0]}, 1]}}}], "fail"])
        self.go("roll up into a sharded collection", lambda db: list(db.deals.aggregate([{"$match": {"tenant": t}}, {"$group": {"_id": {"t": "$tenant", "s": "$stage", "o": "$owner"}, "n": {"$sum": 1}, "sum": {"$sum": {"$toDecimal": "$amount"}}}}, {"$merge": {"into": "rollup", "whenMatched": when}}])), note=(t, when), codes_only=True)
        self.go("the roll-up", lambda db: list(db.rollup.find()), sort=True)
    def w_merge_back(self):
        t = self.data.tenant()
        self.go("merge figures into accounts", lambda db: list(db.deals.aggregate([{"$match": {"tenant": t}}, {"$group": {"_id": "$account", "won": {"$sum": {"$cond": [{"$eq": ["$stage", "won"]}, 1, 0]}}, "tenant": {"$first": "$tenant"}}}, {"$lookup": {"from": "accounts", "localField": "_id", "foreignField": "_id", "as": "a"}}, {"$unwind": "$a"}, {"$project": {"won": 1, "tenant": "$a.tenant", "region": "$a.region"}}, {"$merge": {"into": "accounts", "whenMatched": "merge", "whenNotMatched": "fail"}}])), note=t)
    def w_out(self):
        self.go("$out of a report", lambda db: list(db.tasks.aggregate([{"$match": {"done": False}}, {"$group": {"_id": "$owner", "n": {"$sum": 1}, "next": {"$min": "$due"}}}, {"$out": "open_tasks"}])))
        self.go("the report", lambda db: list(db.open_tasks.find()), sort=True)
    # --- reads
    def r_page(self):
        R = self.R; t = self.data.tenant(); coll = R.choice(["deals", "tasks", "contacts", "activities"]); q = R.choice([{"tenant": t}, {}, {"tenant": {"$in": [t, "big"]}}, {"tenant": {"$gte": t}}])
        by = {"deals": ["amount", "close", "stage", "lines.price"], "tasks": ["prio", "due", "owner"], "contacts": ["name", "phones.no", "email"], "activities": ["mins", "at"]}[coll]
        s = [(R.choice(by), R.choice([1, -1])), ("_id", R.choice([1, -1]))]; skip, lim, bs = R.choice([0, 0, 7, 100]), R.choice([5, 20, 0]), R.choice([None, 2, 50])
        col = R.choice([None, None, {"locale": "sv", "strength": 1}, {"locale": "en", "numericOrdering": True}])
        pr = R.choice([None, None, {"_id": 1, by[0]: 1}, {"history": 0, "text": 0}, {"k": {"$meta": "sortKey"}, "tenant": 1}])
        if col and pr and "k" in pr: pr = None
        def f(db):
            c = db[coll].find(q, pr).sort(s).skip(skip).limit(lim)
            if bs: c = c.batch_size(bs)
            if col: c = c.collation(col)
            return list(c)
        self.go(f"a sorted page of {coll}", f, note=(q, s, skip, lim, bs, col, pr), order=True)
    def r_board(self):
        t = self.data.tenant()
        self.go("pipeline board", lambda db: list(db.deals.aggregate([{"$match": {"tenant": t}}, {"$sort": {"amount": -1, "_id": 1}}, {"$group": {"_id": "$stage", "n": {"$sum": 1}, "sum": {"$sum": {"$toDecimal": "$amount"}}, "top": {"$firstN": {"input": {"id": "$_id", "a": "$amount"}, "n": 4}}, "owners": {"$addToSet": "$owner"}}}, {"$set": {"owners": {"$sortArray": {"input": "$owners", "sortBy": 1}}}}, {"$sort": {"_id": 1}}])), note=t)
    def r_forecast(self):
        self.go("forecast over all companies", lambda db: list(db.deals.aggregate([{"$match": {"close": {"$exists": True}}}, {"$group": {"_id": {"m": {"$dateTrunc": {"date": "$close", "unit": "month"}}, "t": "$tenant"}, "sum": {"$sum": {"$toDouble": "$amount"}}, "p90": {"$max": "$v"}}},
            {"$setWindowFields": {"partitionBy": "$_id.t", "sortBy": {"_id.m": 1}, "output": {"run": {"$sum": "$sum", "window": {"documents": ["unbounded", "current"]}}, "avg3": {"$avg": "$sum", "window": {"range": [-2, 0], "unit": "month"}}, "rank": {"$denseRank": {}}}}}, {"$sort": {"_id.t": 1, "_id.m": 1}}, {"$limit": 80}])))
    def r_account360(self):
        a = self.R.choice(self.data.accounts); t = a["tenant"]; q = self.R.choice([{"_id": a["_id"]}, {"tenant": t}, {"region": a["region"], "tenant": t}])
        self.go("everything about an account", lambda db: list(db.accounts.aggregate([{"$match": q}, {"$sort": {"_id": 1}}, {"$limit": 6},
            {"$lookup": {"from": "contacts", "localField": "_id", "foreignField": "account", "as": "people", "pipeline": [{"$sort": {"_id": 1}}, {"$project": {"email": 1, "name": 1}}]}},
            {"$lookup": {"from": "deals", "let": {"a": "$_id", "t": "$tenant"}, "as": "deals", "pipeline": [{"$match": {"$expr": {"$and": [{"$eq": ["$account", "$$a"]}, {"$eq": ["$tenant", "$$t"]}]}}}, {"$sort": {"_id": 1}}, {"$lookup": {"from": "activities", "localField": "_id", "foreignField": "deal", "as": "log", "pipeline": [{"$sort": {"at": -1, "_id": 1}}, {"$limit": 2}, {"$project": {"kind": 1, "at": 1}}]}}, {"$unset": ["history", "lines"]}]}},
            {"$graphLookup": {"from": "accounts", "startWith": "$parent", "connectFromField": "parent", "connectToField": "_id", "as": "above", "depthField": "d", "maxDepth": 6}}, {"$set": {"above": {"$sortArray": {"input": {"$map": {"input": "$above", "in": {"i": "$$this._id", "d": "$$this.d"}}}, "sortBy": {"d": 1}}}}}])), note=q)
    def r_products(self):
        t = self.data.tenant()
        self.go("sales by product", lambda db: list(db.deals.aggregate([{"$match": {"tenant": {"$gte": t}, "stage": "won"}}, {"$unwind": "$lines"}, {"$group": {"_id": "$lines.sku", "q": {"$sum": "$lines.qty"}, "v": {"$sum": {"$multiply": ["$lines.qty", "$lines.price"]}}}}, {"$lookup": {"from": "products", "localField": "_id", "foreignField": "_id", "as": "p"}}, {"$unwind": {"path": "$p", "preserveNullAndEmptyArrays": True}}, {"$sort": {"v": -1, "_id": 1}}])), note=t)
        self.go("products and who bought them", lambda db: list(db.products.aggregate([{"$lookup": {"from": "deals", "localField": "_id", "foreignField": "lines.sku", "as": "d"}}, {"$project": {"n": {"$size": "$d"}, "t": {"$sortArray": {"input": {"$setUnion": "$d.tenant"}, "sortBy": 1}}}}, {"$sort": {"n": -1, "_id": 1}}])))
    def r_search(self):
        q = {"$text": {"$search": self.R.choice(["renewal angry", "demo -lost", "\"budget Q3\"", "ecole strasse", "legal security champion"])}, **self.R.choice([{}, {"tenant": "big"}])}
        self.go("search activities", lambda db: list(db.activities.find(q, {"s": {"$meta": "textScore"}, "text": 1}).sort([("s", {"$meta": "textScore"}), ("_id", 1)]).limit(15)), note=q)
        x = self.R.uniform(-170, 170), self.R.uniform(-70, 70)
        self.go("accounts nearby", lambda db: list(db.accounts.aggregate([{"$geoNear": {"near": {"type": "Point", "coordinates": x}, "distanceField": "km", "key": "at", "distanceMultiplier": .001, "query": self.R0.choice([{}, {"region": "EU"}])}}, {"$limit": 9}, {"$project": {"km": {"$round": ["$km", 3]}, "name": 1}}])), note=x)
    def r_union(self):
        t = self.data.tenant()
        self.go("time line of a company", lambda db: list(db.activities.aggregate([{"$match": {"tenant": t}}, {"$project": {"at": 1, "what": "$kind"}}, {"$unionWith": {"coll": "tasks", "pipeline": [{"$match": {"tenant": t}}, {"$project": {"at": "$due", "what": "task"}}]}}, {"$unionWith": {"coll": "deals", "pipeline": [{"$match": {"tenant": t}}, {"$project": {"at": "$created", "what": "$stage"}}]}}, {"$sort": {"at": -1, "_id": 1}}, {"$skip": 5}, {"$limit": 40}])), note=t)
    def r_facet(self):
        self.go("dashboard", lambda db: list(db.tasks.aggregate([{"$match": {"prio": {"$gt": 0}}}, {"$facet": {"late": [{"$match": {"done": False}}, {"$sort": {"due": 1, "_id": 1}}, {"$limit": 5}], "by": [{"$sortByCount": "$owner"}, {"$sort": {"count": -1, "_id": 1}}], "b": [{"$bucketAuto": {"groupBy": "$due", "buckets": 4}}], "n": [{"$count": "n"}]}}])))
        self.go("the open pipeline (a view)", lambda db: list(db.pipeline.find({"tenant": self.data.ids[3]}, {"acc": 1, "stage": 1, "amount": 1}).sort([("acc", 1), ("_id", 1)])))
    def r_misc(self):
        R = self.R; t = self.data.tenant()
        self.go("distinct", lambda db: sorted(map(str, db.deals.distinct("owner", {"tenant": t}))))
        self.go("distinct over arrays", lambda db: sorted(map(str, db.accounts.distinct("tags"))))
        self.go("counts", lambda db: [db.accounts.count_documents({}), db.contacts.count_documents({"tenant": t}), db.command("count", "deals", query={"_id": {"$gt": ""}})["n"], db.command("count", "tasks", query={"done": True}, skip=3, limit=20)["n"]])
        self.go("e-mail by day", lambda db: list(db.emails.aggregate([{"$match": R0m(self, t)}, {"$group": {"_id": {"d": {"$dateTrunc": {"date": "$at", "unit": "day"}}, "b": "$m.box"}, "n": {"$sum": 1}, "b": {"$sum": "$bytes"}, "s": {"$avg": "$spam"}}}, {"$sort": {"_id": 1}}])), note=t)
        self.go("one snapshot", lambda db: snap(db, t), note=t)
    def r_window(self):
        self.go("ranking of the sellers", lambda db: list(db.deals.aggregate([{"$match": {"stage": "won"}}, {"$group": {"_id": {"o": "$owner", "t": "$tenant"}, "n": {"$sum": 1}, "med": {"$median": {"input": {"$toDouble": "$amount"}, "method": "approximate"}}}}, {"$project": {"med": 0}}, {"$setWindowFields": {"partitionBy": "$_id.t", "sortBy": {"n": -1}, "output": {"r": {"$rank": {}}, "share": {"$sum": "$n"}}}}, {"$sort": {"_id.t": 1, "r": 1, "_id.o": 1}}])))
    # --- administration, the same on both
    def a_move(self):
        R = self.R; coll = R.choice(["accounts", "contacts", "deals", "activities", "tasks", "rollup"]); self.moves += 1; r, to = R.random(), R.choice(list(servers.SHARDS))
        def f(c):
            ns = f"{self.name}.{coll}"; d = c.config.collections.find_one({"_id": ns}) or c.config.collections.find_one({"_id": f"{self.name}.system.buckets.{coll}"})
            ch = list(c.config.chunks.find({"uuid": d["uuid"]}).sort("min", 1)); x = ch[int(r * len(ch))]
            c.admin.command("moveChunk", ns, bounds=[x["min"], x["max"]], to=to, _waitForDelete=r < .3); return len(ch)
        self.p.do("move a chunk", f, note=(coll, r, to)); self.compare_layout(coll)
    def a_split(self):
        R = self.R; coll, at = R.choice([("contacts", {"tenant": self.data.tenant(), "email": R.choice("abcdefghijklmnop")}), ("tasks", {"tenant": self.data.tenant(), "owner": f"u{R.randrange(12)}", "due": self.data.day()}), ("deals", {"tenant": self.data.tenant(), "_id": Int64(R.randrange(-2**62, 2**62))}), ("activities", {"deal": Int64(R.randrange(-2**62, 2**62))}), ("accounts", {"region": R.choice(list(crm.ZONES)), "tenant": self.data.tenant(), "_id": R.choice(self.data.accounts)["_id"]})])
        self.p.do("split", lambda c: c.admin.command("split", f"{self.name}.{coll}", middle=at)["ok"], note=(coll, at)); self.compare_layout(coll)
    def a_merge(self):
        coll, sh = self.R.choice(["contacts", "tasks", "deals", "activities", "accounts"]), self.R.choice(list(servers.SHARDS))
        self.p.do("merge all chunks of a shard", lambda c: c.admin.command("mergeAllChunksOnShard", f"{self.name}.{coll}", shard=sh)["ok"], note=(coll, sh), codes_only=True)
    def a_index(self):
        R = self.R; coll, k = R.choice([("contacts", [("opt_in", 1), ("seen", -1)]), ("deals", [("owner", 1)]), ("tasks", [("notes", 1)])]); u = R.random() < .3
        self.go("create an index", lambda db: db[coll].create_index(k, name="extra", unique=u), note=(coll, k, u)); self.go("list indexes", lambda db: list(db[coll].list_indexes())); self.go("drop it", lambda db: db[coll].drop_index("extra"))
    def step(self):
        self.R0 = random.Random(1)
        r = self.R.random(); fam = "w_" if r < .55 else "r_" if r < .93 else "a_"
        getattr(self, self.R.choice([m for m in sorted(dir(self)) if m.startswith(fam)]))()
    def everything(self):
        for coll in ("tenants", "products", "accounts", "contacts", "deals", "activities", "tasks", "rollup", "counters", "open_tasks", "emails"):
            self.go(f"all of {coll}", lambda db: [({k: v for k, v in d.items() if k != "_id"} if coll == "emails" else d) for d in db[coll].find()], sort=True)
            self.go(f"validate {coll}", lambda db: {k: v for k, v in db.command("validate", coll).items() if k == "valid"} if coll != "emails" else None)

def R0m(day, t): return {"m.tenant": t} if len(t) == 3 else {"at": {"$gte": crm.T0 + datetime.timedelta(days=10)}}
def snap(db, t):
    with db.client.start_session(snapshot=True) as s:
        return [db.deals.count_documents({"tenant": t}, session=s), list(db.tasks.aggregate([{"$match": {"tenant": t}}, {"$group": {"_id": "$owner", "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}], session=s)), list(db.accounts.aggregate([{"$group": {"_id": "$region", "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}], session=s))]

class Watch:
    """The events of the whole database, through the other router."""
    def __init__(self, client, name):
        self.events, self.stop, self.err = [], False, None
        self.s = client[name].watch([], full_document="updateLookup", max_await_time_ms=200); self.t = threading.Thread(target=self.run, daemon=True); self.t.start()
    def run(self):
        try:
            while not self.stop:
                e = self.s.try_next()
                if e: self.events.append(e)
        except PyMongoError as e: self.err = e
    def end(self, client, name):
        client[name].counters.insert_one({"_id": "end"}); t = time.time()
        while time.time() - t < 30 and not self.err and not any(e.get("documentKey", {}).get("_id") == "end" for e in self.events[-20:]): time.sleep(.05)
        self.stop = True; return self.events
def per_document(events):
    """Each document's own events in order. Between shards the order depends on the clocks."""
    out = {}
    for e in events:
        k = e.get("documentKey"); c = e["ns"].get("coll")
        if c == "emails" or c is None or c.startswith("tmp") or "system" in c or not k or c in ("open_tasks",): continue
        out.setdefault((c, str(k["_id"])), []).append(plain({"op": e["operationType"], "key": k, "u": e.get("updateDescription"), "full": e.get("fullDocument") if e["operationType"] in ("insert", "replace") else None}))
    # a document that changes its shard is deleted on one and inserted on the other at one moment, in any order; a transaction is shown for MongoDB's searches without a shard key
    for k, v in out.items():
        for i in range(len(v) - 1):
            if (v[i]["op"], v[i + 1]["op"]) == ("insert", "delete") and v[i]["key"] != v[i + 1]["key"]: v[i], v[i + 1] = v[i + 1], v[i]
    return out

def main():
    a = A.parse_args(); up = None
    if a.uris: clients = {n: servers.pymongo.MongoClient(u) for n, u in zip(lib.NAMES, a.uris)}; other = clients
    else: up = servers.both(); clients = {n: c.client() for n, c in up.items()}; other = {n: c.client(1) for n, c in up.items()}
    d = Day(clients, a.seed); t = time.time(); d.setup(); print(f"ready after {time.time() - t:.1f} s"); shown = 0
    w = {n: Watch(other[n], d.name) for n in lib.NAMES}
    for n in range(a.steps):
        d.step()
        while shown < min(a.show, len(d.p.diffs)): lib.show(d.p.diffs[shown]); shown += 1
    d.everything()
    ev = {n: w[n].end(clients[n], d.name) for n in lib.NAMES}
    for n in lib.NAMES:
        if w[n].err: print("STREAM", n, w[n].err)
        ts = [e["clusterTime"] for e in ev[n]]; print(n, len(ev[n]), "events, in order:", ts == sorted(ts), "tokens rise:", all(x["_id"]["_data"] < y["_id"]["_data"] for x, y in zip(ev[n], ev[n][1:])))
    x = {n: per_document(ev[n]) for n in lib.NAMES}; wrong = 0
    for k in sorted(set(x["kalki"]) | set(x["mongo"])):
        l, r = x["kalki"].get(k, []), x["mongo"].get(k, [])
        if repr(l) != repr(r) and not lib.same(l, r):
            wrong += 1
            if wrong <= 6:
                i = next((i for i, (p, q) in enumerate(zip(l, r)) if repr(p) != repr(q)), None); print("\nEVENTS", k, len(l), len(r), "first at", i, "\n  KalkiDB", str(l[i] if i is not None else l[-1:])[:900], "\n  MongoDB", str(r[i] if i is not None else r[-1:])[:900])
    print(f"{wrong} documents of {len(x['mongo'])} have other events")
    for s in d.p.diffs[shown:]:
        if shown < a.show: lib.show(s); shown += 1
    d.p.report(times=a.times); print(f"{time.time() - t:.0f} s, {d.moves} moves"); seen = set()
    for what, note, k, m in d.p.words:
        if (what, str(m)[:40]) not in seen: seen.add((what, str(m)[:40])); print(f"  words of {what}: {str(k)[:230]}\n     MongoDB: {str(m)[:230]}")
if __name__ == "__main__": main()

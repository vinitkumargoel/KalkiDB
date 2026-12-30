#!/usr/bin/env python3
"""A busy editorial office on one server: editors, translators, a scheduler with several workers, somebody who changes rules and indexes all the time,
and a mirror that lives on change events. Then the rules of the application are checked.

    python3 live.py kalkidb [seconds] [editors] [kills]       # kills: how often KalkiDB is killed (kill -9) and started again"""
import random, sys, threading, time
from collections import Counter
from pymongo import WriteConcern
from pymongo.errors import AutoReconnect, ConnectionFailure
import servers
from cms import *
from lib import *
from values import value, NAMES

def main(name, seconds, editors, kills):
    uri = f"mongodb://127.0.0.1:{servers.PORTS[name]}"; end = time.time() + seconds; stop = threading.Event(); did = Counter(); acked = {}; errors = Counter(); lock = threading.Lock()
    c = connect(uri); c.drop_database("live"); db = c.live; T = {}
    base = Site(One(db), random.Random(0)); base.install({"en": None, "de": "en"})
    base.define("news", [{"key": "title", "kind": "text", "need": True, "rule": {"maxLength": 30}}, {"key": "price.eur", "kind": "number"}, {"key": "名前", "kind": "text"}], closed=True)
    base.define("free", [{"key": "title", "kind": "text"}, {"key": "body", "kind": "rich"}]); level = {"types": base.types}
    ids = [base.create("news", {"title": f"n{i}", "price.eur": i, "名前": "x"}, "u", 1, ["a"]) for i in range(20)] + [base.create("free", {"title": f"f{i}", "body": {"blocks": []}}, "u", 1, []) for i in range(20)]
    for i in ids: acked[i] = 1
    mirror, token = {d["_id"]: d for d in db.entries.with_options(codec_options=OPTS).find()}, [None]; twice = Counter()

    def forever(f):
        def loop():
            while not stop.is_set():
                try: f()
                except (ConnectionFailure, AutoReconnect): did["reconnect"] += 1; time.sleep(.1)
                except PyMongoError as e:
                    if e.has_error_label("TransientTransactionError"): did["txn again"] += 1
                    else: errors[f"{f.__name__} {getattr(e, 'code', '')} {str(e)[:120]}"] += 1
        t = threading.Thread(target=loop, daemon=True); t.start(); return t
    def editor(n):
        r = random.Random(n); k = connect(uri).live; ent = k.entries.with_options(codec_options=OPTS)
        def edit():
            i = r.choice(ids); w = r.random()
            if w < .1:
                s = Site(One(k), r); s.ids = n * 10**7 + r.randrange(10**7); good = r.random() < .5; j = s.create("news", {"title": "ok" if good else r.choice([5, "x" * 31, None]), **({} if good else {"zz": 1})}, "u", 1, [])
                if j and not good: errors["a wrong entry was accepted"] += 1
                if j: ids.append(j); acked[j] = 1
                did["create"] += 1; return
            key = r.choice(["title", "price.eur", "名前"]) if w < .6 else r.choice(NAMES); v = r.choice(["a", "bb", "x" * r.randint(1, 40)]) if key != "price.eur" else r.choice([1, 2.5, "no"])
            # the edit and its revision in one transaction, so that no version may lack
            with k.client.start_session() as ss:
                ss.start_transaction()
                try: d = ent.find_one_and_update({"_id": i, "deleted": None}, [{"$set": {"f": put(key, {"$literal": v}), "v": {"$add": ["$v", 1]}, "by": n}}], session=ss, return_document=True)
                except OperationFailure as e:
                    if e.code == 121: did["refused by a rule"] += 1; return
                    raise
                if not d: return
                k.revisions.insert_one({"_id": f"{i}/{d['v']}", "entry": i, "v": d["v"], "f": d["f"]}, session=ss)
                while True:
                    try: ss.commit_transaction(); break
                    except PyMongoError as e:
                        if not e.has_error_label("UnknownTransactionCommitResult"): raise
                        time.sleep(.05)
            with lock: acked[i] = max(acked.get(i, 0), d["v"])
            did["edit"] += 1
        return edit
    def planner():
        r = random.Random(); j = f"{r.choice(ids)}"; k = db.jobs.insert_one({"entry": ObjectId(j), "state": "wait", "at": dt.datetime.now(dt.UTC) + dt.timedelta(milliseconds=r.randint(0, 800)), "runs": 0}); did["schedule"] += 1; time.sleep(.01)
    def worker(n):
        k = connect(uri).live; ent = k.entries.with_options(codec_options=OPTS)
        def work():
            now = dt.datetime.now(dt.UTC); j = k.jobs.find_one_and_update({"$or": [{"state": "wait", "at": {"$lte": now}}, {"state": "work", "lease": {"$lt": now}}]}, {"$set": {"state": "work", "lease": now + dt.timedelta(seconds=2), "who": n}}, sort=[("at", 1), ("_id", 1)], return_document=True)
            if not j: time.sleep(.02); return
            with k.client.start_session() as ss, ss.start_transaction():
                d = ent.find_one({"_id": j["entry"]}, session=ss)
                done = k.jobs.update_one({"_id": j["_id"], "state": "work", "who": n}, {"$set": {"state": "done"}, "$inc": {"runs": 1}}, session=ss)
                if done.modified_count and d: k.published.with_options(codec_options=OPTS).replace_one({"_id": d["_id"]}, {"type": d["type"], "f": d["f"], "v": d["v"], "lang": "none"}, upsert=True, session=ss); k.stats.update_one({"_id": "published"}, {"$inc": {"n": 1}}, upsert=True, session=ss)
            did["publish"] += 1
        return work
    def rules():
        r = random.Random(); s = Site(One(db), r); s.types = {**level["types"], "free": {"_id": "free", "fields": [{"key": "title", "kind": r.choice(["text", "any"])}, {"key": r.choice(NAMES), "kind": r.choice(["number", "text", "any"])}]}}
        o = s.validators("strict"); did["change of rules"] += "ok" in o
        w = r.choice([{"key": {"f.$**": 1, "type": 1}, "name": "x1"}, {"key": {"$**": 1}, "name": "x2", "wildcardProjection": {"i18n": 0}}, {"key": {"f.title": 1, "v": -1}, "name": "x3"}, {"key": {"f.名前": 1}, "name": "x4", "partialFilterExpression": {"type": "news"}}])
        run(db, {"createIndexes": "entries", "indexes": [w]}); time.sleep(.05); run(db, {"dropIndexes": "entries", "index": w["name"]}); did["index"] += 1
    def follower():
        k = connect(uri).live
        with k.entries.with_options(codec_options=OPTS).watch(full_document="required", resume_after=token[0], max_await_time_ms=100) as s:
            while True:
                e = s.try_next()
                if e is None:
                    if stop.is_set(): return
                    token[0] = s.resume_token; continue
                key = raw(e["_id"]); twice[key] += 1; token[0] = e["_id"]
                if e["operationType"] == "delete": mirror.pop(e["documentKey"]["_id"], None)
                else: mirror[e["documentKey"]["_id"]] = e["fullDocument"]
                did["event"] += 1
    ts = [*(forever(editor(n + 1)) for n in range(editors)), forever(planner), *(forever(worker(n)) for n in range(3)), forever(rules)]; f = forever(follower)
    for n in range(kills):
        time.sleep(seconds / (kills + 1)); servers.stop(name); time.sleep(.2); servers.start(name, sys.argv[5] if len(sys.argv) > 5 else None, fresh=False)
    time.sleep(max(0, end - time.time())); stop.set(); [t.join(10) for t in ts]; f.join(20)

    bad = Counter(errors); ent = {d["_id"]: d for d in db.entries.with_options(codec_options=OPTS).find()}; rev = {(d["entry"], d["v"]): d["f"] for d in db.revisions.with_options(codec_options=OPTS).find()}
    for i, v in acked.items():
        if i not in ent or ent[i]["v"] < v: bad["a confirmed edit is gone"] += 1
    for i, d in ent.items():
        if any((i, v) not in rev for v in range(1, d["v"] + 1)) and i in acked: bad["a version is missing"] += 1
        if (i, d["v"]) in rev and raw(rev[i, d["v"]]) != raw(d["f"]): bad["entry and its last revision differ"] += 1
        if raw(mirror.get(i)) != raw(d): bad["mirror differs"] += 1
    if len(mirror) != len(ent): bad["mirror has another number"] += 1
    if max(twice.values(), default=0) > 1: bad["an event came twice"] += 1
    for d in db.published.with_options(codec_options=OPTS).find():
        if raw(rev.get((d["_id"], d["v"]))) != raw(d["f"]): bad["published differs from its version"] += 1
    runs = Counter(d["runs"] for d in db.jobs.find({"state": "done"}))
    if set(runs) - {1}: bad[f"jobs done more than once {runs}"] += 1
    if (n := db.stats.find_one({"_id": "published"})) and n["n"] != db.jobs.count_documents({"state": "done"}): bad["number of publications"] += 1
    if n := db.entries.count_documents({"type": "news", "$nor": [{"$jsonSchema": base.rule(base.types["news"])}]}, hint={"$natural": 1}): bad["entries against a strict rule"] += n
    for q in [{"type": "news", "f.title": "ok"}, {"f.名前": {"$exists": True}}, {"f.price": {"$gt": 1}}, {"type": "free", "f.title": {"$in": ["a", "bb"]}}, {"refs.to": None}]:
        if db.entries.count_documents(q) != db.entries.count_documents(q, hint={"$natural": 1}): bad[f"index and scan differ {q}"] += 1
    for x in ("entries", "published", "revisions", "jobs"):
        v = db.command("validate", x, full=True)
        if not v["valid"] or v["errors"]: bad[f"validate {x} {v['errors'][:1]}"] += 1
    print(name, dict(did)); print(f"  {len(ent)} entries, {len(rev)} versions:", dict(bad) or "all rules hold"); return bool(bad)
if __name__ == "__main__": a = sys.argv; sys.exit(main(a[1] if len(a) > 1 else "kalkidb", float(a[2]) if len(a) > 2 else 20, int(a[3]) if len(a) > 3 else 12, int(a[4]) if len(a) > 4 else 0))

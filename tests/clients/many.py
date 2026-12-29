#!/usr/bin/env python3
"""updateMany and deleteMany on collections of all sizes: whether few or many documents match, by an index or not, and however
often the command had to start over on another thread, each match must be changed exactly once and the index and the command counted once.
First one client against a model, then many clients, some with transactions, whose sums must come out right.

Usage: many.py <port> [seconds] [seed]
"""
import random
import sys
import threading
import time
import os
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common import threads as thread_errors
thread_errors.watch()

from pymongo import DeleteMany, MongoClient, UpdateMany
from pymongo.errors import OperationFailure

port = int(sys.argv[1])
seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed)
client = MongoClient("127.0.0.1", port, directConnection=True, retryWrites=False)
db = client[f"many{seed}"]
replicated = "setName" in client.admin.command("hello")
wrong, done = [], {"few": 0, "many": 0, "none": 0, "together": 0, "in transactions": 0}


def check(ok, *what):
    if not ok: wrong.append(" ".join(map(str, what)).replace("y" * 6000, "y.."))


def uses():
    return sum(i["accesses"]["ops"] for i in db.c.aggregate([{"$indexStats": {}}]))


def walk(p):
    yield p
    for k in ("inputStage", "queryPlan"):
        if k in p: yield from walk(p[k])


def document(i, wide, pad):
    d = {"_id": i, "k": R.randrange(wide), "g": i // R.choice([1, 5, 10, 11, 12]), "n": 0, "t": R.choice(["red", "Red", "blue"]), "a": [R.randrange(wide) for _ in range(R.randrange(4))]}
    if R.random() < pad: d["p"] = "x" * R.choice([1000, 1700, 20000])
    if R.random() < .05: del d["k"]
    return d


def condition(n, wide):
    v, i = R.randrange(wide), R.randrange(n)
    return R.choice([lambda: {"k": v}, lambda: {"k": v, "t": "red"}, lambda: {"g": i // 10}, lambda: {"a": v}, lambda: {"a": {"$in": [v, v + 1]}}, lambda: {"k": {"$gte": v, "$lt": v + R.randrange(30)}},
                     lambda: {"_id": {"$gte": i, "$lt": i + R.randrange(25)}}, lambda: {"_id": {"$in": [i, i + 1, n + 5]}}, lambda: {"_id": i}, lambda: {"k": -1}, lambda: {"k": None}, lambda: {"n": 0, "k": v},
                     lambda: {"k": {"$in": list(range(v, v + R.randrange(1, 14)))}}, lambda: {"$or": [{"k": v}, {"g": i // 5}]}, lambda: {"t": "blue", "g": {"$lt": 9}}, lambda: {"$expr": {"$eq": ["$k", v]}, "g": {"$gt": n // 11}}])()


def change():
    """An update, and what it does to a document."""
    def add(d): d["n"] += 1
    def move(d): d["k"] = d.get("k", 0) + 1  # to where the search may still come
    def push(d): d["a"].append(7)
    def grow(d): d["p"] = "y" * 6000
    return R.choice([({"$inc": {"n": 1}}, add), ({"$inc": {"k": 1}}, move), ({"$push": {"a": 7}}, push), ({"$set": {"p": "y" * 6000}}, grow), ([{"$set": {"n": {"$add": ["$n", 1]}}}], add)])


def alone():
    db.drop_collection("c")
    if R.random() < .2: db.create_collection("c", collation={"locale": "en", "strength": 1})
    c, n = db.c, R.choice([300, 1999, 2001, 2500, 6000])
    wide = R.choice([5, n // 11, n // 3, 3 * n])
    pad = R.choice([0, 0, .3])
    c.insert_many([document(i, wide, pad) for i in range(n)])
    for key, more in R.sample([("k", {}), ("g", {}), ("a", {}), ("k", {"sparse": True, "name": "s"}), (["k", "t"], {}), (["t", "g"], {}), ([("k", "hashed")], {}), ("g", {"name": "p", "partialFilterExpression": {"g": {"$gt": 40}}})], R.randrange(4)):
        c.create_index(key, **more)
    model = {d["_id"]: d for d in c.find()}
    db.command("profile", 0)
    db.drop_collection("system.profile")
    profiled, sent = R.random() < .3, 0
    if profiled: db.command("profile", 2)
    for _ in range(25):
        q = condition(n, wide)
        hit = [d["_id"] for d in c.find(q, hint=[("$natural", 1)])]
        remove = R.random() < .3 and len(hit) < n // 4
        u, f = change()
        one = {"q": q, "limit": 0} if remove else {"q": q, "u": u, "multi": True}
        cmd = {"delete": "c", "deletes": [one]} if remove else {"update": "c", "updates": [one]}
        plan = db.command({"explain": cmd, "verbosity": "queryPlanner"})["queryPlanner"]["winningPlan"]
        single = [p for p in walk(plan) if p["stage"] == "IXSCAN" and p["indexName"] != "_id_"]
        was = uses()
        way = R.random()
        if way < .15: got = client.bulk_write([(DeleteMany if remove else UpdateMany)(*([q] if remove else [q, u]), namespace=c.full_name)]); got = got.deleted_count if remove else got.matched_count
        else: got, sent = db.command(cmd)["n"], sent + 1
        check(got == len(hit), "seed", seed, cmd, "changed", got, "of", len(hit))
        now = uses()
        # in a small collection a long search moves on its way, as that of a find does, and has counted by then
        if single: check(now == was + 1 or now == was + 2 and len(model) <= 2000 and len(hit) > 100, "seed", seed, cmd, "counted", now - was, "uses of", single[0]["indexName"])
        for i in hit:
            if remove: del model[i]
            else: f(model[i])
        done["none" if not hit else "few" if len(hit) <= 10 else "many"] += 1
        if wrong: return
    if profiled:
        db.command("profile", 0)
        told = db["system.profile"].count_documents({"op": {"$in": ["update", "remove"]}})
        check(told == sent, "seed", seed, "the profiler tells of", told, "commands of", sent)
    check({d["_id"]: d for d in c.find()} == model, "seed", seed, "other documents than the model")


def together():
    """Groups of 1 to 30 documents that many clients change at once. Each document counts its changes."""
    db.command("profile", 0)
    db.drop_collection("c")
    c, groups = db.c, 300
    c.insert_many([{"_id": i, "g": g, "n": 0, "p": "x" * R.choice([10, 10, 900])} for i, g in enumerate(g for g in range(groups) for _ in range(g % 30 + 1))])
    c.create_index("g")
    add, over, lock = [0] * groups, time.time() + 1.5, threading.Lock()

    def client_of(seed):
        X = random.Random(seed)
        while time.time() < over and not wrong:
            g = X.randrange(40 if X.random() < .3 else groups)
            try:
                k = X.random()
                if k < .1 and replicated:
                    with client.start_session() as s, s.start_transaction():
                        n = c.update_many({"g": g}, {"$inc": {"n": 1}}, session=s).matched_count
                        if X.random() < .3: time.sleep(.01)
                        if X.random() < .3:
                            s.abort_transaction()
                            continue
                    done["in transactions"] += 1
                elif k < .2:
                    m = c.insert_many([{"g": -g - 1, "n": 0} for _ in range(g % 30 + 1)]).inserted_ids
                    r = c.delete_many({"g": -g - 1, "_id": {"$in": m}} if X.random() < .5 else {"_id": {"$in": m}})
                    check(r.deleted_count == len(m), "seed", seed, "deleted", r.deleted_count, "of", len(m))
                    continue
                else: n = c.update_many({"g": g}, {"$inc": {"n": 1}}).modified_count
            except OperationFailure as e:
                if not e.has_error_label("TransientTransactionError"): check(False, "seed", seed, e)
                continue
            check(n == g % 30 + 1, "seed", seed, "changed", n, "of", g % 30 + 1)
            with lock: add[g] += 1
            done["together"] += 1

    all_ = [threading.Thread(target=client_of, args=(R.randrange(1 << 30),)) for _ in range(16)]
    [t.start() for t in all_], [t.join() for t in all_]
    for d in c.find(): check(d["g"] >= 0 and d["n"] == add[d["g"]], "seed", seed, "document", d["_id"], "was changed", d["n"], "times and not", add[d["g"]])


end = time.time() + seconds
while time.time() < end and not wrong:
    for _ in range(4): alone()
    together()
client.drop_database(db.name)
wrong += thread_errors.failed()
print(f"seed {seed}: " + ", ".join(f"{n} {k}" for k, n in done.items()) + f", {len(wrong)} wrong")
[print(w) for w in wrong[:6]]
sys.exit(bool(wrong))

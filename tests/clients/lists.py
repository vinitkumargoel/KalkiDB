#!/usr/bin/env python3
"""Lists of 1 to 1,100 changes by _id in one command, from clients that share the network threads with others and from one alone, so that
the lists run now here and now there: each change must be made once, also when a client repeats its command, and the replies must say so.

Usage: lists.py <port> [seconds] [seed]
Repeats and transactions are left out where a server isn't a replica set and refuses them.
"""
import random
import sys
import threading
import time
import os
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common import threads as thread_errors
thread_errors.watch()

from bson import Int64
from pymongo import MongoClient
from pymongo.errors import OperationFailure

port = int(sys.argv[1])
seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
name, DOCS = f"lists{seed}", 3000
first = MongoClient("127.0.0.1", port, directConnection=True)
replicated = "setName" in first.admin.command("hello")
wrong, sent, lock = [], {}, threading.Lock()


def check(ok, *what):
    if not ok: wrong.append(" ".join(map(str, what))[:600])


def command(kind, r, k, turn):
    """A command, what it does to this client's documents, and which of its statements must fail."""
    n = r.choice([1, 2, 50, 99, 100, 101, 250, 499, 500, 501, 1000, 1001, 1100])
    ids = [r.randrange(DOCS) for _ in range(n)]
    ordered = r.random() < .5
    bad = r.randrange(n) if r.random() < .3 else None  # an _id that is there already, or an operator that isn't
    done = n if bad is None else bad if ordered else n - 1
    if kind == "insert":
        docs = [{"_id": f"{k}/{turn}/{i}", "p": "x" * r.choice([1, 1, 300])} for i in range(n)]
        if bad is not None: docs[bad] = {"_id": f"{k}/0"}
        return {"insert": "in", "documents": docs, "ordered": ordered}, [], done, n - done if not ordered else int(done < n)
    change = lambda i, x: {"$push": {"n": 1}} if i == bad else {"$inc": {"n": 1}}
    made = [x for i, x in enumerate(ids) if (i < bad if ordered else i != bad)] if bad is not None else ids
    fails = int(bad is not None)
    if kind == "update":
        return {"update": "c", "updates": [{"q": {"_id": f"{k}/{x}"}, "u": change(i, x)} for i, x in enumerate(ids)], "ordered": ordered}, made, len(made), fails
    ops = [{"update": 0, "filter": {"_id": f"{k}/{x}"}, "updateMods": change(i, x)} for i, x in enumerate(ids)]
    return {"bulkWrite": 1, "ops": ops, "nsInfo": [{"ns": f"{name}.c"}], "ordered": ordered, "errorsOnly": True}, made, len(made), fails


def client(k, until):
    r, db = random.Random(seed * 100 + k), MongoClient("127.0.0.1", port, directConnection=True, retryWrites=False)
    want, inserted, turn, own = [0] * DOCS, 0, 0, db.start_session() if replicated else None
    try:
        while time.time() < until and not wrong:
            turn += 1
            kind = r.choice(["insert", "update", "bulkWrite"])
            cmd, made, n, fails = command(kind, r, k, turn)
            to = db.admin if kind == "bulkWrite" else db[name]
            once = own and r.random() < .5
            if once: cmd = {**cmd, "txnNumber": Int64(turn)}
            for again in range(2 if once else 1):
                a = to.command(cmd, session=own if once else None, check=False)
                got = (a.get("nInserted", 0) + a.get("nMatched", 0), a.get("nErrors")) if kind == "bulkWrite" else (a.get("n"), len(a.get("writeErrors", [])))
                check(a["ok"] == 1 and got == (n, fails), kind, len(cmd.get("ops") or cmd.get("updates") or cmd.get("documents")), "again" if again else "", "gives", got, "not", (n, fails), str(a)[:200])
            for x in made: want[x] += 1
            if kind == "insert": inserted += n
            with lock: sent[kind] = sent.get(kind, 0) + 1
            if turn % 9 == 0:
                gone = [f"{k}/{turn}/{i}" for i in range(r.choice([3, 150, 1100]))]
                there = db[name]["in"].count_documents({"_id": {"$in": gone}})
                a = db[name].command({"delete": "in", "deletes": [{"q": {"_id": x}, "limit": 1} for x in gone]})
                check(a["n"] == there, "delete removes", a["n"], "of", there)
                inserted -= there
        got = {d["_id"]: d["n"] for d in db[name].c.find({"k": k})}
        off = [(x, got.get(f"{k}/{x}"), want[x]) for x in range(DOCS) if got.get(f"{k}/{x}") != want[x]]
        check(not off, "client", k, "document, changes found and made:", off[:5])
        n = db[name]["in"].count_documents({"_id": {"$regex": f"^{k}/."}})
        check(n == inserted + 1, "client", k, "has", n, "inserted documents, not", inserted + 1)
    except Exception as e: wrong.append(f"client {k}: {e!r}"[:600])


def others(until):
    c = MongoClient("127.0.0.1", port, directConnection=True)
    while time.time() < until: c[name].c.find_one({"_id": f"0/{random.randrange(DOCS)}"})


def run(clients, readers, length):
    db = first[name]
    db.c.drop(), db["in"].drop()
    for k in range(clients):
        db.c.insert_many([{"_id": f"{k}/{i}", "k": k, "n": 0} for i in range(DOCS)])
        db["in"].insert_one({"_id": f"{k}/0"})
    until = time.time() + length
    all = [threading.Thread(target=client, args=(k, until)) for k in range(clients)] + [threading.Thread(target=others, args=(until,)) for _ in range(readers)]
    [t.start() for t in all], [t.join() for t in all]


def behind_heavy_ones():
    """With all pool threads taken, a list that a network thread can do must not wait until one of them is free."""
    db = first[name]
    db.slow.insert_one({"_id": 1})
    db.c.insert_many([{"_id": f"h/{i}", "n": 0} for i in range(DOCS)])
    done = []
    def slow():
        with MongoClient("127.0.0.1", port, directConnection=True) as c: list(c[name].slow.find({"$where": "sleep(8000) || true"}))
        done.append(1)
    all = [threading.Thread(target=slow) for _ in range(150)] + [threading.Thread(target=others, args=(time.time() + 6,)) for _ in range(4)]
    [t.start() for t in all]
    time.sleep(2)
    with MongoClient("127.0.0.1", port, directConnection=True) as c:
        for n in (1, 100, 300, 1000) * 3:
            # not an update, as those move for a while after the server has read from the disk
            a = c.admin.command({"bulkWrite": 1, "ops": [{"update": 0, "filter": {"_id": f"h/{i}"}, "updateMods": {"$inc": {"n": 1}}} for i in range(n)], "nsInfo": [{"ns": f"{name}.c"}]})
            check(a["nMatched"] == n, "behind heavy queries", n, "changes say", a)
            check(not done, "a list of", n, "waited until heavy queries were done")
            if done: break
    [t.join() for t in all]


behind_heavy_ones()
run(1, 0, seconds / 5)
run(1, 6, seconds / 5)
run(12, 4, seconds * 3 / 5)
first.drop_database(name)
wrong += thread_errors.failed()
print(f"seed {seed}: {sent}, {len(wrong)} problems", *wrong[:5], sep="\n")
sys.exit(bool(wrong))

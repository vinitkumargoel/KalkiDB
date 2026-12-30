#!/usr/bin/env python3
"""Limits that keep one client from using up the server.
usage: overload.py <server binary> [section]...     sections: places memory guesses threads cursors sessions transactions
It starts its own servers on free ports and talks to nothing else. Each section takes less than a minute."""
import os, resource, socket, struct, sys, threading, time, uuid
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import bson, pymongo
from bson import Binary, Int64
from pymongo.errors import PyMongoError
from common.servers import Server, end, until

binary, wanted = sys.argv[1], sys.argv[2:]
bad = 0
def check(ok, what):
    global bad
    bad += not ok
    print("ok:    " if ok else "FAILED:", what, flush=True)

def packed(d): b = b"\0" * 5 + bson.encode(d); return struct.pack("<iiii", len(b) + 16, 1, 0, 2013) + b
def take(s):
    b = b""
    while len(b) < 4 or len(b) < struct.unpack("<i", b[:4])[0]:
        n = 4 - len(b) if len(b) < 4 else struct.unpack("<i", b[:4])[0] - len(b)
        x = s.recv(n)
        if not x: return None
        b += x
    return bson.decode(b[21:])
def ask(s, d): s.sendall(packed(d)); return take(s)
def raw(port, source="127.0.0.2"): return socket.create_connection(("127.0.0.1", port), 10, (source, 0))
def closed(s):
    s.setblocking(False)
    try: return s.recv(1) == b""
    except BlockingIOError: return False
    except OSError: return True
def result(f):
    """What f gives, or the code or name of its error."""
    try: return f()
    except (OSError, PyMongoError) as e: return getattr(e, "code", None) or type(e).__name__
def guarded(*more, **limits):
    """A server with the users root and ro, who may only read the database a."""
    s = Server(binary, "--auth", *more, **limits); c = s.client(); c.admin.command("createUser", "root", pwd="pw", roles=["root"]); c.close()
    root = s.client(username="root", password="pw", serverSelectionTimeoutMS=3000, maxPoolSize=50); root.a.command("createUser", "ro", pwd="pw", roles=["read"])
    return s, root

def places():
    s, root = guarded("--maxConns", "50"); root.close(); time.sleep(.5)
    q = [raw(s.port) for _ in range(50)]; time.sleep(1.5)
    got = result(lambda: s.client(username="root", password="pw", serverSelectionTimeoutMS=3000).admin.command("ping")["ok"])
    check(got == 1, f"root signs in while 50 silent strangers have come: {got}")
    until(lambda: all(map(closed, q)), 20, 1); check(all(map(closed, q)), f"{sum(not closed(x) for x in q)} of 50 connections that never said anything are open after 20 s")

def memory():
    # 256 MB for the server, as for a small container
    resource.setrlimit(resource.RLIMIT_NOFILE, (resource.getrlimit(resource.RLIMIT_NOFILE)[1],) * 2)
    s, root = guarded(limits={resource.RLIMIT_DATA: 256 << 20}); q = []
    for i in range(2500):
        try: x = raw(s.port); q.append(x); x.sendall(struct.pack("<iiii", 65536, 1, 0, 2013) + b"\0" * 60000)
        except OSError: break
    time.sleep(.5); check(s.alive(), f"the server lives after {len(q)} strangers have each sent most of a 64 KB message")
    if s.alive(): got = result(lambda: root.admin.command("ping")["ok"]); check(got == 1, f"root is answered: {got}")

def guesses():
    s, root = guarded(); x = raw(s.port); t = time.time(); n = 0
    while time.time() - t < 3 and n < 1000:
        try:
            a = ask(x, {"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": b"n,,n=root,r=abcdef", "$db": "admin"})
            r = a["payload"].split(b",")[0]; b = ask(x, {"saslContinue": 1, "conversationId": 1, "payload": b"c=biws," + r + b",p=" + b"A" * 43 + b"=", "$db": "admin"}); n += b["ok"] == 0
        except (OSError, TypeError, KeyError): x.close(); x = raw(s.port); time.sleep(.01)
    check(n <= 30, f"{n} wrong passwords from one address were looked at within {time.time() - t:.1f} s")
    got = result(lambda: s.client(username="root", password="pw").admin.command("ping")["ok"]); check(got == 1, f"root still gets in from another address: {got}")

def threads():
    s, root = guarded(); root.a.c.insert_many([{"_id": i} for i in range(5000)]); root.b.c.insert_many([{"_id": i, "k": i} for i in range(20000)])
    u = s.client(username="ro", password="pw", authSource="a", maxPoolSize=200)
    slow = [{"$match": {"$expr": {"$gt": [{"$reduce": {"input": {"$range": [0, 1000000]}, "initialValue": 0, "in": {"$add": ["$$value", "$$this"]}}}, -5]}}}, {"$count": "n"}]
    all_ = [threading.Thread(target=lambda: result(lambda: list(u.a.c.aggregate(slow, maxTimeMS=25000))), daemon=True) for _ in range(140)]; [t.start() for t in all_]; time.sleep(3)
    t = time.time(); got = result(lambda: len(list(root.b.c.aggregate([{"$group": {"_id": {"$mod": ["$k", 50]}}}], maxTimeMS=15000))))
    took = time.time() - t; check(got == 50 and took < 8, f"a report of root's beside 140 slow queries of one reader: {got}, {took:.1f} s"); [t.join(40) for t in all_]

def cursors():
    s, root = guarded(limits={resource.RLIMIT_DATA: 1 << 30})
    root.a.c.insert_many([{"_id": i, "p": os.urandom(500).hex()} for i in range(20000)]); root.b.c.insert_many([{"_id": i, "p": "y" * 500 + str(i)} for i in range(8000)])
    sort = lambda: result(lambda: len(list(root.b.c.aggregate([{"$project": {"p": {"$concat": ["$p", "q"]}}}, {"$sort": {"p": 1}}], allowDiskUse=False))))
    check(sort() == 8000, "root's sort in memory, before"); u = s.client(username="ro", password="pw", authSource="a"); n = 0
    for _ in range(40):
        got = result(lambda: u.a.command("aggregate", "c", pipeline=[{"$group": {"_id": "$_id", "p": {"$first": "$p"}}}, {"$project": {"q": {"$concat": ["$p", "x"]}}}], cursor={"batchSize": 1}))
        if not isinstance(got, dict): break
        n += 1
    got = sort(); check(got == 8000, f"root's sort beside {n} idle cursors of one reader: {got}")

def member(*more):
    s = Server(binary, "--replSet", "rs", *more); s.initiate(); c = s.client(); until(lambda: c.t.c.insert_one({}).acknowledged); return s, raw(s.port)
def lsid(): return {"id": Binary(uuid.uuid4().bytes, 4)}

def sessions():
    _, k = member("--setParameter", "maxSessions=1000"); codes = []
    for _ in range(3000): codes.append(ask(k, {"update": "c", "updates": [{"q": {"_id": -1}, "u": {"$set": {"a": 1}}}], "lsid": lsid(), "txnNumber": Int64(1), "$db": "t"}).get("code"))
    check(261 in codes, f"3,000 sessions with maxSessions=1000: {codes.count(None)} were taken")

def transactions():
    s, k = member(); s.client().admin.command("setParameter", 1, maxConcurrentMultiDocumentTransactions=5)
    n = sum(ask(k, {"find": "c", "lsid": lsid(), "txnNumber": Int64(1), "startTransaction": True, "autocommit": False, "$db": "t"})["ok"] == 1 for _ in range(20))
    check(n <= 5, f"{n} transactions are open with maxConcurrentMultiDocumentTransactions=5")

for f in places, memory, guesses, threads, cursors, sessions, transactions:
    if not wanted or f.__name__ in wanted: print(f"-- {f.__name__}", flush=True); f(); end()
sys.exit(bad > 0)

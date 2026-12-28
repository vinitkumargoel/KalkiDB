#!/usr/bin/env python3
"""Clients that send many messages without waiting for replies, plain, encrypted and compressed: quick commands, some that wait for a
document, a flush, news or a thread, long replies, messages that want no reply and those that want several. Every reply has to come, in
the order of the messages, and be the one to its message. fail.so says now and then that a document has yet to come from the disk.
usage: ahead.py <server binary> <fail.so> [seconds for each server] [seed] [set, tls, zlib or router]      (fail.so: see fail.c)"""
import os, random, socket, ssl, struct, sys, threading, time, zlib
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "harness"))
import bson
from servers import Lab, initiate
from wire import Wire

secs, seed = float(sys.argv[3]) if len(sys.argv) > 3 else 5, int(sys.argv[4]) if len(sys.argv) > 4 else 1
which = sys.argv[5:] or ["set", "tls", "zlib", "router"]
os.environ |= {"LD_PRELOAD": os.path.abspath(sys.argv[2]), "COLD": "3", "SLOW": "2"}
MORE, EXHAUST, DOCS = 2, 1 << 16, 2000
bad, seen, lock = [], {}, threading.Lock()

def message(i, cmd, flags, packed):
    b = struct.pack("<Ix", flags) + bson.encode({**cmd, "$db": cmd.get("$db", "t")})
    if packed: b = struct.pack("<iiB", 2013, len(b), 2) + zlib.compress(b, 1)
    return struct.pack("<iiii", 16 + len(b), i, 0, 2012 if packed else 2013) + b
def reply(f):
    """The next reply: its number, the one it answers, whether more follow, and what it says."""
    h = f.read(16)
    if len(h) < 16: raise EOFError
    n, i, to, op = struct.unpack("<iiii", h); b = f.read(n - 16)
    if op == 2012: b = zlib.decompress(b[9:])
    return i, to, b[0] & MORE, b[5:]

def client(port, how, k, end, topology):
    r, n, own = random.Random(f"{seed} {how} {k}"), 0, 0
    while time.time() < end and len(bad) < 5:
        s = socket.create_connection(("127.0.0.1", port)); s.settimeout(10); s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        if how == "tls": c = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT); c.check_hostname, c.verify_mode = False, ssl.CERT_NONE; s = c.wrap_socket(s)
        f, cursor = s.makefile("rb"), 0
        for _ in range(20):
            sent, out = [], []
            for _ in range(r.choice([2, 5, 20, 40])):
                n += 1; flags = 0; one = r.randrange(DOCS)
                kind = r.choice(["ping"] * 4 + ["one"] * 4 + ["many", "write", "write", "majority", "report", "silent", "stats"] + ["hello"] * (topology is not None) + ["long"] * (r.random() < .1) + ["rest"] * (cursor != 0) + ["wrong"])
                if kind == "ping": c = {"ping": 1}
                elif kind == "one": c = {"find": "c", "filter": {"_id": one}}
                elif kind == "many": c = {"find": "c", "filter": {"_id": {"$gte": one}}, "limit": 100, "singleBatch": True}
                elif kind in ("write", "majority", "silent"):
                    own += 1; c = {"insert": f"w{k}", "documents": [{"_id": f"{how}{own}"}], "writeConcern": {"w": 0} if kind == "silent" else {"w": "majority"} if kind == "majority" else {"w": 1, "j": True}}
                    if kind == "silent": flags = MORE
                elif kind == "report": c = {"aggregate": "c", "pipeline": [{"$group": {"_id": {"$mod": ["$_id", 7]}, "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}], "cursor": {}}
                elif kind == "stats": c = {"dbStats": 1}
                elif kind == "long": c = {"find": "big", "batchSize": 100}
                elif kind == "hello": c = {"hello": 1, "topologyVersion": topology, "maxAwaitTimeMS": r.choice([1, 1, 5]), "$db": "admin"}
                elif kind == "rest": c, flags, cursor = {"getMore": cursor, "collection": "c", "batchSize": 300}, EXHAUST, 0
                elif kind == "wrong": c = {"find": "c", "filter": {"$no": 1}}
                out.append(message(n, c, flags, how == "zlib"))
                if kind != "silent": sent.append((n, kind, one))
            if r.random() < .3: n += 1; out.append(message(n, {"find": "c", "batchSize": 2}, 0, how == "zlib")); sent.append((n, "open", 0))
            s.sendall(b"".join(out)); got = []
            try:
                for i, kind, one in sent:
                    more = True
                    while more:
                        me, to, more, d = reply(f); got.append(to); d = bson.decode(d); docs = d.get("cursor", {}); docs = docs.get("firstBatch", docs.get("nextBatch"))
                        fine = to == i and {"one": lambda: [x["_id"] for x in docs] == [one], "many": lambda: [x["_id"] for x in docs] == list(range(one, min(one + 100, DOCS))), "write": lambda: d["n"] == 1, "majority": lambda: d["n"] == 1,
                            "report": lambda: sum(x["n"] for x in docs) == DOCS, "long": lambda: len(docs) == 6, "hello": lambda: "topologyVersion" in d, "stats": lambda: "collections" in d, "wrong": lambda: d["code"] == 2,
                            "open": lambda: len(docs) == 2, "rest": lambda: len(docs) > 0, "ping": lambda: d == {**d, "ok": 1} and docs is None}[kind]()
                        if not fine: raise ValueError(f"the reply to message {to} came in the place of that to {i} ({kind}): {str(d)[:200]}")
                        if kind == "open": cursor = d["cursor"]["id"]
                        i = me   # one that follows without having been asked for answers the one before it
                    with lock: seen[kind] = seen.get(kind, 0) + 1
            except (TimeoutError, EOFError, ValueError, KeyError) as e:
                bad.append(how); print(f"FAILED: {how}, client {k}: {e!r}\n  sent {[(i, kind) for i, kind, _ in sent]}\n  replies to {got}", flush=True); break
        s.close()

lab = Lab(sys.argv[1])
try:
    for how in which:
        if how == "router": port = lab.our_cluster().port
        elif how == "tls":
            if not lab.ca: lab.certificates()
            p = lab.kalkidb("tls", "--tlsMode", "preferTLS", "--tlsCertificateKeyFile", lab.server_pem, "--tlsCAFile", lab.ca, "--tlsAllowConnectionsWithoutCertificates", "--threads", "2"); port = p.port
        else: p = lab.kalkidb(how, "--replSet", "rs", "--threads", "2"); initiate([p]); port = p.port
        w = Wire(port); say = lambda c: w.run({**c, "$db": "t"})["ok"] == 1 or sys.exit(f"failed: {c}"[:200])
        say({"insert": "c", "documents": [{"_id": i, "p": "x" * 1000} for i in range(DOCS)]}); say({"insert": "big", "documents": [{"_id": i, "p": "x" * 1_000_000} for i in range(6)]})
        topology = w.run({"hello": 1, "$db": "admin"}).get("topologyVersion")
        ts = [threading.Thread(target=client, args=(port, how, k, time.time() + secs, topology)) for k in range(8)]; [t.start() for t in ts]; [t.join() for t in ts]
        w.run({"ping": 1, "$db": "t"})
finally: lab.close()
print(f"{sum(seen.values())} replies ({', '.join(f'{k} {n}' for k, n in sorted(seen.items()))}), {len(bad)} connections with lost, wrong or misplaced ones")
sys.exit(bool(bad))

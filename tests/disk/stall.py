#!/usr/bin/env python3
"""The disk stands still for 2 seconds, again and again, while some clients write and others only read. With two cores or more every reader must
go on, new clients too, and every confirmed write must be there. Large replies and pipelined commands are among the reads.
usage: stall.py <server binary> <free port> [clients that read] [rounds]    Needs a C compiler and Linux."""
import os, shutil, signal, subprocess, sys, tempfile, threading, time
import bson, pymongo, socket, struct

exe, port = sys.argv[1], int(sys.argv[2]); readers = int(sys.argv[3]) if len(sys.argv) > 3 else 12; rounds = int(sys.argv[4]) if len(sys.argv) > 4 else 3
here, data = os.path.dirname(os.path.abspath(__file__)), tempfile.mkdtemp(prefix="stall"); so, flag = data + "/stall.so", data + "/now"
subprocess.run(["cc", "-shared", "-fPIC", "-O2", "-o", so, here + "/../common/stall.c", "-ldl"], check=True); os.mkdir(data + "/db")
cores = sorted(os.sched_getaffinity(0)); two = cores[:2]
p = subprocess.Popen([exe, "--port", str(port), "--dbpath", data + "/db", "--dashboard", "off"], env={**os.environ, "LD_PRELOAD": so, "STALL": flag}, preexec_fn=lambda: os.sched_setaffinity(0, two), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
def client(): return pymongo.MongoClient("127.0.0.1", port, directConnection=True, maxPoolSize=1, serverSelectionTimeoutMS=15000)
def message(cmd, n): b = bson.encode({**cmd, "$db": "t"}); return struct.pack("<iiiiIB", len(b) + 21, n, 0, 2013, 0, 0) + b
def answer(s):
    b = b""
    while len(b) < 4 or len(b) < struct.unpack("<i", b[:4])[0]:
        x = s.recv(1 << 20 if len(b) < 4 else struct.unpack("<i", b[:4])[0] - len(b)) if len(b) >= 4 else s.recv(4 - len(b))
        assert x, "the server closed a connection"
        b += x
    return struct.unpack("<i", b[8:12])[0], bson.decode(b[21:])
go, errors, worst, reads, wrote = True, [], [0.0] * readers, [0] * readers, [0] * 3
def aside(f, *a):
    def run():
        try: f(*a)
        except BaseException as e: errors.append(repr(e)); raise
    t = threading.Thread(target=run); t.start(); return t
def note(i, t): worst[i] = max(worst[i], time.time() - t); reads[i] += 1
def read(i):
    c = client().t.c
    while go:
        k = (i * 7 + reads[i]) % 1000; t = time.time(); d = c.find_one({"_id": k}); note(i, t); assert d["_id"] == k and len(d["b"]) == 5000, d; time.sleep(0.001)
def many(i): # large replies
    c = client().t.c
    while go: t = time.time(); r = list(c.find({"_id": {"$lt": 300}})); note(i, t); assert [d["_id"] for d in r] == list(range(300)); time.sleep(0.01)
def piped(i): # several commands at once, whose answers come in order
    s = socket.create_connection(("127.0.0.1", port)); n = 1
    while go:
        t = time.time(); s.sendall(b"".join(message({"find": "c", "filter": {"_id": (n + k) % 1000}, "limit": 1, "singleBatch": True}, n + k) for k in range(5)))
        for k in range(5): to, r = answer(s); assert to == n + k and r["cursor"]["firstBatch"][0]["_id"] == (n + k) % 1000, r
        note(i, t); n += 5; time.sleep(0.001)
def write(k):
    c = client().t.w
    while go: c.insert_one({"_id": f"{k}-{wrote[k]}", "b": b"x" * (100 if k else 200_000)}); wrote[k] += 1; time.sleep(0.02 if k == 0 else 0)
try:
    c = client(); c.t.c.insert_many([{"_id": i, "b": "y" * 5000} for i in range(1000)])
    ts = [aside((read, read, many, piped)[i % 4], i) for i in range(readers)] + [aside(write, k) for k in range(len(wrote))]; time.sleep(1)
    for n in range(rounds):
        worst[:] = [0.0] * readers; before = list(reads); open(flag, "w").close(); time.sleep(1)
        t = time.time(); d = client(); assert d.t.c.find_one({"_id": 5}); new = time.time() - t; time.sleep(1)
        got = [a - b for a, b in zip(reads, before)]; os.remove(flag); time.sleep(0.5)
        print(f"round {n + 1}: longest wait of a reader {max(worst) * 1000:.0f} ms, of a new client {new * 1000:.0f} ms", flush=True)
        # A thread of the server may be asked something by a reader just when it gets stuck. That one waits: it has its command.
        late = sum(w > 1 for w in worst); assert not errors and new < 1 and (len(two) < 2 or late <= 1), (errors, new, worst, got)
    go = False; [t.join() for t in ts]; assert not errors, errors
    there = {d["_id"] for d in c.t.w.find({}, {"_id": 1})}; assert there == {f"{k}-{i}" for k, n in enumerate(wrote) for i in range(n)}, "confirmed writes are missing"
    p.send_signal(signal.SIGKILL); p.wait(); p = subprocess.Popen([exe, "--port", str(port), "--dbpath", data + "/db", "--dashboard", "off"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    assert client().t.w.count_documents({}) == sum(wrote); print(f"{sum(reads):,} reads and {sum(wrote):,} writes, all as they should be")
finally:
    go = False
    if os.path.exists(flag): os.remove(flag)
    p.kill(); p.wait(); shutil.rmtree(data, ignore_errors=True)

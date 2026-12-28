"""A race: a client sends ping, explain (runs in the pool) and ping in one go, while others keep the event loop busy. The answers have to
come in this order, all three."""
from _c1 import *
import threading
server(31020, "--threads", "1")
c = pymongo.MongoClient("127.0.0.1", 31020, directConnection=True)
c.t.c.insert_many([{"_id": i, "a": i} for i in range(400)])
end = time.time() + 25
bad = []

def con():
    s = socket.create_connection(("127.0.0.1", 31020), 10)
    s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    return s
def answer(s):
    h = b""
    while len(h) < 16:
        p = s.recv(16 - len(h))
        if not p: raise OSError("closed")
        h += p
    n, _, to, _ = struct.unpack("<iiii", h)
    n -= 16
    while n: n -= len(s.recv(n))
    return to
EXPLAIN = {"explain": {"find": "none", "filter": {}}, "verbosity": "queryPlanner"}
def load(kind):
    all = [con() for _ in range(12)]
    m = msg(1, "t", EXPLAIN) if kind else msg(1, "t", {"find": "c", "filter": {"a": -1}})
    while time.time() < end and not bad:
        for s in all: s.sendall(m)
        for s in all: answer(s)
def pipe():
    s = con()
    s.settimeout(3)
    n = 1
    while time.time() < end and not bad:
        s.sendall(msg(n, "t", {"ping": 1}) + msg(n + 1, "t", EXPLAIN) + msg(n + 2, "t", {"ping": 1}))
        got = []
        try:
            for _ in range(3): got.append(answer(s) - n)
        except OSError as e: got.append(str(e))
        if got != [0, 1, 2]: bad.append(got)
        n += 3
ts = [threading.Thread(target=load, args=(k,)) for k in (0, 0, 1)] + [threading.Thread(target=pipe) for _ in range(6)]
[t.start() for t in ts]; [t.join() for t in ts]
print("BUG: answers came as" if bad else "ok", bad[:3])
sys.exit(bool(bad))

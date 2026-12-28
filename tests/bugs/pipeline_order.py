"""Commands sent in one go are answered in their order, all of them: ping, explain (runs in the pool) and ping, while others keep the event loop busy."""
from lab import *

s = Server("--threads", "1")
s.c.t.c.insert_many([{"_id": i, "a": i} for i in range(400)])
end = time.time() + 25
bad = []
EXPLAIN = {"explain": {"find": "none", "filter": {}}, "verbosity": "queryPlanner"}


def answer(w):
    """To which request the next reply is."""
    n, _, to, _ = struct.unpack("<iiii", w._get(16))
    w._get(n - 16)
    return to


def load(command):
    all = [Wire(s.port) for _ in range(12)]
    m = msg(1, "t", command)
    while time.time() < end and not bad:
        for w in all:
            w.s.sendall(m)
        for w in all:
            answer(w)


def pipe():
    w = Wire(s.port, 3)
    n = 1
    while time.time() < end and not bad:
        w.s.sendall(msg(n, "t", {"ping": 1}) + msg(n + 1, "t", EXPLAIN) + msg(n + 2, "t", {"ping": 1}))
        got = []
        try:
            for _ in range(3):
                got.append(answer(w) - n)
        except (OSError, Lost) as e:
            got.append(str(e))
        if got != [0, 1, 2]:
            bad.append(got)
        n += 3


find = {"find": "c", "filter": {"a": -1}}
threads = [threading.Thread(target=load, args=(c,)) for c in (find, find, EXPLAIN)] + [threading.Thread(target=pipe) for _ in range(6)]
for t in threads:
    t.start()
for t in threads:
    t.join()
verdict(bool(bad), f"answers came as {bad[:3]}" if bad else "all answers came in order")

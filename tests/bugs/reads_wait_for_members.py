"""A command waits for the other members when it is one that writes, not when somebody else wrote meanwhile. Reports ($group and the like) on
a secondary hung or failed with "Primary stepped down", and mapReduce confirmed what it had stored before a majority had it."""
import signal
from lab import *
a, b, c = replset(3)
a.ok({"insert": "c", "documents": [{"_id": i, "k": i % 7} for i in range(3000)], "writeConcern": {"w": 3}}, "db")
wrong, done = [], threading.Event()


def stat(s):
    with open(f"/proc/{s.p.pid}/stat") as f:
        return f.read().rsplit(")", 1)[1].split()[0]


def writes():
    w = Wire(a.port)
    while not done.is_set():
        w.ok({"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$inc": {"n": 1}}}]}, "db")


# on each member, while others write
busy = threading.Thread(target=writes)
busy.start()
for s, name in ((b, "a secondary"), (a, "the primary")):
    reads = s.c.db.get_collection("c", read_preference=pymongo.ReadPreference.SECONDARY_PREFERRED)
    end = time.time() + 3
    while time.time() < end:
        t = time.time()
        r = attempt(lambda: list(reads.aggregate([{"$match": {"k": 1}}, {"$count": "n"}])))
        if isinstance(r, str) or time.time() - t > 1:
            wrong.append(f"a report on {name} took {time.time() - t:.1f} s: {r}")
            break
done.set()
busy.join()

# on the primary, while no majority has the last write. What MongoDB 9.0.9 does:
mr = {"mapReduce": "c", "map": "function() { emit(this.k, 1); }", "reduce": "function(k, v) { return Array.sum(v); }"}
majority = {"writeConcern": {"w": "majority"}}
out = {"aggregate": "c", "cursor": {}, "pipeline": [{"$limit": 1}, {"$merge": "o1"}]}
group = {"aggregate": "c", "cursor": {}, "pipeline": [{"$group": {"_id": "$k"}}]}
for name, cmd, waits in (("an update", {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$inc": {"n": 1}}}]}, True),
                         ("an update that finds nothing", {"update": "c", "updates": [{"q": {"_id": -1}, "u": {"$inc": {"n": 1}}}]}, True),
                         ("$merge", out, True), ("mapReduce to a collection", {**mr, "out": {"merge": "o2"}}, True),
                         ("mapReduce to a collection with a write concern", {**mr, "out": {"merge": "o2"}, **majority}, True),
                         ("mapReduce inline", {**mr, "out": {"inline": 1}}, False), ("a report", group, False), ("a report with a write concern", {**group, **majority}, False)):
    for s in b, c:
        s.p.send_signal(signal.SIGSTOP)
    # on a busy machine they answer for a moment more
    while any(stat(s) != "T" for s in (b, c)):
        time.sleep(.001)
    try:
        a.ok({"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$inc": {"n": 1}}}], "writeConcern": {"w": 1}}, "db")
        w = Wire(a.port, 1)
        try:
            r = w.run(cmd, "db")
            if r.get("ok") != 1:
                wrong.append(f"{name}: {r.get('errmsg')}")
            elif waits:
                wrong.append(f"{name} does not wait")
        except socket.timeout:
            if not waits:
                wrong.append(f"{name} waits")
        w.close()
    finally:
        for s in b, c:
            s.p.send_signal(signal.SIGCONT)
    a.ok({"insert": "z", "documents": [{}], "writeConcern": {"w": 3}}, "db")
if a.run({**mr, "out": {"inline": 1}, **majority}, "db").get("code") != 72:
    wrong.append("mapReduce inline takes a write concern")
verdict(bool(wrong), "; ".join(wrong))

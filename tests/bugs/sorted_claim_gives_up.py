"""Workers that each take the first job by priority with findOneAndUpdate: when another one was faster, a worker looks for the next job.
It must not be told that there is none while others are waiting. And pages of a sort beside writers have as many documents as asked for."""
from lab import *

s = Server()
db = s.c.t
INDEXES = ["state", [("state", 1), ("prio", 1)], [("prio", 1)]]
none, short, out, twice = [], [], [], []
end = 0


def work(w):
    c = s.c.t.jobs
    while time.time() < end:
        j = c.find_one_and_update({"state": {"$in": ["new", "newer"]}}, {"$set": {"state": "taken"}}, sort=[("prio", -1)])
        if j is None:
            none.append(w)
        else:
            c.update_one({"_id": j["_id"]}, {"$set": {"state": "new", "prio": (j["prio"] * 7919 + w) % 1000}})


def look():
    c = s.c.t.jobs
    while time.time() < end:
        got = list(c.find({"state": {"$in": ["new", "taken"]}}, limit=50).sort("prio", 1))
        ids = [d["_id"] for d in got]
        short.extend([len(got)] if len(got) < 50 else [])
        out.extend([1] if [d["prio"] for d in got] != sorted(d["prio"] for d in got) else [])
        twice.extend([1] if len(set(ids)) < len(ids) else [])


for index in INDEXES:
    db.jobs.drop()
    db.jobs.insert_many([{"_id": i, "state": ("new", "newer")[i % 2], "prio": i} for i in range(400)])
    db.jobs.create_index(index)
    end = time.time() + 6
    all = [threading.Thread(target=work, args=(w,)) for w in range(6)] + [threading.Thread(target=look) for _ in range(3)]
    [t.start() for t in all]
    [t.join() for t in all]
    print(index, len(none), len(short), len(out), len(twice))
bad = len(none) + len(short) + len(out) + len(twice)
verdict(bad, f"told that there is no job: {len(none)} times; pages too short: {len(short)}, out of order: {len(out)}, with a document twice: {len(twice)}")

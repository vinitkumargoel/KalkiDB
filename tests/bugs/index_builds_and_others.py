"""What others do while an index is being built: an index that somebody was told of stays, one that was dropped doesn't come, and one that is
being built is not thrown away by a change of the collection without a word."""
from lab import *

s = Server()
db = s.c.t
bad = []


def fill(n=60000):
    db.c.drop()
    for i in range(0, n, 20000):
        db.c.insert_many([{"_id": j, "x": j, "a": list(range(j, j + 60)), "u": j % (n - 1), "b": "x" * 50 + str(j)} for j in range(i, i + 20000)])


def build(*indexes):
    """In another thread. Gives what it says once it is over."""
    c, out = pymongo.MongoClient("127.0.0.1", s.port, directConnection=True).t, []
    t = threading.Thread(target=lambda: out.append(attempt(c.command, "createIndexes", "c", indexes=list(indexes))))
    t.start()
    return t, out


names = lambda c="c": set(db[c].index_information()) if c in db.list_collection_names() else set()
SLOW = {"key": {"a": 1, "b": 1}, "name": "slow"}
fill()
t, out = build({"key": {"x": 1}, "name": "x_1"}, SLOW, {"key": {"u": 1}, "name": "u_1", "unique": True})
seen = until(lambda: "x_1" in names(), 10, .005)
if seen and t.is_alive():
    told = db.command("createIndexes", "c", indexes=[{"key": {"x": 1}, "name": "x_1"}])
    t.join()
    print("told:", told.get("note") or told, "| the first says", out, "| left", names())
    if isinstance(out[0], str) and "x_1" not in names():
        bad.append("an index that another client was told of is gone")
t.join()

for what in ("slow", "*"):
    fill()
    t, out = build(SLOW)
    time.sleep(.15)
    said = attempt(db.command, "dropIndexes", "c", index=what)
    t.join()
    print("drop", what, said, out, names())
    if isinstance(said, dict) and "slow" in names() and what == "slow":
        bad.append("dropIndexes says it is gone, and it comes all the same")

for what in ("rename", "drop", "dropDatabase"):
    fill()
    db.d.drop()
    t, out = build(SLOW)
    time.sleep(.15)
    early = t.is_alive()
    said = attempt(s.c.admin.command, "renameCollection", "t.c", to="t.d") if what == "rename" else attempt(db.command, "drop", "c") if what == "drop" else attempt(db.command, "dropDatabase")
    t.join()
    has = "slow" in names() | names("d")
    print(what, "while building" if early else "after it", said, out, has)
    if isinstance(out[0], dict) and what == "rename" and not has:
        bad.append("the index was reported, and is in neither collection")
verdict(bool(bad), "; ".join(bad) if bad else "each has what it was told")

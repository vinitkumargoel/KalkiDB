"""Deletions stay deletions when a collection is renamed while the cleaner copies their markers. Needs tiny-segments."""
from lab import *

N = 6000
pad = b"x" * 3000


def run(repl):
    s = replset(1, "--oplogSize", "1")[0] if repl else Server()
    db = s.c.t
    # documents of `a` between big ones that stay, so these segments are never cleaned
    for i in range(0, N, 1000):
        for k in range(0, 1000, 100):
            db.a.insert_many([{"_id": i + k + j} for j in range(100)])
            db.keep.insert_many([{"p": pad} for _ in range(30)])
    # their deletions between versions of a hot document, so that the segments of the markers are mostly waste
    db.hot.insert_one({"_id": 1, "p": pad})
    for j in range(N):
        db.a.delete_one({"_id": j})
        if j % 4 == 0:
            db.hot.update_one({"_id": 1}, {"$set": {"p": pad, "n": j}})
    if db.a.count_documents({}):
        setup("the deletes did not work")
    stop = time.time() + 20

    def rename():
        a, b = "a", "b"
        while time.time() < stop:
            db[a].rename(b)
            a, b = b, a
            time.sleep(.003)
        if a != "a":
            db[a].rename("a")

    def hot():
        n = 0
        while time.time() < stop:
            n += 1
            db.hot.update_one({"_id": 1}, {"$set": {"p": pad, "n": -n}})

    threads = [threading.Thread(target=f) for f in (rename, hot)]
    for t in threads:
        t.start()
    while time.time() < stop:
        attempt(db.command, "compact", "keep")
    for t in threads:
        t.join()
    before = db.a.count_documents({})
    s.stop()
    if not s.start():
        verdict(True, "the server did not start again")
    after = db.a.count_documents({})
    print(f"{'replica set' if repl else 'standalone'}: {before} documents before the restart, {after} after ({N} were deleted)")
    return after != before


bad = [run(repl) for repl in (False, True)]
verdict(any(bad), "deleted documents came back after a restart" if any(bad) else "deletions held through renames")

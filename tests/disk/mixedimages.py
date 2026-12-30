"""A member of a version that does not know how to take a change back, in a set whose others do: every member has the right pre- and post-images, and
as long as it is there, whole documents are written. It must refuse data files that need that, and can join again with an empty folder.
usage: mixedimages.py <old binary, of a version before that> <new binary>"""
import os, shutil, sys, time
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "bugs"))
OLD, NEW = sys.argv[1], sys.argv[2]
sys.argv[1] = NEW
from lab import Server, initiate, until, verdict
from pymongo.write_concern import WriteConcern

ARGS, SIZE, EDITS = ("--replSet", "rs0"), 100_000, 200
m = [Server(*ARGS, program=p) for p in (NEW, NEW, OLD)]
initiate(m)
all3, n, bad = WriteConcern(3), 0, []
m[0].c.t.create_collection("a", changeStreamPreAndPostImages={"enabled": True}, write_concern=all3)
a = m[0].c.t.a.with_options(write_concern=all3)
a.insert_one({"_id": 1, "n": 0, "x": "y" * SIZE})


def files():
    return sum(e.stat().st_size for e in os.scandir(m[0].dir) if e.name.endswith(".seg"))


def edits(what, small):
    global n
    before, first = files(), n
    streams = [s.c.t.a.watch(full_document="required", full_document_before_change="required", max_await_time_ms=1000) for s in m]
    for _ in range(EDITS):
        n += 1
        a.update_one({"_id": 1}, {"$inc": {"n": 1}})
    grew = files() - before
    for s, w in zip(m, streams):
        for i in range(first, n):
            e = None
            for _ in range(20):
                if (e := w.try_next()) is not None:
                    break
            if e is None or (e["fullDocumentBeforeChange"]["n"], e["fullDocument"]["n"]) != (i, i + 1):
                bad.append(f"{what}: member {m.index(s)} has other images for change {i + 1}")
                break
        w.close()
    print(f"{what}: {EDITS} edits took {grew >> 10} KB", flush=True)
    if small != (grew < EDITS * SIZE / 10):
        bad.append(f"{what}: {grew} bytes")


def swap(program, start=True):
    m[2].kill()
    m[2] = Server(*ARGS, program=program, port=m[2].port, dir=m[2].dir, start=start)


def there():
    return until(lambda: m[2].run({"hello": 1}).get("secondary"), 30) and not time.sleep(3)   # (the others hear of it)


edits("with an old member", False)
swap(NEW); there()
edits("all new", True)
swap(OLD, start=False)
if m[2].start() or "was written by a newer version" not in m[2].log():
    bad.append("the old version started on files that it can't read, or did not say why")
m[2].kill()
shutil.rmtree(m[2].dir)
os.makedirs(m[2].dir)
swap(OLD); there()
edits("an old member again", False)
verdict(bad, str(bad[:4]), dead_ok=True)

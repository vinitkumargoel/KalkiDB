"""What is damaged in a data file stays where it is: no command writes it anew as if it were good, no change stream and no member of the set gets it, and no backup is made of it that nobody could restore."""
import glob
from lab import *

bad = []


def check(good, what):
    print("ok  " if good else "BUG ", what)
    if not good:
        bad.append(what)


def spoil(s, what, to):
    """Puts something else there in each data file of a server that is stopped, as a disk does: the file's times stay."""
    n = 0
    for f in glob.glob(f"{s.dir}/*.pak"):
        os.remove(f)
    for f in glob.glob(f"{s.dir}/*.seg"):
        b, st = open(f, "rb").read(), os.stat(f)
        if what in b:
            n += 1
            with open(f, "r+b") as o:
                o.write(b.replace(what, to))
            os.utime(f, ns=(st.st_atime_ns, st.st_mtime_ns))
    n or setup(f"{what} is in no data file")


def again(s, role):
    s._c = None
    s.start() or setup(f"no start with the damage: {s.log()[-500:]}")
    until(lambda: s.run({"hello": 1}).get(role), 60) or setup(f"not {role} again")


EVIL = "EVIL-0007"
told = lambda r: isinstance(r, str) and ("damaged" in r or "DataCorruption" in r)
values = lambda c: attempt(lambda: [d.get("v") for d in c.find({"_id": 7})])

# one server: what reads all of a collection and writes it elsewhere
s = Server("--replSet", "rs0")
initiate([s])
s.c.t.c.insert_many([{"_id": i, "v": "GOOD-%04d" % i, "pad": "x" * 200} for i in range(200)])
s.stop()
spoil(s, b"GOOD-0007", EVIL.encode())
again(s, "isWritablePrimary")
t, folder = s.c.t, servers.folder() + "/b"


def stream():
    with t.c.watch(start_at_operation_time=bson.Timestamp(1, 1)) as w:
        for _ in range(300):
            e = w.try_next()
            if e and e.get("fullDocument", {}).get("v") == EVIL:
                return "it is in the stream"
    return "DataCorruption: nothing of it came"


for what, f in {
    "$out": lambda: list(t.c.aggregate([{"$out": "o"}])),
    "$merge": lambda: list(t.c.aggregate([{"$merge": {"into": "m"}}])),
    "cloneCollectionAsCapped": lambda: t.command("cloneCollectionAsCapped", "c", toCollection="k", size=10**7),
    "a change stream": stream,
    "createBackup": lambda: s.c.admin.command("createBackup", 1, backupDir=folder),
}.items():
    r = attempt(f)
    check(told(r), f"{what}: {str(r)[:150]}")
for name in "omk":
    check(values(t[name]) != [EVIL], f"the copy {name} does not have it")
check(not os.path.exists(folder + "/catalog"), "there is no backup that looks like one")
s.stop()

# a member whose document is damaged gets a small change to it from the primary, which sends only what is new
m = replset(3)
c = m[0].c.get_database("t", write_concern=pymongo.WriteConcern(w=3)).c
c.insert_many([{"_id": i, "v": "GOOD-%04d" % i, "pad": os.urandom(6000).hex(), "n": 0} for i in range(50)])
second = m[1]
second.stop()
spoil(second, b"GOOD-0007", EVIL.encode())
again(second, "secondary")
m[0].c.get_database("t", write_concern=pymongo.WriteConcern(w=2)).c.update_one({"_id": 7}, {"$set": {"n": 1}})
time.sleep(3)
for turn in ("after the change", "after another start"):
    for _ in range(8):   # (what it holds in memory may hide it for a while)
        r = values(second.c.get_database("t", read_preference=pymongo.ReadPreference.SECONDARY_PREFERRED).c)
        if r == [EVIL]:
            break
        time.sleep(.3)
    check(r == ["GOOD-0007"] or told(r) or isinstance(r, str), f"the member {turn}: {str(r)[:120]}")
    if turn == "after the change":
        second.stop()
        again(second, "secondary")
check(values(m[0].c.t.c) == ["GOOD-0007"], "the primary still has the right value")
verdict(bool(bad), f"{len(bad)} ways lead on" if bad else "it is told of, and goes nowhere")

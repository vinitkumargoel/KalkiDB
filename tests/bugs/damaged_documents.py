"""A byte that goes bad in a data file is told of, and nothing more: no wrong value is shown or written anew, no query over columns counts it, an _id is not taken twice, the server goes on, and the log of changes is kept."""
import glob
from lab import *

bad = []


def flip(s, name, where):
    """Changes a byte of a file of a server that is stopped, as a disk does: the file's times stay."""
    p = f"{s.dir}/{name}"
    st, b = os.stat(p), bytearray(open(p, "rb").read())
    at = where(b)
    b[at] ^= 0x40
    open(p, "wb").write(b)
    os.utime(p, ns=(st.st_atime_ns, st.st_mtime_ns))


def flip_all(s, what, where):
    """The same in each data file that has this: one of them may be an old copy that nobody reads. Compressed copies of whole files, which
    the server makes beside them when it has time and reads from, go: they would have the right values."""
    for f in glob.glob(f"{s.dir}/*.pak"):
        os.remove(f)
    files = [f for f in sorted(os.listdir(s.dir)) if f.endswith(".seg") and what in open(f"{s.dir}/{f}", "rb").read()]
    if not files:
        setup(f"{what} is in no data file")
    for f in files:
        flip(s, f, where)


def again(s):
    s._c = None
    if not s.start():
        setup(f"no start with the damage: {s.log()[-500:]}")


broken = lambda r: isinstance(r, str) and ("damaged" in r or "DataCorruption" in r)

# a document that was changed since: the change lies elsewhere
s = Server()
t = s.c.t
t.c.insert_many([{"_id": i, "iban": "DE%020d" % i, "pad": os.urandom(5000).hex(), "n": 0} for i in range(100)])
t.c.update_many({"_id": {"$lt": 20}}, {"$set": {"upd": 1}})
t.ids.insert_many([{"_id": i, "name": "n%d" % i} for i in range(100)])
for k in range(0, 60000, 10000):
    t.pay.insert_many([{"_id": i, "amount": 1000, "pad": "x" * 100} for i in range(k, k + 10000)])
s.stop()
iban = b"DE%020d" % 7
for k in range(max(open(f"{s.dir}/{f}", "rb").read().count(iban) for f in os.listdir(s.dir) if f.endswith(".seg"))):
    flip_all(s, iban, lambda b: b.find(iban) + 21)   # (which makes it another one, so the next copy comes up)
flip_all(s, b"\x02name\0\x03\0\0\0n7\0", lambda b: b.rfind(b"\x10_id\0\x07\0\0\0", 0, b.find(b"\x02name\0\x03\0\0\0n7\0")) + 5)
flip_all(s, b"\x10amount\0", lambda b: max(b.find(b"\x10amount\0", b.find(b"\x10amount\0") + 5000), b.find(b"\x10amount\0")) + 11)
again(s)
t = s.c.t
r = attempt(lambda: t.c.find_one({"_id": 7}))
if not broken(r):
    bad.append(f"a damaged document is shown: {str(r)[:80]}")
attempt(lambda: t.c.update_one({"_id": 7}, {"$set": {"upd": 2}}))
r = attempt(lambda: t.c.find_one({"_id": 7}))
if not broken(r):
    bad.append("an update makes the damage good data")
r = attempt(lambda: t.ids.insert_one({"_id": 7, "name": "second"}))
if not isinstance(r, str):
    bad.append("an _id that is there can be inserted again")
if isinstance(r := attempt(lambda: t.ids.insert_one({"_id": 1000})), str):
    bad.append(f"no other _id can be inserted: {r}")
for i in range(6):
    r = attempt(lambda: list(t.pay.aggregate([{"$group": {"_id": None, "total": {"$sum": "$amount"}, "max": {"$max": "$amount"}}}])))
    if not broken(r):
        bad.append(f"query {i + 1} over a column has {r}")
        break
    time.sleep(.5)
s.stop()

# a compressed file
z = Server("--compress")
for k in range(12):
    z.c.t.c.insert_many([{"_id": k * 400 + i, "p": os.urandom(3000).hex()} for i in range(400)])
z.c.t.small.insert_one({"_id": 1})
packed = lambda: [f for f in sorted(os.listdir(z.dir)) if f.endswith(".seg")]
until(lambda: z.stop() or True, 30)
file = next((f for f in packed() if os.path.getsize(f"{z.dir}/{f}") > 100_000), None)
if file:
    flip(z, file, lambda b: len(b) * 2 // 5)
    z._c = None
    if z.start():
        r = attempt(lambda: sum(1 for _ in z.c.t.c.find()))
        time.sleep(.5)
        print("compressed:", str(r)[:150])
        if z.p.poll() is not None:
            bad.append("damage in a compressed file ends the server")
        elif isinstance(attempt(lambda: z.c.t.small.find_one()), str):
            bad.append("nothing else can be read")
        z.stop()

# the log of changes
h = Server("--auth")
h.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
c = pymongo.MongoClient("127.0.0.1", h.port, username="boss", password="pw", directConnection=True)
for i in range(5):
    c.t.create_collection(f"c{i}")
h.stop()
log = f"{h.dir}/changes/changes.bson"
was = os.path.getsize(log) if os.path.exists(log) else 0
if not was:
    setup("no log of changes")
flip(h, "changes/changes.bson", lambda b: 3)
again(h)
h.stop()
kept = sum(os.path.getsize(f"{h.dir}/changes/{f}") for f in os.listdir(f"{h.dir}/changes"))
if kept < was:
    bad.append(f"the log of changes had {was} bytes, and {kept} are left")
verdict(bool(bad), "; ".join(bad) or "told of, and kept")

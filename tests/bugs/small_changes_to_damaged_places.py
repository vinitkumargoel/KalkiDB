"""What is damaged in the note of a small change neither takes back an earlier one nor gets to the next, and the _id that a damaged document had can be used in a transaction without harm."""
import glob
from lab import *
from door_lab import check, done


def records(path):
    b, off = open(path, "rb").read(), 64
    while off + 16 <= len(b):
        a, _, _, _ = struct.unpack_from("<IIII", b, off)
        n = a & 0xFFFFFFF
        if not a or off + 16 + n > len(b):
            return
        yield off, a >> 28, b[off + 16:off + 16 + n]
        off += 16 + (n + 7) // 8 * 8


def spoil(s, which, at):
    """Changes one bit of a record of a running server, as a disk does: the file's times stay."""
    for f in sorted(glob.glob(f"{s.dir}/*.seg")):
        for off, kind, b in records(f):
            if which(kind, b):
                n, st = at(b), os.stat(f)
                with open(f, "r+b") as o:
                    o.seek(off + 16 + n // 8)
                    x = o.read(1)[0]
                    o.seek(off + 16 + n // 8)
                    o.write(bytes([x ^ 1 << n % 8]))
                os.utime(f, ns=(st.st_atime_ns, st.st_mtime_ns))
                return
    setup("no such record")


def place(b):
    """Where in a note of a small change stands where the change goes: a bit of that."""
    q = 8 + struct.unpack_from("<I", b, 4)[0] if kind_of[0] & 4 else 0
    n = struct.unpack_from("<I", b, q + 8)[0]
    return (q + 12 + (12 if n >> 31 else 0)) * 8 + 12


kind_of = [0]


def small(kind, b):
    kind_of[0] = kind
    return kind & 3 == 0 and b"A-NEW-1-" in b


s = Server()
t = s.c.t
t.c.insert_one({"_id": 1, "a": "AAAAAAAA", "pad": "x" * 9000, "b": "BBBBBBBB", "pad2": "y" * 9000})
t.c.update_one({"_id": 1}, {"$set": {"a": "A-NEW-1-"}})
t.fill.insert_many([{"_id": i, "p": os.urandom(30000)} for i in range(200)])
time.sleep(1)
spoil(s, small, place)
r = attempt(lambda: t.c.update_one({"_id": 1}, {"$set": {"b": "B-NEW-2-"}}).modified_count)
d = attempt(lambda: t.c.find_one({"_id": 1}))
print("the next small change:", r, "| read:", str(d)[:120])
check(isinstance(r, str) and "damaged" in r or not isinstance(d, str) and d["a"] == "A-NEW-1-", "a change is made to what is good, or refused")
v = attempt(lambda: t.command("validate", "c"))
check(isinstance(v, str) or not v["valid"] or v["warnings"] or d == t.c.find_one({"_id": 1}) and d["a"] == "A-NEW-1-", "validate tells of it")

m = Server("--replSet", "rs0")
initiate([m])
t = m.c.t
t.c.insert_many([{"_id": i, "v": "GOOD-%04d" % i} for i in range(50)])
t.o.insert_one({"_id": 1})
t.fill.insert_many([{"_id": i, "p": os.urandom(30000)} for i in range(200)])
time.sleep(1)
spoil(m, lambda k, b: b"GOOD-0007" in b and k & 3 != 0, lambda b: b.index(b"_id\0") * 8 + 32 + 6)


def both():
    with m.c.start_session() as z, z.start_transaction():
        t.o.update_one({"_id": 1}, {"$inc": {"n": 1}}, session=z)
        t.c.insert_one({"_id": 7, "v": "again"}, session=z)
    return "done"


print("the transaction:", attempt(both))
time.sleep(1)
check(m.p.poll() is None and m.run({"ping": 1}).get("ok") == 1, "the server goes on after the transaction")
done()

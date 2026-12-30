"""A full disk must still let documents go in a replica set, where the oplog takes several deletes as one group: deleteMany, in bulk too, a
transaction that only deletes, TTL, and a secondary that copies all of these. What brings anything new stays refused, and leaves nothing behind.
With not a byte left a delete may be refused, but the server lives on, also after a start.
usage: fulldeletes.py <server binary> [alone oplog behind ttl copied]      needs root and pymongo
Build the server with --features tiny-segments."""
import datetime, os, signal, subprocess, sys, time
from bson import Binary
from pymongo import DeleteMany, DeleteOne
from pymongo.errors import OperationFailure
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common.servers import ALL, Server, home, until

exe, root = sys.argv[1], home()

def disk(name, mb):
    d = f"{root}/{name}"; os.mkdir(d); subprocess.run(["mount", "-t", "tmpfs", "-o", f"size={mb}m", "none", d], check=True); return d
def free(d): s = os.statvfs(d); return s.f_bavail * s.f_frsize
def member(d, oplog=4): return Server(exe, "--replSet", "rs", "--oplogSize", str(oplog), dir=d + "/data", log=d + ".log")
def full(f):
    """Is it refused because the disk is full?"""
    try: f()
    except OperationFailure as e:
        assert e.code == 14031 or "14031" in str(e.details), e.details
        return True
    return False
def fill(c, start):
    n, refused = start, 0
    while refused < 20:
        if full(lambda: c.insert_one({"_id": n, "g": n // 20, "d": Binary(os.urandom(20000))})): refused += 1; time.sleep(.02)
        else: n += 1
    return n
def balloon(d, leave):
    """Takes all of the disk but so many bytes."""
    with open(d + "/balloon", "wb") as f: os.posix_fallocate(f.fileno(), 0, free(d) - leave)
def many(c, g): return c.delete_many({"g": g}).deleted_count
def txn(c, f):
    with c.database.client.start_session() as s, s.start_transaction(): f(s)

def alone():
    d = disk("alone", 64); s = member(d); s.initiate(); m = s.client(); c = m.t.c
    c.create_index("g"); n = 0
    def refused(): assert full(lambda: c.insert_one({"_id": "new", "d": Binary(os.urandom(300000))})), "there is room"
    for turn in range(3):
        first = n; n = fill(c, first); ids = lambda: {x["_id"] for x in c.find({}, {"_id": 1})}
        have = ids(); gs = sorted({i // 20 for i in have if type(i) is int}); assert len(gs) > 20, len(gs)
        # a transaction that brings something is refused as a whole
        def mixed(x): c.delete_many({"g": gs[0]}, session=x); c.insert_one({"_id": "new", "d": Binary(os.urandom(300000))}, session=x)
        refused(); assert full(lambda: txn(c, mixed)); assert ids() == have
        assert many(c, gs[0]) == 20
        refused(); assert c.bulk_write([DeleteMany({"g": gs[1]}), DeleteOne({"_id": gs[2] * 20})]).deleted_count == 21
        refused(); txn(c, lambda x: c.delete_many({"g": {"$in": gs[2:4]}}, session=x))
        have -= {i for i in have if type(i) is int and i // 20 in gs[:4]}; assert ids() == have, len(ids() ^ have)
        # and enough of them make room again
        for g in gs[4:-3]: many(c, g)
        assert until(lambda: c.replace_one({"_id": "new"}, {"d": Binary(os.urandom(300000))}, upsert=True)), "there is no room after the deletes"
        c.delete_one({"_id": "new"}); s.signal([signal.SIGKILL, signal.SIGTERM][turn % 2]); assert s.start(), s.said()
        assert until(lambda: m.admin.command("hello")["isWritablePrimary"]); assert ids() == {i for i in have if i // 20 in gs[-3:]}
        assert m.t.command("validate", "c", full=True)["valid"]
    # not a byte left: whatever becomes of the deletes, nothing breaks
    n = fill(c, n); have = ids(); balloon(d, 0); no = 0
    for g in sorted({i // 20 for i in have}):
        if full(lambda: many(c, g)): no += 1
        if full(lambda: txn(c, lambda x: c.delete_many({"g": g}, session=x))): no += 1
        if no >= 10: break
    assert no, "the disk never ran out"; assert s.alive(), s.said()
    have = ids(); s.kill(); os.remove(d + "/balloon"); assert s.start(), s.said()
    assert until(lambda: m.admin.command("hello")["isWritablePrimary"]); assert ids() == have and m.t.command("validate", "c", full=True)["valid"]
    s.finish(); print(f"alone: OK, {n} documents came and went, {no} deletes refused on a disk without a byte left")

def oplog():
    """The oplog may be larger than the disk. What was deleted is in it, and makes room all the same, but not while another member has to read it."""
    d = disk("oplog", 64); s = member(d, 990); s.initiate(); m = s.client(); c = m.t.c; c.create_index("g"); n = 0
    for turn in range(3):
        first = n; n = fill(c, first); gs = sorted({x["g"] for x in c.find({}, {"g": 1})})
        for g in gs[::2]: many(c, g)
        have = {x["_id"] for x in c.find({}, {"_id": 1})}
        assert until(lambda: not full(lambda: c.insert_one({"_id": "new", "d": Binary(os.urandom(300000))}))), "there is no room after the deletes"
        s.kill(); assert s.start(), s.said(); assert until(lambda: m.admin.command("hello")["isWritablePrimary"])
        assert {x["_id"] for x in c.find({}, {"_id": 1})} == have | {"new"}; c.delete_one({"_id": "new"})
        assert m.t.command("validate", "c", full=True)["valid"]
    s.finish(); print(f"oplog: OK, {n} documents came and went")

def behind():
    """A member that is down finds what it needs when it is back, however full the disk of the other one was."""
    big, small = disk("other", 200), disk("first", 64); a, b = member(small, 990), member(big, 990); m = a.client(w=1)
    m.admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": 0, "host": f"127.0.0.1:{a.port}", "priority": 2}, {"_id": 1, "host": f"127.0.0.1:{b.port}", "priority": 0, "votes": 0}]})
    assert until(lambda: m.admin.command("hello")["isWritablePrimary"]); c = a.client(w=1).t.c; c.create_index("g")
    c.insert_one({"_id": -1, "g": -1}); other = b.client(readPreference="secondaryPreferred").t.c; assert until(lambda: other.count_documents({}) == 1)
    time.sleep(3); b.kill(); n = fill(c, 0)
    for g in range(0, n // 20, 2): many(c, g)
    time.sleep(5); left = {x["_id"] for x in c.find({}, {"_id": 1})}; assert b.start(), b.said()
    assert until(lambda: {x["_id"] for x in other.find({}, {"_id": 1})} == left, 60), "the other member does not get level"
    assert "copying everything" not in b.said(), "the other member had to start over"
    assert until(lambda: not full(lambda: c.insert_one({"_id": "new", "d": Binary(os.urandom(300000))}))), "there is no room once all have it"
    a.finish(); b.finish(); print("behind: OK")

def ttl():
    d = disk("ttl", 48); s = member(d); s.initiate(); m = s.client(); c = m.t.c
    m.admin.command("setParameter", 1, ttlMonitorSleepSecs=1); fill(c, 0); had = c.count_documents({})
    c.delete_many({"_id": {"$lt": 40}}); assert until(lambda: not full(lambda: c.create_index("at", expireAfterSeconds=0)))
    fill(c, 10**6)
    # (on a disk that is full to the last document no change may fit, and then nothing would expire)
    marked = lambda: [full(lambda: c.update_many({}, {"$set": {"at": datetime.datetime(2020, 1, 1)}})), c.count_documents({"at": {"$exists": True}}) or c.count_documents({}) < had][1]
    for i in range(40, 1000, 40):
        if marked(): break
        c.delete_many({"_id": {"$gte": i, "$lt": i + 40}}); had = c.count_documents({}); time.sleep(.5)
    assert until(lambda: c.count_documents({"at": {"$exists": True}}) == 0) and c.count_documents({}) < had, "TTL took nothing away"
    s.finish(); print("ttl: OK")

def copied():
    big, small = disk("primary", 400), disk("secondary", 100); a, b = member(big), member(small); m = a.client(w=1); c = m.t.c
    m.admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": 0, "host": f"127.0.0.1:{a.port}", "priority": 2}, {"_id": 1, "host": f"127.0.0.1:{b.port}", "priority": 0}]})
    assert until(lambda: m.admin.command("hello")["isWritablePrimary"]); m = a.client(w=1); c = m.t.c   # one that knows it is a set
    c.create_index("g"); c.insert_many({"_id": i, "g": i // 20, "d": Binary(os.urandom(2000))} for i in range(4000))
    other = b.client(readPreference="secondaryPreferred").t.c; there = lambda: other.count_documents({})
    assert until(lambda: there() == 4000), there()
    time.sleep(2); balloon(small, 3 << 19)   # three quarters of the spare space, of which a half is not for deletes
    many(c, 0); assert until(lambda: there() == 3980), ("deleteMany", there())
    c.delete_one({"_id": 20}); assert until(lambda: there() == 3979), ("deleteOne", there())
    txn(c, lambda x: c.delete_many({"g": 2}, session=x)); assert until(lambda: there() == 3959), ("transaction", there())
    c.delete_many({"g": {"$lt": 100}}); assert until(lambda: there() == 2000), ("many", there())
    c.insert_one({"_id": "new", "d": Binary(os.urandom(300000))});
    os.remove(small + "/balloon"); assert until(lambda: there() == 2001), ("after there was room", there())
    a.finish(); b.finish(); print("copied: OK")

try:
    [f() for f in (alone, oplog, behind, ttl, copied) if f.__name__ in sys.argv[2:] or not sys.argv[2:]]
    print("OK")
finally:
    [s.kill() for s in ALL]
    [subprocess.run(["umount", "-l", f"{root}/{d}"], stderr=subprocess.DEVNULL) for d in os.listdir(root) if os.path.isdir(f"{root}/{d}")]

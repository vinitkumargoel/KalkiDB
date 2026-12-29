"""Members of an older version in a replica set whose others write small changes in large documents without the rest of them: as long as there is
such a member, whole documents are written. Once all are new, it stops. Then an older one joins again, and one is started on data that it can't read.
usage: mixedset.py <old binary, of a version before that> <new binary> <port>      Both must be built with segments of the same size."""
import atexit, os, random, shutil, subprocess, sys, tempfile, time
import pymongo
from pymongo.errors import PyMongoError
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common.smalldocs import change, fresh

old, new, port = sys.argv[1], sys.argv[2], int(sys.argv[3])
root = tempfile.mkdtemp(prefix="mixedset"); procs = {}; r = random.Random(5)
atexit.register(lambda: [p.kill() for p in procs.values()])
def start(i, exe, *more):
    os.makedirs(f"{root}/m{i}", exist_ok=True)
    procs[i] = subprocess.Popen([exe, "--port", str(port + i), "--dashboard", "off", "--dbpath", f"{root}/m{i}", *(more or ("--replSet", "s"))], stdout=open(f"{root}/m{i}.log", "a"), stderr=subprocess.STDOUT)
def stop(i): procs[i].terminate(); procs[i].wait()
def direct(i): return pymongo.MongoClient("127.0.0.1", port + i, directConnection=True, serverSelectionTimeoutMS=20000, readPreference="secondaryPreferred")
def end(m): sys.exit(f"{m}; {root}")
def until(f, what, wait=60):
    t = time.time() + wait
    while time.time() < t:
        try:
            if f(): return
        except PyMongoError: pass
        time.sleep(.1)
    end(f"not in {wait} s: {what}")
def level():
    m = direct(0).admin.command("replSetGetStatus")["members"]
    return all(x["state"] in (1, 2) and x["optime"] == m[0]["optime"] for x in m)
def primary(): return direct(0).admin.command("hello").get("isWritablePrimary")
model = {}
def work(n):
    c = direct(0).t.c.with_options(write_concern=pymongo.WriteConcern(1))
    for _ in range(n):
        i = r.randrange(40)
        if i not in model: model[i] = fresh(r, i); c.insert_one(model[i])
        else:
            u, d = change(r, model[i])
            if d is not None: c.update_one({"_id": i}, u); model[i] = d
    until(level, "all members level")
    for i in range(3):
        if {d["_id"]: d for d in direct(i).t.c.find()} != model: end(f"member {i} has other documents")
def held(): return direct(0).admin.command("serverStatus")["kalkidb"]["resizedBytes"]

for i, b in enumerate([new, new, old]): start(i, b)
direct(0).admin.command("replSetInitiate", {"_id": "s", "settings": {"heartbeatIntervalMillis": 200, "electionTimeoutMillis": 2000}, "members": [{"_id": i, "host": f"127.0.0.1:{port + i}", "priority": 2 if i == 0 else 0} for i in range(3)]})
until(primary, "a primary"); work(500)
if held(): end("small changes although there is an older member")
stop(2); start(2, new); until(level, "level again"); time.sleep(1); work(500)
if not held(): end("no small changes although all members are new")
print("ok: with an older member, and after its upgrade")
stop(2); start(2, old)
if procs[2].wait(20) == 0: end("the older version has started on data with small changes")
print("ok: the older version refuses: " + open(f"{root}/m2.log").read().strip().splitlines()[-1][:200])
shutil.rmtree(f"{root}/m2"); start(2, old); time.sleep(.5); work(300); had = held(); work(300)
print("ok: an older member has copied everything")
[stop(i) for i in range(3)]; start(0, new, "--bind_ip", "127.0.0.1")
if {d["_id"]: d for d in direct(0).t.c.find()} != model: end("alone, a member has other documents")
c = direct(0).t.c
for i in range(200):
    u, d = change(r, model[i % 40])
    if d is not None: c.update_one({"_id": i % 40}, u); model[i % 40] = d
if {d["_id"]: d for d in c.find()} != model: end("alone, changes went wrong")
stop(0); start(0, new, "--bind_ip", "127.0.0.1")
if {d["_id"]: d for d in direct(0).t.c.find()} != model: end("alone, changes were lost")
print("ok: a member of the set started alone"); [p.kill() for p in procs.values()]; shutil.rmtree(root)

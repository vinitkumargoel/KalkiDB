"""Members of an older version in a set that has a long list of users: as long as there is such a member, each change brings all of them, which it
understands. Once all are new, a change brings only what differs. Then an older one joins again, and one is started on data that it can't read.
usage: mixedusers.py <old binary, of a version before that> <new binary> <port>"""
import atexit, os, shutil, subprocess, sys, tempfile, time
import pymongo
from pymongo.errors import PyMongoError

old, new, port = sys.argv[1], sys.argv[2], int(sys.argv[3])
root = tempfile.mkdtemp(prefix="mixedusers"); procs = {}
atexit.register(lambda: [p.kill() for p in procs.values()])
def start(i, exe):
    os.makedirs(f"{root}/m{i}", exist_ok=True)
    procs[i] = subprocess.Popen([exe, "--port", str(port + i), "--dashboard", "off", "--dbpath", f"{root}/m{i}", "--replSet", "s"], stdout=open(f"{root}/m{i}.log", "a"), stderr=subprocess.STDOUT)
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
n = 0
def work(what):
    """A few changes, which all members must have then. Gives the bytes that one takes in the log."""
    global n
    c = direct(0); was = c.admin.command("serverStatus")["opcountersRepl"] and log(0)
    for _ in range(10):
        n += 1
        c.d.command("createUser", f"n{n}", pwd="pw", roles=[], customData={"n": n}); c.d.command("updateUser", f"n{n}", customData={"n": -n})
        if n % 2: c.d.command("dropUser", f"n{n}")
    until(level, "all members level")
    all_ = [list(direct(i).admin.system.users.find()) for i in range(3)]
    if all_[1] != all_[0] or all_[2] != all_[0]: end(f"{what}: the members have different users")
    return (log(0) - was) / 25
def log(i): return sum(os.stat(f"{root}/m{i}/{f}").st_blocks * 512 for f in os.listdir(f"{root}/m{i}") if f.endswith(".seg"))

for i, b in enumerate([new, new, old]): start(i, b)
direct(0).admin.command("replSetInitiate", {"_id": "s", "settings": {"heartbeatIntervalMillis": 200, "electionTimeoutMillis": 2000}, "members": [{"_id": i, "host": f"127.0.0.1:{port + i}", "priority": 2 if i == 0 else 0} for i in range(3)]})
until(lambda: direct(0).admin.command("hello").get("isWritablePrimary"), "a primary")
c = direct(0); c.d.command("createUser", "shape", pwd="pw", roles=[])
shape = c.admin.system.users.find_one({"user": "shape"})
c.admin.system.users.insert_many([{"_id": f"d.u{i}", "user": f"u{i}", "db": "d", "credentials": shape["credentials"], "roles": []} for i in range(1200)])
whole = work("with an older member")
stop(2); start(2, new); until(level, "level again"); time.sleep(1)
work("all new"); some = work("all new")
print(f"ok: {whole:,.0f} bytes for a change with an older member, {some:,.0f} after its upgrade")
if some > whole / 5: end("a change still brings all users")
stop(2); start(2, old)
if procs[2].wait(20) == 0: end("the older version has started on data that says only what has changed")
print("ok: the older version refuses: " + open(f"{root}/m2.log").read().strip().splitlines()[-1][:200])
shutil.rmtree(f"{root}/m2"); start(2, old); until(level, "an older member has copied everything", 90); time.sleep(1); work("an older member again")
print("ok: an older member has copied everything")
stop(0); start(0, new); until(lambda: direct(0).admin.command("hello").get("isWritablePrimary"), "a primary"); work("after a start")
print("ok: after a start"); [p.kill() for p in procs.values()]; shutil.rmtree(root)

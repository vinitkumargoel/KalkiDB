"""A backup that somebody takes apart, mixes with another, or whose disk is full: the server says so and goes on when it can, and one bad part spoils nothing else."""
import glob
from lab import *

run = lambda *a: subprocess.run([PROGRAM, *a], capture_output=True, text=True, timeout=60)
bad = []
def check(good, what):
    print("ok  " if good else "BUG ", what)
    if not good:
        bad.append(what)
secret = servers.folder() + "/key"
with open(secret, "w", opener=lambda p, f: os.open(p, f, 0o600)) as f:
    f.write("S" * 48)
def saving(to, *more):
    s = Server("--replSet", "rs0", "--backupTo", to, "--backupEvery", "1", *more)
    initiate([s])
    return s
state = lambda s: s.ok({"serverStatus": 1})["kalkidb"]["backup"]
def fill(s, n, mark):
    if not until(lambda: glob.glob(s.to + "/lines/*/full/*"), 30):
        setup("no full backup")
    s.ok({"insert": "c", "documents": [{"_id": i, "of": mark} for i in range(n)]}, "t")
    had = len(glob.glob(s.to + "/lines/*/changes/**/*", recursive=True))
    until(lambda: state(s).get("secondsBehind") == 0 and len(glob.glob(s.to + "/lines/*/changes/**/*", recursive=True)) > had - 1, 20)
    time.sleep(2.5)

def made(mark, n, *more):
    to = servers.folder()
    s = saving(to, *more)
    s.to = to
    fill(s, n, mark)
    return s
def back(at, *more):
    """What a restore says, and what is in it."""
    d = servers.folder() + "/r"
    r = run("restore", "--from", at, "--dbpath", d, *more)
    if r.returncode:
        return r.stdout + r.stderr, None
    t = Server(dir=d)
    n = t.c.t.c.count_documents({}), t.c.t.c.find_one({}, {"_id": 0})
    t.kill()
    return r.stdout + r.stderr, n

# two backups with one key
one, two = made("one", 50, "--backupKey", secret), made("two", 7, "--backupKey", secret)
one.stop()
two.stop()
mix = servers.folder() + "/b"
shutil.copytree(one.to, mix)
for part in ("lines", "files"):
    shutil.copytree(f"{two.to}/{part}", f"{mix}/{part}", dirs_exist_ok=True)
said, n = back(mix, "--backupKey", secret)
check(n == (50, {"of": "one"}), f"what belongs to another backup is not taken for this one: {n}")
v = run("backup", "verify", "--from", mix, "--backupKey", secret)
check(v.returncode == 2 and "another backup" in v.stdout, f"verify tells of it: {v.stdout[-200:]}")

# a damaged part of another line
mix = servers.folder() + "/b"
shutil.copytree(one.to, mix)
os.mkdir(mix + "/lines/00old")
open(mix + "/lines/00old/about", "w").close()
said, n = back(mix, "--backupKey", secret)
check(n == (50, {"of": "one"}), f"a damaged line leaves the others alone: {said[-200:] if n is None else n}")
check(run("backup", "list", "--from", mix, "--backupKey", secret).returncode == 0, "list shows the others")
check(run("backup", "verify", "--from", mix, "--backupKey", secret).returncode == 2, "verify tells of it")

# one that is taken apart while the server runs
s = made("x", 20)
shutil.rmtree(s.to + "/lines", ignore_errors=True)
for i in range(3):
    s.ok({"insert": "c", "documents": [{"of": "later"}]}, "t")
    time.sleep(1.5)
check(until(lambda: state(s)["state"] != "ok", 60), f"the server notices that its backup is gone: {state(s)['state']}")
v = run("backup", "verify", "--from", s.to)
check(v.returncode == 2 or glob.glob(s.to + "/lines/*/about"), f"verify does not call it whole: {v.returncode} {v.stdout[-200:]}")
s.kill()

# a full disk, and then less is to be kept
disk = servers.folder()
if subprocess.run(["mount", "-t", "tmpfs", "-o", "size=150m", "none", disk], capture_output=True).returncode == 0:
    try:
        os.mkdir(disk + "/bk")
        s = saving(disk + "/bk", "--backupFull", "0.001", "--backupKeep", "7")
        for i in range(400):
            s.ok({"update": "c", "updates": [{"q": {"_id": f"x{i % 4}-{j}"}, "u": {"x": Binary(os.urandom(100_000))}, "upsert": True} for j in range(10)]}, "t")
            time.sleep(0.3)
            if state(s)["state"] == "failing":
                break
        else:
            setup("the disk is not full")
        s.stop()
        s.more = ["0.0001" if m == "7" else m for m in s.more]
        if not s.start():
            setup(s.log()[-1500:])
        until(lambda: s.run({"hello": 1}).get("isWritablePrimary"))
        check(until(lambda: state(s)["state"] == "ok", 90), f"saving goes on when less is to be kept: {state(s)}")
        fulls = lambda: glob.glob(disk + "/bk/lines/*/full/*")
        check(until(lambda: len(fulls()) <= 2, 60), f"what is too old goes: {len(fulls())} full backups are there")
        room = lambda: shutil.disk_usage(disk).free
        check(until(lambda: room() > 30 << 20, 60), f"and its files with it: {room() >> 20} MB are free")
        s.kill()
    finally:
        subprocess.run(["umount", "-l", disk])

# somebody writes into what a restore makes
s = made("x", 10)
c = s.c
for i in range(100):
    c.shop.o.insert_many([{"_id": i * 1000 + j, "p": "x" * 300} for j in range(1000)])
time.sleep(4)
said = []
t = threading.Thread(target=lambda: said.append(attempt(lambda: pymongo.MongoClient("127.0.0.1", s.port, directConnection=True).admin.command("restoreBackup", 1, database="shop", suffix="_r"))))
t.start()
mine = None
while t.is_alive() and mine is None:
    if "shop_r" in c.list_database_names():
        mine = attempt(lambda: c.shop_r.o.insert_many([{"_id": "mine"}, {"_id": 99999}]).inserted_ids)
t.join()
print("  ", mine, str(said)[:300])
if isinstance(mine, list):
    check(c.shop_r.o.find_one({"_id": "mine"}) is not None, "what somebody else wrote stays when a restore fails")
verdict(bool(bad), f"{len(bad)} things are not as they should be" if bad else "what is missing is told")

"""--compress on a small btrfs disk: every document must come back as it was written while files are compressed, cleaned and the server is
killed; text must take less space, and pictures no more; and a full disk must refuse writes, lose nothing and take writes again after deletes.
usage: shrink.py <server binary> <port> [seconds] [seed]      needs root, btrfs-progs and pymongo
Build the server with --features tiny-segments, so that files fill up, get compressed and are cleaned within seconds."""
import os, random, shutil, signal, subprocess, sys, tempfile, threading, time
import pymongo
from pymongo.errors import OperationFailure, PyMongoError

exe, port = sys.argv[1], int(sys.argv[2])
secs, seed = float(sys.argv[3]) if len(sys.argv) > 3 else 60, int(sys.argv[4]) if len(sys.argv) > 4 else 1
root = tempfile.mkdtemp(prefix="shrink"); log = root + "/log"; running = []
WORDS = [bytes(random.Random(i).choices(b"abcdefghijklmnopqrstuvwxyz", k=3 + i % 7)).decode() for i in range(500)]

def start(data, *more, ok=True):
    p = subprocess.Popen([exe, "--port", str(port), "--dbpath", data, "--dashboard", "off", *more], stdout=open(log, "a"), stderr=subprocess.STDOUT); running.append(p)
    c = pymongo.MongoClient("127.0.0.1", port, serverSelectionTimeoutMS=300, retryWrites=False)
    for _ in range(100):
        try: c.admin.command("ping"); return p, c
        except PyMongoError:
            if p.poll() is not None: break
    assert not ok, open(log).read()[-1500:]
    return p, None
def end(p, c, how): c.close(); p.send_signal(how); code = p.wait(60); assert code == (0 if how == signal.SIGTERM else -how), code
def disk(name, mb):
    f, d = f"{root}/{name}.img", f"{root}/{name}"; os.mkdir(d)
    with open(f, "wb") as x: x.truncate(mb << 20)
    subprocess.run(["mkfs.btrfs", "-q", f], check=True); subprocess.run(["mount", "-o", "loop,noatime", f, d], check=True); return d
def used(d): os.sync(); s = os.statvfs(d); return (s.f_blocks - s.f_bfree) * s.f_frsize
def shrunk(c): return c.admin.command("serverStatus")["sandpiperdb"]["segmentsCompressed"]
def value(r, kind): return " ".join(r.choices(WORDS, k=r.randrange(20, 900))) if kind == "text" else r.randbytes(r.randrange(2000, 40000))

def same(kind, args=("--compress",)):
    """Writers with a model each, kills in between, and what the disk needs at the end."""
    d = disk(kind + str(len(args)), 600); before = used(d); have = [{} for _ in range(4)]; sure = [None] * 4; R = random.Random(seed); stop = threading.Event()
    def write(t, c, turn):
        r = random.Random(f"{seed} {t} {turn}"); m = have[t]
        while not stop.is_set():
            i = r.randrange(1500) * 4 + t; v = value(r, kind); gone = r.random() < .1
            try: c.db.c.delete_one({"_id": i}) if gone else c.db.c.replace_one({"_id": i}, {"_id": i, "v": v}, upsert=True)
            except PyMongoError: sure[t] = (i, m.get(i), None if gone else v); return  # it may have been done or not
            if gone: m.pop(i, None)
            else: m[i] = v
    turns = max(2, int(secs / 10)); total = 0
    for turn in range(turns):
        p, c = start(d + "/data", *args); stop.clear()
        got = {x["_id"]: x["v"] for x in c.db.c.find()}
        for t, s in enumerate(sure):
            if s: assert got.get(s[0]) in s[1:], "neither the old nor the new version"; have[t].pop(s[0], None); have[t].update({s[0]: got[s[0]]} if s[0] in got else {}); sure[t] = None
        want = {k: v for m in have for k, v in m.items()}; assert got == want, (len(got), len(want), [k for k in want if got.get(k) != want[k]][:5])
        ts = [threading.Thread(target=write, args=(t, c, turn)) for t in range(4)]; [x.start() for x in ts]; time.sleep(R.uniform(3, 7)); total += shrunk(c)
        if R.random() < .7: p.kill(); [x.join() for x in ts]; c.close(); p.wait()
        else: stop.set(); [x.join() for x in ts]; end(p, c, signal.SIGTERM)
    p, c = start(d + "/data", *args); n = -1
    while args and n != shrunk(c): n = shrunk(c); time.sleep(4)
    got = {x["_id"]: x["v"] for x in c.db.c.find()}; [got.pop(s[0], None) for s in sure if s]; want = {k: v for m in have for k, v in m.items() if k not in [s[0] for s in sure if s]}
    assert got == want; assert c.db.command("validate", "c", full=True)["valid"]
    took, files = used(d) - before, c.admin.command("serverStatus")["sandpiperdb"]["logBytes"]; total += shrunk(c); end(p, c, signal.SIGTERM); subprocess.run(["umount", d], check=True)
    print(f"{kind} {' '.join(args) or 'without'}: OK, {turns} starts, {total} files compressed, {files >> 20} MB of files take {took >> 20} MB"); return total, took / files

def full(args):
    """Fills the disk as fast as it goes, with what can't be compressed. That btrfs says too late how much is taken once made a delete impossible."""
    d = disk("full" + str(len(args)), 300); p, c = start(d + "/data", *args); have = [set() for _ in range(4)]
    def fill(t):
        refused, i = 0, t << 20
        while refused < 10:
            i += 1
            try: c.db.c.insert_one({"_id": i, "v": os.urandom(60000)}); have[t].add(i); refused = 0
            except OperationFailure as e: assert e.code == 14031, e; refused += 1; time.sleep(.05)
    for turn in range(3):
        have = [set() for _ in range(4)]; bad = []
        def run(t):
            try: fill(t)
            except Exception as e: bad.append(e)
        ts = [threading.Thread(target=run, args=(t,)) for t in range(4)]; [x.start() for x in ts]; [x.join() for x in ts]; assert not bad, (bad[0], open(log).read()[-800:])
        end(p, c, [signal.SIGKILL, signal.SIGTERM][turn % 2]); p, c = start(d + "/data", *args)
        got = {x["_id"] for x in c.db.c.find({}, {"_id": 1})}; assert got == set().union(*have), (len(got), sum(map(len, have)))
        assert c.db.c.delete_many({}).deleted_count == len(got) > 1000; until = time.time() + 60
        while True:
            try: c.db.c.insert_one({"_id": 1, "v": b"x" * 900000}); c.db.c.delete_one({"_id": 1}); break
            except OperationFailure as e: assert e.code == 14031 and time.time() < until, e; time.sleep(.2)
    end(p, c, signal.SIGTERM); subprocess.run(["umount", d], check=True); print(f"full disk {' '.join(args)}: OK, {len(got)} documents fitted")

try:
    if subprocess.run(["stat", "-f", "-c", "%T", root], capture_output=True, text=True).stdout.strip() != "btrfs":
        p, c = start(root + "/no", "--compress", ok=False); assert p.wait(10) == 1 and "needs --dbpath on a btrfs" in open(log).read()
    n, part = same("text"); assert n > 5 and part < .6, (n, part)
    n, part = same("pictures"); assert n == 0 and part < 1.3, (n, part)
    full(()); full(("--compress",))
    t = open(log, errors="replace").read(); assert "panicked" not in t and "could not be compressed" not in t, t[-2000:]
    print("OK")
finally:
    [p.kill() for p in running if p.poll() is None]; time.sleep(.3)
    [subprocess.run(["umount", "-l", f"{root}/{d}"], stderr=subprocess.DEVNULL) for d in os.listdir(root) if os.path.isdir(f"{root}/{d}")]; shutil.rmtree(root, ignore_errors=True)

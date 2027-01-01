"""A backup whose newest changes are gone is not taken for a whole one: list, verify and restore say so. And what a restore must not do."""
import glob
from lab import *

run = lambda *a: subprocess.run([PROGRAM, *a], capture_output=True, text=True, timeout=60)
bk = servers.folder()
s = Server("--replSet", "rs0", "--backupTo", bk, "--backupEvery", "1")
initiate([s])
files = lambda: sorted(glob.glob(bk + "/lines/*/changes/**/*", recursive=True), key=lambda f: os.path.basename(f) if os.path.isfile(f) else "")
if not until(lambda: glob.glob(bk + "/lines/*/full/*"), 30):
    setup("no full backup")
for i in range(4):
    n = len(files())
    s.ok({"insert": "c", "documents": [{"_id": i * 10 + j} for j in range(10)]}, "t")
    if not until(lambda: len(files()) > n, 20):
        setup("no changes saved")
    time.sleep(1.2)
s.ok({"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"t": bson.Timestamp(0, 0), "u": {"t": bson.Timestamp(0, 0)}}}}]}, "t")
time.sleep(2.5)
s.ok({"restoreBackup": 1, "database": "t", "suffix": "_r"}) if until(lambda: s.run({"restoreBackup": 1, "database": "t", "suffix": "_q"})["ok"] == 1, 20) else setup("no restoreBackup")
got = s.c.t_r.c.find_one({"_id": 1})
s.stop()
bad = []
def check(good, what):
    print("ok  " if good else "BUG ", what)
    if not good:
        bad.append(what)
check(got and got.get("t") == bson.Timestamp(0, 0), f"an empty timestamp comes back as it was: {got}")
r = run("backup", "verify", "--from", bk)
check(r.returncode == 0, f"a whole backup is fine: {r.stdout[-300:]}")

def damaged(name, change, code=2):
    copy = servers.folder() + "/b"
    shutil.copytree(bk, copy)
    change(copy)
    v, l, t = run("backup", "verify", "--from", copy), run("backup", "list", "--from", copy), run("restore", "--from", copy, "--dbpath", servers.folder() + "/r")
    check(v.returncode == code, f"{name}: verify ends with {v.returncode}: {v.stdout.strip()[-200:]}")
    return l.stdout, t
of = lambda at: sorted((f for f in glob.glob(at + "/lines/*/changes/**/*", recursive=True) if os.path.isfile(f)), key=os.path.basename)
l, t = damaged("without the last changes", lambda at: [os.remove(f) for f in of(at)[-3:]])
check("missing" in l, "list says it")
check("WARNING" in t.stdout and "missing" in t.stdout, f"restore says it: {t.stdout[:300]}")
l, t = damaged("without some in the middle", lambda at: [os.remove(f) for f in of(at)[-5:-3]])
check("missing" in l and "WARNING" in t.stdout, "list and restore say it")
l, t = damaged("with a writer that can't be read", lambda at: os.truncate(glob.glob(at + "/lines/*/writer")[0], 0))
check(t.returncode == 0 and "WARNING" in t.stdout, "restore goes on and says it")
def neither(at, n):
    [os.remove(f) for f in of(at)[-n:]]
    [os.remove(f) for f in glob.glob(at + "/lines/*/writer")]
for n in (3, 0):
    l, t = damaged(f"without the writer, {n or 'all'} changes gone too", lambda at: neither(at, n))
    check(t.returncode == 0 and "WARNING" in t.stdout, "restore goes on and says it")

# two at once: one of them, and it is whole
for _ in range(5):
    d = servers.folder()
    two = [subprocess.Popen([PROGRAM, "restore", "--from", bk, "--dbpath", d], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True) for _ in range(2)]
    said = [p.communicate()[0] for p in two]
    if sorted(p.returncode == 0 for p in two) != [False, True] or not os.path.exists(d + "/catalog"):
        check(False, f"two restores into one directory: {said}")
        break
# nobody reads what it says
p = subprocess.Popen([PROGRAM, "restore", "--from", bk, "--dbpath", servers.folder()], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
p.stdout.close()
p.stderr.read()
check(p.wait() == 0, f"a restore whose output nobody reads ends with {p.returncode}")
verdict(bool(bad), f"{len(bad)} things are not as they should be" if bad else "what is missing is told")

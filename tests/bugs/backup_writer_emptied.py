"""The member that saves the changes loses its data and is started empty: another one goes on without a gap. Where none has the changes any more, one goes on with a gap, and says so. One whose address is changed goes on soon."""
from lab import *
from door_lab import check, done

to = servers.folder()
s = replset(3, "--backupTo", to, "--backupEvery", "1")
c = pymongo.MongoClient([f"127.0.0.1:{x.port}" for x in s], replicaSet="rs0", w="majority", serverSelectionTimeoutMS=30000)
over, n, marks = [False], [0], []


def write():
    while not over[0]:
        r = attempt(lambda: c.d.command("insert", "c", documents=[{"_id": n[0]}], writeConcern={"w": "majority"}))
        if isinstance(r, str):
            continue
        n[0] += 1
        marks.append((r["operationTime"], n[0]))
        time.sleep(.02)


def writer():
    for l in os.listdir(f"{to}/lines"):
        b = attempt(lambda: open(f"{to}/lines/{l}/writer", "rb").read())
        for x in s:
            if not isinstance(b, str) and f"127.0.0.1:{x.port}".encode() in b and b"lacks" not in b:
                return x


def tool(*a):
    r = subprocess.run([PROGRAM, *a], capture_output=True, text=True, timeout=120)
    return r.returncode, r.stdout + r.stderr


c.d.c.find_one()
t = threading.Thread(target=write)
t.start()
ready = until(lambda: writer() and tool("backup", "list", "--from", to)[0] == 0 and "full" in tool("backup", "list", "--from", to)[1], 60)
time.sleep(4)
x = writer()
print("writes:", s.index(x))
x.kill()
shutil.rmtree(x.dir)
os.mkdir(x.dir, 0o700)
x.start()
time.sleep(20)
over[0] = True
t.join()
time.sleep(4)
logs = "".join(y.log() for y in s)
check("no longer goes back" not in logs, "nobody begins behind a gap")
print("gave it up:", "leaves it to another member" in x.log(), "now:", s.index(writer()))
bad = []
for ts, k in marks[len(marks) // 3::len(marks) // 6]:
    d = f"{to}-r{k}"
    code, said = tool("restore", "--from", to, "--before", f"{ts.time}:{ts.inc}", "--dbpath", d)
    if code:
        bad.append((k, said[-200:]))
        continue
    q = Server(dir=d)
    got = q.c.d.c.count_documents({})
    q.kill()
    if got != k - 1:
        bad.append((k, got))
check(not bad and ready, f"every moment can be brought back: {bad[:3]}")
# the one that saves gets another address
x = writer()
if primary(x):
    attempt(x.run, {"replSetStepDown": 60, "force": True})
    until(lambda: any(primary(y) for y in s if y is not x), 30)
old = x.port
x.stop()
x.port = servers.free_port()
x._c = None
x.start()
p = next(y for y in s if y is not x and primary(y))
conf = p.c.admin.command("replSetGetConfig")["config"]
conf["version"] += 1
for m in conf["members"]:
    if m["host"] == f"127.0.0.1:{old}":
        m["host"] = f"127.0.0.1:{x.port}"
        m["priority"] = 1
since = time.time()
said = attempt(p.ok, {"replSetReconfig": conf})
check(until(writer, 60), f"saving goes on with a new address: {str(said)[:150]}")
took = time.time() - since
print("after", round(took, 1), "s")
check(took < 45, "it does so soon")
[y.kill() for y in s]
done()

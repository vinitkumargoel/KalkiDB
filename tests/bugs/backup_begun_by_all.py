"""Members that begin a backup at the same moment begin one: with different secrets one of them has it and the others say so. What tells who saves may be damaged, and a line that can't be read keeps its number. What a restore left is gone after the next start."""
from lab import *

bad, home = [], servers.folder()
for k in ("k1", "k2"):
    with open(f"{home}/{k}", "w", opener=lambda p, f: os.open(p, f, 0o600)) as f:
        f.write(k * 30)


def tool(*a):
    r = subprocess.run([PROGRAM, *a], capture_output=True, text=True, timeout=120)
    return r.returncode, r.stdout + r.stderr


def state(s):
    return attempt(lambda: s.c.admin.command("serverStatus")["kalkidb"].get("backup") or {})


def again(all_, to, keys):
    for s in all_:
        s.stop()
    for s, k in zip(all_, keys):
        s.more, s._c = ["--replSet", "rs0", "--backupTo", to, "--backupEvery", "1", "--backupKey", f"{home}/{k}"], None
    t = [threading.Thread(target=s.start) for s in all_]
    [x.start() for x in t]
    [x.join() for x in t]


s = replset(3)
first = None
for n in range(4):
    to = f"{home}/b{n}"
    os.mkdir(to)
    for x in s:
        if os.path.exists(f"{x.dir}/saved-to"):
            os.remove(f"{x.dir}/saved-to")
    again(s, to, ["k1", "k2", "k2"] if n < 3 else ["k1"] * 3)
    if not until(lambda: os.path.isdir(f"{to}/lines") and any(os.path.isdir(f"{to}/lines/{l}/full") or os.listdir(f"{to}/lines/{l}") for l in os.listdir(f"{to}/lines")), 40):
        bad.append(f"no backup begins: {[state(x) for x in s]}"[:400])
        break
    time.sleep(3)
    good = [k for k in ("k1", "k2") if "is not the one" not in (r := tool("backup", "verify", "--from", to, "--backupKey", f"{home}/{k}"))[1]]
    print(n, good, [str(state(x).get("state")) for x in s])
    if len(good) != 1:
        bad.append(f"round {n}: {good} open what is there")
        break
    # (until the first full backup is done something is missing)
    until(lambda: tool("backup", "verify", "--from", to, "--backupKey", f"{home}/{good[0]}")[0] == 0, 30)
    c, said = tool("backup", "verify", "--from", to, "--backupKey", f"{home}/{good[0]}")
    if "left out" in said or "belongs to another" in said or "damaged" in said or "secret" in said:
        bad.append(f"round {n}: a part of the backup is another's: {said[-300:]}")
        break

if not bad and len(l := os.listdir(f"{to}/lines")) != 1:
    bad.append(f"one replica set has begun several backups at once: {l}")
if not bad:
    # all have the same secret now, and what says who writes goes bad
    until(lambda: any(state(x).get("state") == "saves" or "ok" in str(state(x).get("state")) for x in s), 5)
    writer = lambda: next((f"{to}/lines/{l}/writer" for l in os.listdir(f"{to}/lines") if os.path.exists(f"{to}/lines/{l}/writer")), None)
    until(writer, 30)
    for x in s:
        x.stop()
    b = bytearray(open(writer(), "rb").read())
    b[-1] ^= 1
    open(writer(), "wb").write(b)
    again(s, to, ["k1"] * 3)
    if not until(lambda: open(writer(), "rb").read() != bytes(b), 130):
        bad.append(f"a damaged note of who saves stops the backup: {[state(x) for x in s]}"[:400])
    print("writer written anew:", not bad)
[x.kill() for x in s]

# a line that can't be read
to = f"{home}/one"
os.mkdir(to)
o = Server("--replSet", "rs1")
initiate([o], "rs1")
o.stop()
shutil.copytree(o.dir, old := f"{home}/old")
back = lambda: (shutil.rmtree(o.dir), shutil.copytree(old, o.dir), os.chmod(o.dir, 0o700))
ids = []
for n in range(3):
    o.more, o._c = ["--replSet", "rs1", "--backupTo", to, "--backupEvery", "1", "--backupKey", f"{home}/k1"], None
    o.start()
    until(lambda: primary(o), 20)
    o.c.shop.a.insert_one({"_id": n})
    if not until(lambda: os.path.isdir(f"{to}/lines") and len(os.listdir(f"{to}/lines")) > n and state(o).get("fullBackups"), 30):
        print("no new line", n, state(o))
    time.sleep(3)
    lines = sorted(os.listdir(f"{to}/lines"))
    print(lines)
    if len(lines) != n + 1:
        bad.append(f"after {n + 1} beginnings there are the lines {lines}")
    o.stop()
    if n == 1:
        p = f"{to}/lines/{lines[0]}/about"
        b = bytearray(open(p, "rb").read())
        b[-1] ^= 1
        open(p, "wb").write(b)
    back()

# a restore that was cut off
os.makedirs(f"{o.dir}/restore-stage/data")
open(f"{o.dir}/restore-stage/data/x", "w").write("plain")
o.start()
if not until(lambda: not os.path.exists(f"{o.dir}/restore-stage"), 5):
    bad.append("what a restore left in the data directory stays there")
verdict(bool(bad), "; ".join(bad) or "one backup, whoever begins it")

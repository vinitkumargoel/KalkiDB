"""`--backupTo`: whatever happens to a server or a set, another disk has its data from seconds ago, and any moment before that.
Build with --features tiny-segments: another member then takes over from a lost one after seconds, not minutes."""
import os
import shutil
import socket
import subprocess
import threading
import time

from pymongo import ReadPreference
from pymongo.errors import PyMongoError

from cluster import ROOT, Server, free_port
from restore import Work, differs, middle, moment, stamp, state
from tests import admin, test

DAY = 86400


def place(cx, name="archive"):
    path = f"{ROOT}/{name}{len(os.listdir(ROOT))}"
    os.mkdir(path)
    os.chmod(path, 0o777)
    return path


def tool(cx, *a, key=None, env=None):
    r = subprocess.run([cx.binary, *a, *(["--backupKey", key] if key else [])], capture_output=True, text=True, timeout=200, env={**os.environ, **(env or {})})
    return r.returncode, r.stdout + r.stderr


def status(s):
    return s.raw({"serverStatus": 1})["kalkidb"]["backup"]


def until(f, seconds=40):
    end = time.time() + seconds
    while time.time() < end:
        try:
            if f():
                return True
        except Exception:  # a server that starts
            pass
        time.sleep(0.1)
    return False


def settled(s):
    """Waits until all that is there now is saved."""
    ts = s.raw({"serverStatus": 1})["localTime"]
    ok = until(lambda: status(s)["state"] == "ok" and status(s)["savedUpTo"] > ts)
    return [] if ok else [f"the backup does not get along: {status(s)}, {s.tail()}"]


def back(cx, at, check, before=None, key=None, name="rs0", line=None, env=None):
    """Restores and looks at the result."""
    to = Server(cx.binary, ["--replSet", name] if name else [])
    code, said = tool(cx, "restore", "--from", at, "--dbpath", to.dir, *(["--before", before] if before else []), *(["--line", line] if line else []), key=key, env=env)
    if code:
        return [f"restore before {before} fails: {said}"]
    to.start()
    if name:
        r = to.raw({"replSetInitiate": {"_id": name, "members": [{"_id": 0, "host": to.address}]}})
        if r["ok"] != 1 or not until(lambda: to.raw({"hello": 1})["isWritablePrimary"]):
            return [f"the restored data makes no set: {r}"]
        time.sleep(0.5)  # what an $out left behind goes now
    c = to.client()
    bad = check(c)
    bad += [f"{d}.{n} is damaged" for d in ("app", "lab") for n in c[d].list_collection_names(filter={"type": "collection"}) if not n.startswith("system.") and not c[d].command("validate", n, full=True)["valid"]]
    to.kill()
    shutil.rmtree(to.dir)
    return [f"before {before}: {b}\n{said}" for b in bad]


def make_key(cx):
    path = f"{ROOT}/secret{len(os.listdir(ROOT))}"
    with open(path, "w") as f:
        f.write("a secret for tests, " + "x" * cx.R.randrange(12, 60))
    os.chmod(path, 0o600)  # what others can read gets a warning
    return path


@test("Replication")
def any_moment_from_another_disk(cx):
    """The server is killed again and again while everything changes, and in the end its data is deleted. Each moment comes back exactly."""
    at, key = place(cx), make_key(cx) if cx.seed % 2 else None
    rs = cx.set(1, net=False, args=["--backupTo", at, "--backupEvery", "1", "--backupFull", "0.0015", *(["--backupKey", key] if key else []), *(["--compress"] if cx.seed % 3 else [])])
    s, bad, moments, n, end = rs.servers[0], [], [], 0, time.time() + cx.seconds
    round = 0
    until(lambda: status(s).get("lastFullBackup"))
    while time.time() < end and not bad:
        w = Work(s, cx.seed * 100 + round) if round == 0 else Work.again(s, cx.seed * 100 + round)
        for _ in range(3):
            time.sleep(cx.R.uniform(0.5, 1.5))
            moments.append(w.hold(lambda: moment(s.client())))
        bad += w.end()
        n += w.n
        last = state(s.client())
        if round % 2:
            bad += settled(s)
            s.kill()
        else:
            s.stop()
        if time.time() < end:
            s.start()
            if not until(lambda: s.raw({"hello": 1})["isWritablePrimary"]):
                return bad + ["it does not start again"]
        round += 1
    if s.up:
        bad += settled(s)
        s.stop()
    shutil.rmtree(s.dir)
    code, said = tool(cx, "backup", "verify", "--from", at, key=key)
    if code or "Note:" in said:
        bad.append(f"verify answers {code}: {said}")
    bad += back(cx, at, lambda c: differs(last, state(c)), key=key, name=rs.name)
    for want, names in cx.R.sample(moments, min(5, len(moments))):
        bad += back(cx, at, lambda c: differs(want, state(c)), before=cx.R.choice(names), key=key, name=rs.name)
    code, said = tool(cx, "backup", "list", "--from", at, key=key)
    fulls = int(said.split("Full backups: ")[1].split("\n")[0])
    if code or said.count("Line ") != 1 or said.count(" to 2") != 1:
        bad.append(f"list answers {code}: {said}")
    cx.note.append(f"{round} starts, {n} changes, {fulls} full backups, {'encrypted' if key else 'plain'}")
    os.makedirs(s.dir)
    s.args = [a for a in s.args if a != "--compress"]
    s.start()
    return bad


@test("Replication")
def another_member_goes_on_with_the_backup(cx):
    """All members have the same --backupTo. Whichever is killed, all that a majority had is in the backup, without a gap, and nothing that was undone."""
    at = place(cx)
    rs = cx.set(3, args=["--backupTo", at, "--backupEvery", "1", "--backupFull", "0.002"])
    bad, sure, i, end = [], [], 0, time.time() + cx.seconds * 2
    writers = set()
    until(lambda: any(status(s).get("lastFullBackup") for s in rs.servers))
    c = rs.client(w="majority")
    lost = 0
    while time.time() < end:
        for _ in range(300):
            c.app.seq.insert_one({"_id": i, "x": "x" * cx.R.randrange(1000)})
            sure.append(i)
            i += 1
        writer = [s for s in rs.servers if s.up and status(s)["state"] == "ok"]
        writers |= {s.name for s in writer}
        if len(writer) > 1:
            cx.note.append("two wrote at once")
        p = rs.primary()
        if cx.R.random() < 0.5 and writer:
            victim = writer[0]
            victim.kill()
        else:
            # what it writes alone must never be in the backup
            victim = p
            rs.net.split([p], [s for s in rs.servers if s is not p])
            for k in range(20):
                p.raw({"insert": "seq", "documents": [{"_id": f"undone {i} {k}"}], "writeConcern": {"w": 1}}, "app")
                lost += 1
            time.sleep(2)
        time.sleep(cx.R.uniform(3, 8))
        rs.net.heal()
        if not victim.up:
            victim.start()
        rs.wait_healthy()
    ok = until(lambda: any(status(s)["state"] == "ok" and status(s)["secondsBehind"] < 2 for s in rs.servers))
    time.sleep(4)
    if not ok:
        bad.append(f"nobody saves: {[status(s) for s in rs.servers]}")
    def check(c):
        got = {d["_id"] for d in c.app.seq.find({}, {"_id": 1})}
        there = {d["_id"] for d in rs.client().app.seq.find({}, {"_id": 1})}
        return [f"{len(there - got)} of {len(there)} documents are missing, {len(got - there)} are too many, {len(set(sure) - got)} confirmed ones are lost: {sorted(map(str, got ^ there))[:5]}"] if got != there or set(sure) - got else []
    code, said = tool(cx, "backup", "verify", "--from", at)
    if code or "Note:" in said:
        bad.append(f"verify answers {code}: {said}")
    if said and (l := tool(cx, "backup", "list", "--from", at)[1]).count("Line ") != 1:
        bad.append(f"more than one line: {l}")
    bad += back(cx, at, check, name=rs.name)
    cx.note.append(f"{i} writes, {len(writers)} members wrote the backup, {lost} writes undone")
    return bad


@test("Replication")
def a_backup_in_trouble(cx):
    """A place that is away, empty, damaged or for someone else: the database goes on, says what is wrong, and never spoils what is there."""
    at, key, bad = place(cx), make_key(cx), []
    rs = cx.set(1, net=False, args=["--backupTo", at, "--backupEvery", "1", "--backupFull", "0.002", "--backupKey", key])
    s = rs.servers[0]
    c = s.client()
    c.app.c.insert_many([{"_id": i, "x": os.urandom(50)} for i in range(2000)])
    if not until(lambda: status(s).get("lastFullBackup")):
        return [f"no full backup: {status(s)}"]
    bad += settled(s)
    # the disk goes away, and is there as an empty directory
    for empty in False, True:
        os.rename(at, at + ".away")
        if empty:
            os.mkdir(at)
        c.app.c.insert_one({"_id": f"away {empty}"})
        if not until(lambda: status(s)["state"] == "failing"):
            bad.append(f"empty {empty}: nothing is said: {status(s)}")
        why = status(s).get("message", "")
        if not any(x in why for x in (["does not exist"] if not empty else ["is empty, but this server has saved to it before", "is gone: see"])):
            bad.append(f"empty {empty}: {why}")
        if empty:
            if os.listdir(at):
                bad.append(f"it writes to a place that is not mounted: {os.listdir(at)}")
            shutil.rmtree(at)
        os.rename(at + ".away", at)
        bad += settled(s)
    whole = lambda c: differs({k: v for k, v in state(s.client()).items() if k != "users"}, {k: v for k, v in state(c).items() if k != "users"})
    bad += back(cx, at, whole, key=key, name=rs.name)
    # keys
    other = make_key(cx) + "2"
    with open(other, "w") as f:
        f.write("another secret, long enough for this")
    for k, why in (None, "is encrypted"), (other, "is not the one"):
        for a in ("backup", "list"), ("backup", "verify"), ("restore", "--dbpath", f"{at}.no"):
            code, said = tool(cx, *a, "--from", at, key=k)
            if code != 1 or why not in said or os.path.exists(f"{at}.no"):
                bad.append(f"{a} with the wrong key: {code}, {said}")
    # an older state of the data comes back: what the backup has must stay
    want = state(s.client())
    old = f"{s.dir}.old"
    s.stop()
    shutil.copytree(s.dir, old)
    s.start()
    until(lambda: s.raw({"hello": 1})["isWritablePrimary"])
    s.client().app.c.insert_one({"_id": "only in the first line"})
    bad += settled(s)
    s.stop()
    shutil.rmtree(s.dir)
    os.rename(old, s.dir)
    s.start()
    until(lambda: s.raw({"hello": 1})["isWritablePrimary"])
    s.client().app.c.insert_one({"_id": "only in the second line"})
    if not until(lambda: tool(cx, "backup", "list", "--from", at, key=key)[1].count("Any moment") == 2 and "none" not in tool(cx, "backup", "list", "--from", at, key=key)[1]):
        bad.append(f"no second line: {tool(cx, 'backup', 'list', '--from', at, key=key)[1]} {status(s)} {s.tail(3000)}")
        return bad
    bad += settled(s)
    said = tool(cx, "backup", "list", "--from", at, key=key)[1]
    lines = [x.split()[1].rstrip(",") for x in said.split("\n") if x.startswith("Line ")]
    has = lambda yes, no: lambda c: [] if c.app.c.find_one({"_id": yes}) and not c.app.c.find_one({"_id": no}) else [f"not what {yes!r} says"]
    # (two full backups, so that there is another one when the newest is damaged)
    if not until(lambda: status(s)["fullBackups"] >= 2):
        bad.append(f"no second full backup: {status(s)}")
    one, two = "only in the first line", "only in the second line"
    bad += back(cx, at, has(two, one), key=key, name=rs.name)
    bad += back(cx, at, has(one, two), key=key, name=rs.name, line=lines[0])
    s.stop()
    # damage: the newest full backup is passed over, and damaged changes are named
    fulls = sorted(os.listdir(f"{at}/lines/{lines[1]}/full"))
    copy = f"{at}.damaged"
    shutil.copytree(at, copy)
    with open(f"{copy}/lines/{lines[1]}/full/{fulls[-1]}", "r+b") as f:
        f.seek(60)
        f.write(b"damage")
    code, said = tool(cx, "backup", "verify", "--from", copy, key=key)
    if code != 2 or "DAMAGED: the full backup" not in said:
        bad.append(f"verify of a damaged backup: {code}, {said}")
    bad += back(cx, copy, has(two, one), key=key, name=rs.name)
    parts = sorted(f"{d}/{f}" for d, _, fs in os.walk(f"{copy}/lines/{lines[0]}/changes") for f in fs)
    with open(parts[-1], "r+b") as f:
        f.truncate(os.path.getsize(parts[-1]) - 7)
    code, said = tool(cx, "restore", "--from", copy, "--line", lines[0], "--dbpath", f"{at}.no", key=key)
    if not (code == 1 and "changes are damaged" in said and not os.path.exists(f"{at}.no")):
        bad.append(f"damaged changes: {code}, {said}")
    code, said = tool(cx, "backup", "verify", "--from", copy, key=key)
    if code != 2 or "DAMAGED: the changes" not in said:
        bad.append(f"verify of damaged changes: {code}, {said}")
    code, said = tool(cx, "backup", "verify", "--from", at, key=key)
    if code:
        bad.append(f"verify: {code}, {said}")
    s.start()
    return bad


@test("Replication")
def old_backups_go(cx):
    """What is older than --backupKeep goes, every moment since then can still be brought back, and files that nobody needs are deleted."""
    at, bad = place(cx), []
    keep = 12  # seconds
    rs = cx.set(1, net=False, args=["--backupTo", at, "--backupEvery", "1", "--backupFull", "0.001", "--backupKeep", str(keep / DAY)])
    s = rs.servers[0]
    c, moments, end = s.client(), [], time.time() + max(30, cx.seconds)
    i = 0
    while time.time() < end:
        c.app.c.insert_many([{"_id": i + k, "x": os.urandom(500)} for k in range(200)])
        c.app.c.delete_many({"_id": {"$lt": i - 2000}})
        i += 200
        moments.append((time.time(), moment(c)))
        time.sleep(0.4)
    bad += settled(s)
    s.stop()
    now = time.time()
    line = f"{at}/lines/{os.listdir(at + '/lines')[0]}"
    fulls = sorted(os.listdir(f"{line}/full"))
    parts = [f for _, _, fs in os.walk(f"{line}/changes") for f in fs]
    if not 3 <= len(fulls) <= 9 or len(parts) > 40:
        bad.append(f"{len(fulls)} full backups and {len(parts)} parts are left after {max(30, cx.seconds)} s")
    young = [m for m in moments if now - m[0] < keep - 2]
    for _, (want, names) in [young[0]] + cx.R.sample(young, 2):
        bad += back(cx, at, lambda c: differs(want, state(c)), before=cx.R.choice(names), name=rs.name)
    code, said = tool(cx, "restore", "--from", at, "--before", moments[0][1][1][0], "--dbpath", f"{at}.no")
    if code != 1 or "no full backup from before" not in said:
        bad.append(f"too long ago: {code}, {said}")
    code, said = tool(cx, "backup", "verify", "--from", at)
    if code:
        bad.append(f"verify: {code}, {said}")
    # nothing that a backup lacks may go, and what nobody names goes once it is a day old
    used = len([f for _, _, fs in os.walk(f"{at}/files") for f in fs])
    for d, _, fs in os.walk(f"{at}/files"):
        for f in fs:
            os.utime(f"{d}/{f}", (now - 2 * DAY, now - 2 * DAY))
    s.start()
    before = len(fulls)
    if not until(lambda: status(s).get("fullBackups", 0) >= 1):
        bad.append("no full backup after a start")
    time.sleep(1)
    s.stop()
    left = len([f for _, _, fs in os.walk(f"{at}/files") for f in fs])
    code, said = tool(cx, "backup", "verify", "--from", at)
    if code or left >= used:
        bad.append(f"of {used} files {left} are left. verify: {code}, {said}")
    cx.note.append(f"{len(moments)} moments, {before} full backups kept, files {used} and then {left}")
    s.start()
    return bad


@test("Replication")
def full_backups_without_a_set(cx):
    """A server without --replSet has no log of changes: full backups are made all the same, and brought back."""
    at, bad = place(cx), []
    s = cx.alone(args=["--backupTo", at, "--backupEvery", "1", "--backupFull", "0.0015"]).servers[0]
    c = s.client()
    c.app.c.insert_many([{"_id": i} for i in range(1000)])
    if not until(lambda: status(s).get("fullBackups", 0) >= 2):
        return [f"no full backups: {status(s)}"]
    made = c.admin.command("createBackup")
    first = time.time()
    time.sleep(3)
    c.app.c.delete_many({})
    n = status(s)["fullBackups"]
    until(lambda: status(s)["fullBackups"] >= n + 2)
    s.stop()
    count = lambda n: lambda c: [] if c.app.c.count_documents({}) == n else [f"{c.app.c.count_documents({})} documents, not {n}"]
    bad += back(cx, at, count(0), name=None)
    bad += back(cx, at, count(1000), name=None, before=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(first + 2)))
    s.start()
    return bad


class Cutter:
    """Stands before a server and cuts off some of its connections, somewhere in the middle, or answers nothing at all."""

    def __init__(self, to, rnd, often):
        self.to, self.R, self.often, self.cuts, self.away = to, rnd, often, 0, False
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.port = self.listener.getsockname()[1]
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        while True:
            a, _ = self.listener.accept()
            if self.away:
                a.close()
                continue
            b = socket.create_connection(("127.0.0.1", self.to))
            for x, y in (a, b), (b, a):
                most = self.R.randrange(1, 3 << 20) if self.R.random() < self.often else None
                threading.Thread(target=self.carry, args=(x, y, most), daemon=True).start()

    def carry(self, x, y, most):
        try:
            while d := x.recv(65536):
                if most is not None and (most := most - len(d)) < 0:
                    self.cuts += 1
                    break
                y.sendall(d)
        except OSError:
            pass
        for s in x, y:
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass


@test("Replication")
def a_backup_in_a_bucket(cx):
    """The place is S3. Its connections break again and again, and for a while it is away. Needs S3_SERVER: the path of versitygw
    (go install github.com/versity/versitygw/cmd/versitygw@latest), which checks signatures and checksums as Amazon does."""
    if not os.environ.get("S3_SERVER"):
        cx.note.append("not run: S3_SERVER names no server")
        return []
    store, port = place(cx, "bucket"), free_port()
    os.makedirs(f"{store}/kalki-backups")
    keys = {"AWS_ACCESS_KEY_ID": "tester", "AWS_SECRET_ACCESS_KEY": "a secret/with+signs", "AWS_REGION": "eu-west-1"}
    gate = subprocess.Popen([os.environ["S3_SERVER"], "--port", f"127.0.0.1:{port}", "--region", "eu-west-1", "--access", keys["AWS_ACCESS_KEY_ID"], "--secret", keys["AWS_SECRET_ACCESS_KEY"], "posix", store], stdout=open(f"{ROOT}/s3.log", "w"), stderr=subprocess.STDOUT)
    try:
        until(lambda: socket.create_connection(("127.0.0.1", port), 1))
        cut = Cutter(port, cx.R, 0.08)
        env = {**keys, "AWS_ENDPOINT_URL_S3": f"http://127.0.0.1:{cut.port}"}
        at, key, bad = "s3://kalki-backups/shop/one", make_key(cx), []
        rs = cx.set(1, net=False)
        s = rs.servers[0]
        s.stop()
        s.args += ["--backupTo", at, "--backupEvery", "1", "--backupFull", "0.0015", "--backupKey", key]
        s.start(env=env)
        until(lambda: s.raw({"hello": 1})["isWritablePrimary"])
        w, moments, end = Work(s, cx.seed), [], time.time() + cx.seconds
        c = s.client()
        # more than goes into one request
        with c.start_session() as x, x.start_transaction():
            for i in range(50):
                c.app.big.insert_one({"_id": i, "x": os.urandom(400_000)}, session=x)
        while time.time() < end:
            time.sleep(cx.R.uniform(0.5, 1.5))
            moments.append(w.hold(lambda: moment(c)))
        bad += w.end()
        cut.away = True
        c.app.late.insert_one({"_id": 1})
        if not until(lambda: status(s)["state"] == "failing"):
            bad.append(f"it is away and nothing is said: {status(s)}")
        cut.away = False
        if not until(lambda: status(s)["state"] == "ok" and status(s).get("lastFullBackup"), 90):
            bad.append(f"it does not go on: {status(s)}")
        bad += settled(s)
        last = state(c)
        s.stop()
        code, said = tool(cx, "backup", "verify", "--from", at, key=key, env=env)
        if code or "Note:" in said:
            bad.append(f"verify answers {code}: {said}")
        bad += back(cx, at, lambda c: differs(last, state(c)), key=key, name=rs.name, env=env)
        for want, names in cx.R.sample(moments, min(2, len(moments))):
            bad += back(cx, at, lambda c: differs(want, state(c)), before=cx.R.choice(names), key=key, name=rs.name, env=env)
        code, said = tool(cx, "backup", "list", "--from", at, key=key, env={**env, "AWS_SECRET_ACCESS_KEY": "wrong"})
        if code != 1 or "403" not in said:
            bad.append(f"with wrong keys: {code}, {said}")
        code, said = tool(cx, "backup", "list", "--from", "s3://no-such-bucket/x", key=key, env=env)
        if code != 1 or "NoSuchBucket" not in said:
            bad.append(f"without a bucket: {code}, {said}")
        if left := [d for d, _, fs in os.walk(store) if "multipart" in d and fs]:
            cx.note.append(f"{len(left)} uploads were left half done")
        cx.note.append(f"{len(moments)} moments, {cut.cuts} connections cut")
        s.start(env=env)
        return bad
    finally:
        gate.kill()


@test("Replication")
def indexes_made_at_the_same_time(cx):
    """Several clients make unique indexes at once, each on a collection of its own. Every member has all of them, and so has what a backup brings back."""
    at = place(cx)
    rs = cx.set(3, net=False, args=["--backupTo", at, "--backupEvery", "1"])
    until(lambda: any(status(s).get("lastFullBackup") for s in rs.servers))
    end, made = time.time() + cx.seconds / 3, []

    def make(k):
        c, i = rs.client(), 0
        while time.time() < end:
            x = c.app[f"c{k}_{i}"]
            x.insert_one({"u": 1})
            x.create_index("u", unique=True)
            if i % 7 == 0:
                try:  # two at once, of which one cannot be: the other goes with it
                    x.insert_many([{"v": 1}, {"v": 1, "u": 2}])
                    c.app.command({"createIndexes": x.name, "indexes": [{"key": {"w": 1}, "name": "w_1"}, {"key": {"v": 1}, "name": "v_1", "unique": True}]})
                    made.append((x.name, "v_1"))
                except PyMongoError:
                    pass
            made.append((x.name, {"_id_", "u_1"}))
            i += 1
    threads = [threading.Thread(target=make, args=(k,)) for k in range(6)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()

    def lacks(who):
        def look(c):
            wrong = [n for n, want in made if set(c.app.get_collection(n, read_preference=ReadPreference.SECONDARY_PREFERRED).index_information()) != want]
            return [f"{who}: {len(wrong)} of {len(made)} collections have not the indexes they must have, like {wrong[0]}"] if wrong else []
        return look
    rs.wait_healthy()
    bad = [b for s in rs.servers for b in lacks("primary" if s is rs.primary() else "secondary")(s.client())]
    ts = rs.primary().raw({"serverStatus": 1})["localTime"]
    if not until(lambda: any(status(s)["state"] == "ok" and status(s)["savedUpTo"] > ts for s in rs.servers)):
        bad.append(f"the backup does not get along: {[status(s) for s in rs.servers]}")
    cx.note.append(f"{len(made)} indexes")
    return bad + back(cx, at, lacks("restored"), name=rs.name)

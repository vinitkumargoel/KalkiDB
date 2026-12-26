"""Backups under load, files copied while the server is locked, and defaults for all clients that outlive a primary."""
import hashlib
import os
import shutil
import threading
import time

from bson.int64 import Int64
from pymongo.errors import PyMongoError

from cluster import Server
from members import reconfig
from tests import admin, test


class Counting:
    """Threads that write numbered pairs of documents, so that a copy shows which writes it holds."""

    def __init__(self, server, threads=8):
        self.server, self.stop, self.bad = server, False, []
        self.confirmed = [-1] * threads
        self.threads = [threading.Thread(target=self.write, args=(t,), daemon=True) for t in range(threads)]
        c = server.client()
        c.app.a.create_index("n")
        c.app.b.create_index([("t", 1), ("n", 1)], unique=True)
        for t in self.threads:
            t.start()

    def write(self, t):
        c = self.server.client(journal=True, retryWrites=False)
        i = 0
        while not self.stop:
            try:
                c.app.a.insert_one({"_id": f"{t}/{i}", "t": t, "n": i, "x": "x" * (i * 37 % 3000)})
                c.app.b.update_one({"_id": f"{t}/{i}"}, {"$set": {"t": t, "n": i}}, upsert=True)
                c.app.last.update_one({"_id": t}, {"$set": {"n": i}}, upsert=True)
            except PyMongoError as e:
                self.bad.append(f"a write failed: {e!r}"[:300])
                return
            self.confirmed[t] = i
            i += 1
        c.close()

    def end(self):
        self.stop = True
        for t in self.threads:
            t.join(30)
        return self.bad

    def check(self, server, least, most):
        """The copy must hold what was confirmed before the lock, and nothing begun after it."""
        c, bad = server.client(), []
        for t in range(len(self.confirmed)):
            a, b = (sorted(x["n"] for x in c.app[n].find({"t": t})) for n in "ab")
            last = (c.app.last.find_one({"_id": t}) or {"n": -1})["n"]
            for name, got in ("a", a), ("b", b):
                if got != list(range(len(got))):
                    bad.append(f"thread {t}: {name} has gaps, {len(got)} documents up to {got[-1]}")
            if not last <= len(b) - 1 <= len(a) - 1 <= last + 1:
                bad.append(f"thread {t}: writes out of order: {len(a)} in a, {len(b)} in b, the last one noted is {last}")
            if last < least[t]:
                bad.append(f"thread {t}: write {least[t]} was confirmed before the lock, and the copy ends with {last}")
            if len(a) - 1 > most[t] + 1:
                bad.append(f"thread {t}: the copy holds write {len(a) - 1}, while the last one confirmed under the lock is {most[t]}")
        for n in ("a", "b", "last"):
            v = c.app.command("validate", n, full=True)
            if not v["valid"]:
                bad.append(f"{n} is damaged in the copy: {v.get('errors')}")
            if n != "last" and c.app[n].count_documents({}) != sum(1 for _ in c.app[n].find({"n": {"$gte": 0}}, {"n": 1}).hint("n_1" if n == "a" else "t_1_n_1")):
                bad.append(f"{n}: the index and the documents of the copy differ")
        return bad


def copy_files(source, target):
    shutil.rmtree(target.dir)
    shutil.copytree(source.dir, target.dir)


@test("Other admin commands", "Commands")
def files_copied_while_locked(cx):
    """fsync with lock, a copy of the files under load, and a second server started on the copy. Nothing is written while it is locked."""
    bad, n, end = [], 0, time.time() + cx.seconds
    s = cx.alone().servers[0]
    w = Counting(s)
    while time.time() < end and not bad:
        n += 1
        time.sleep(cx.R.uniform(0.2, 1.5))
        least, times = list(w.confirmed), cx.R.choice([1, 1, 2, 3])
        for i in range(times):  # locks add up
            r = s.raw({"fsync": 1, "lock": True})
            if r["ok"] != 1 or r["lockCount"] != i + 1:
                return bad + [f"lock {i + 1} answers {r}"]
        time.sleep(0.2)  # for answers that were on their way
        most = list(w.confirmed)
        for i in range(times - 1):
            r = s.raw({"fsyncUnlock": 1})
            if r["ok"] != 1 or r["lockCount"] != times - 1 - i:
                bad.append(f"unlock {i + 1} of {times} answers {r}")
        other = Server(cx.binary)
        copy_files(s, other)
        time.sleep(0.2)
        if w.confirmed != most:
            bad.append(f"writes were confirmed while locked: {most} became {w.confirmed}")
        if admin(s, "currentOp").get("fsyncLock") is not True:
            bad.append("currentOp doesn't say that the server is locked")
        r = s.raw({"fsyncUnlock": 1})
        if r["ok"] != 1 or r["lockCount"] != 0:
            bad.append(f"the last unlock answers {r}")
        if s.raw({"fsyncUnlock": 1})["ok"] != 0:
            bad.append("a server that isn't locked was unlocked")
        until = time.time() + 10
        while any(a == b for a, b in zip(w.confirmed, most)) and time.time() < until:
            time.sleep(0.02)
        if time.time() >= until:
            bad.append("writes don't go on after the unlock")
        other.start()
        bad += w.check(other, least, most)
        other.kill()
        shutil.rmtree(other.dir)
    cx.note.append(f"{n} copies, {sum(w.confirmed)} writes")
    return bad + w.end()


@test("Other admin commands", "Commands")
def killed_while_locked(cx):
    """A lock ends with its server. What was confirmed is there, what waited behind the lock is not half there."""
    bad, end = [], time.time() + cx.seconds
    s = cx.alone().servers[0]
    while time.time() < end and not bad:
        s.client().drop_database("app")
        w = Counting(s)
        time.sleep(cx.R.uniform(0.2, 1))
        least = list(w.confirmed)
        s.raw({"fsync": 1, "lock": True})
        time.sleep(0.2)
        most, w.stop = list(w.confirmed), True
        s.kill()
        w.end()
        s.start()
        bad += w.check(s, least, most)
        r = s.raw({"insert": "after", "documents": [{"_id": 1}], "maxTimeMS": 5000}, "app")
        if r["ok"] != 1 or r["n"] != 1:
            bad.append(f"the first write after the restart answers {r}")
    return bad


def digests(folder):
    return {f: hashlib.sha256(open(f"{folder}/{f}", "rb").read()).hexdigest() for f in sorted(os.listdir(folder))}


class Churn(threading.Thread):
    """Replaces large documents, so that segments fill and are cleaned, and changes the catalog all the time."""

    def __init__(self, server):
        super().__init__(daemon=True)
        self.c, self.stop, self.bad, self.n = server.client(retryWrites=False), False, [], 0
        self.start()

    def run(self):
        db = self.c.churn
        while not self.stop:
            i = self.n = self.n + 1
            time.sleep(0.1)  # backups keep what the cleaner deletes, and the disk is small
            try:
                for j in range(5):
                    db.large.replace_one({"_id": (i * 5 + j) % 40}, {"n": i, "x": os.urandom(1000) * 300}, upsert=True)
                k = db[f"k{i % 5}"]
                k.drop()
                # the same value twice, which a backup must not have together with the index
                k.insert_many([{"_id": 1, "u": i}, {"_id": 2, "u": i}])
                k.delete_one({"_id": 2})
                k.create_index("u", unique=True)
                k.drop_indexes()
                k.insert_one({"_id": 3, "u": i})
            except PyMongoError as e:
                self.bad.append(f"changing the catalog failed: {e!r}"[:300])

    def end(self):
        self.stop = True
        self.join(30)
        return self.bad


@test("Other admin commands", "Commands")
def backups_under_load(cx):
    """createBackup while clients write. It holds what was confirmed before, writes go on, and nothing that happens to the server later shows in it."""
    bad, kept, slow, n, end = [], [], 0, 0, time.time() + cx.seconds
    s = cx.alone(disk_mb=3000).servers[0]
    w, churn = Counting(s), Churn(s)

    def look(other, least, most, files):
        if digests(other.dir) != files:
            return [f"the files of a backup changed afterwards: {[f for f, d in digests(other.dir).items() if files.get(f) != d]}"]
        other.start()
        found = w.check(other, least, most)
        c = other.client()
        found += [f"churn.{x} is damaged in the backup" for x in c.churn.list_collection_names() if not c.churn.command("validate", x, full=True)["valid"]]
        other.kill()
        shutil.rmtree(other.dir)
        return found

    while time.time() < end and not bad:
        n += 1
        time.sleep(cx.R.uniform(0.2, 1.5))
        other = Server(cx.binary)
        other.dir = f"{s.disk.path}/backup{n}"
        if cx.R.random() < 0.5:
            os.mkdir(other.dir)  # an empty directory will do as well as none
        least, begin = list(w.confirmed), time.time()
        r = s.raw({"createBackup": 1, "backupDir": other.dir})
        slow = max(slow, time.time() - begin)
        if r["ok"] != 1:
            return bad + [f"createBackup answers {r}"]
        kept.append((other, least, list(w.confirmed), digests(other.dir)))
        if len(kept) > 4:
            bad += look(*kept.pop(cx.R.randrange(len(kept))))
    bad += w.end() + churn.end()
    s.power_cut(cx.R)  # a backup is on disk once it is confirmed, and the start after the cut must not touch what it shares
    s.start()
    for k in kept:
        bad += look(*k)
    cx.note.append(f"{n} backups, {sum(w.confirmed)} writes, {churn.n} rounds of other changes; the slowest backup took {slow:.2f} s")
    return bad


@test("Other admin commands", "Commands")
def backups_refused(cx):
    """What createBackup must not do: write over something, or leave half a backup behind."""
    s, bad = cx.alone().servers[0], []
    s.client().app.c.insert_one({"_id": 1})
    base = os.path.dirname(s.dir)
    os.makedirs(f"{base}/full/x")
    os.makedirs(f"{base}/cut.partial")
    open(f"{base}/file", "w").close()
    asks = {"no path": {}, "a number": {"backupDir": 1}, "an empty path": {"backupDir": ""}, "a relative path": {"backupDir": "backup"}, "a path that ends in ..": {"backupDir": f"{base}/.."},
            "the root": {"backupDir": "/"}, "a full directory": {"backupDir": f"{base}/full"}, "the data directory": {"backupDir": s.dir}, "a file": {"backupDir": f"{base}/file"},
            "a missing parent": {"backupDir": f"{base}/no/backup"}, "a name of a data file": {"backupDir": f"{s.dir}/00009.seg"}, "another file system": {"backupDir": f"/dev/shm/backup-{os.getpid()}"},
            "a backup cut short": {"backupDir": f"{base}/cut"}, "an unknown option": {"backupDir": f"{base}/backup", "nope": 1}}
    before = sorted(os.walk(base))
    for name, ask in asks.items():
        r = s.raw({"createBackup": 1, **ask})
        if r["ok"] != 0 or r["code"] == 1:
            bad.append(f"{name}: {r}")
    if s.raw({"createBackup": 1, "backupDir": f"{base}/backup"}, "app").get("code") != 13:
        bad.append("it runs in a database other than admin")
    if sorted(os.walk(base)) != before or any("backup-" in f for f in os.listdir("/dev/shm")):
        bad.append(f"something was left behind: {sorted(os.walk(base))}")
    # inside the data directory, also while fsync holds its lock
    s.raw({"fsync": 1, "lock": True})
    r = s.raw({"createBackup": 1, "backupDir": f"{s.dir}/backup1"})
    s.raw({"fsyncUnlock": 1})
    if r["ok"] != 1:
        bad.append(f"inside the data directory: {r}")
    s.kill()
    s.start()
    if s.client().app.c.count_documents({}) != 1:
        bad.append("the server lost its document")
    return bad


@test("Replication")
def a_member_from_a_backup(cx):
    """A new member that starts on a backup of another one, made under load. It must catch up from there."""
    return new_members(cx, True)


@test("Replication")
def a_member_from_copied_files(cx):
    """The usual way to add a member to a big set: lock a secondary, copy its files, unlock, start a new member on them. It must catch up from there."""
    return new_members(cx, False)


def new_members(cx, backup):
    rs, n = cx.set(3), []

    def trouble(rs):
        if len(rs.servers) >= 6:
            return time.sleep(0.3)
        source = cx.R.choice(rs.secondaries() or [rs.primary()])
        new = Server(cx.binary, rs.args, None, f"{rs.name}-copy{len(rs.servers)}-{source.group}")
        if backup:
            r = source.raw({"createBackup": 1, "backupDir": new.dir})
            if r["ok"] != 1:
                raise RuntimeError(f"createBackup on a secondary answers {r}")
        else:
            r = source.raw({"fsync": 1, "lock": True})
            if r["ok"] != 1:
                raise RuntimeError(f"lock on a secondary answers {r}")
            try:
                copy_files(source, new)
            finally:
                r = source.raw({"fsyncUnlock": 1})
            if r["ok"] != 1:
                raise RuntimeError(f"unlock on a secondary answers {r}")
        new.start()
        if rs.net:
            rs.net.join([*rs.servers, new])
        rs.servers.append(new)
        ids = len(rs.servers) - 1
        reconfig(rs, lambda c: c["members"].append({"_id": ids, "host": new.address, "priority": 1, "votes": 1}))
        states, until = [], time.time() + 40
        while time.time() < until:
            state = new.raw({"replSetGetStatus": 1}).get("myState")
            if state not in states:
                states.append(state)
            if state in (1, 2):
                break
            time.sleep(0.02)
        n.append(states)
    bad = cx.storm(rs, trouble)
    if any(5 in x for x in n):
        bad.append(f"a member with copied files copied everything again: states {n}")
    cx.note.append(f"states of the new members: {n}")
    return bad


@test("Read and write concerns")
def defaults_outlive_the_primary(cx):
    """setDefaultRWConcern holds at every later primary, for every client that names no concern of its own, and only for those."""
    rs, bad, n, end = cx.set(3), [], 0, time.time() + cx.seconds
    kept = lambda s: {k: v for k, v in s.raw({"getDefaultRWConcern": 1}).items() if k in ("defaultWriteConcern", "defaultReadConcern", "updateOpTime")}
    while time.time() < end and len(bad) < 5:
        n += 1
        p = rs.wait_healthy()
        want = {"defaultWriteConcern": {"w": cx.R.choice([1, 2, 3, "majority"]), "wtimeout": cx.R.choice([500, 700])}, "defaultReadConcern": {"level": cx.R.choice(["local", "majority", "available"])}}
        r = p.raw({"setDefaultRWConcern": 1, **want, "writeConcern": {"w": "majority"}})
        if r["ok"] != 1:
            return bad + [f"setDefaultRWConcern {want} answers {r}"]
        before = kept(p)
        how = cx.R.choice(["kill", "stop", "step down", "all"])
        if how == "step down":
            try:
                admin(p, "replSetStepDown", 3, force=True)
            except PyMongoError:
                pass
            p = rs.primary(among=[s for s in rs.servers if s is not p])
        elif how == "all":
            for s in rs.servers:
                s.kill()
            for s in rs.servers:
                s.start()
            p = rs.wait_healthy()
        else:
            (p.kill if how == "kill" else p.stop)()
            q = rs.primary(among=[s for s in rs.servers if s is not p])
            p.start()
            p = q
        rs.wait_healthy()
        p = rs.primary()
        if kept(p) != before:
            bad.append(f"after '{how}': {before} became {kept(p)}")
        got = {k: v for k, v in kept(p).items() if k in want}
        if any(got[k][f] != v for k in want for f, v in want[k].items()):
            bad.append(f"after '{how}': set {want}, there is {got}")
        w = want["defaultWriteConcern"]["w"]
        out = cx.R.sample([s for s in rs.servers if s is not p], cx.R.randrange(1, 3))
        up = 3 - len(out)
        for s in out:
            s.pause()
        need = 2 if w == "majority" else w
        plain = p.raw({"insert": "c", "documents": [{"_id": Int64(n * 10)}]}, "app")
        own = p.raw({"insert": "c", "documents": [{"_id": Int64(n * 10 + 1)}], "writeConcern": {"w": 1}}, "app")
        for s in out:
            s.resume()
        if "writeConcernError" in own:
            bad.append(f"a write with w: 1 of its own waited for {w}: {own}")
        if plain.get("n") != 1 or ("writeConcernError" in plain) != (need > up):
            bad.append(f"default w: {w}, {up} of 3 members up, after '{how}': an insert answers {plain}")
    cx.note.append(f"{n} defaults")
    return bad

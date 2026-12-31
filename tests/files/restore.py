"""Files come back out of backups as they were: at any moment, from a damaged backup, and from copies made with createBackup.
Run: python3 tests/files/restore.py (with a build that has --features tiny-segments it goes through more volumes)"""
import glob, os, random, shutil, subprocess, tempfile, threading, time
from concurrent.futures import ThreadPoolExecutor
import pymongo
from server import EXE, Server


def until(f, seconds=60):
    end = time.time() + seconds
    while not f():
        assert time.time() < end, "it takes too long"
        time.sleep(0.1)


KEYFILE = os.path.join(tempfile.mkdtemp(), "key")
with open(os.open(KEYFILE, os.O_WRONLY | os.O_CREAT, 0o600), "w") as f:
    f.write("onlyForThisTest" * 3)


class Member(Server):
    """A replica set of one, as a restore to a moment needs its log."""

    def __init__(self, *options, port=None, **more):
        self.fixed = port  # a copy of a member is that member, at the same address
        super().__init__("--replSet", "rs0", "--keyFile", KEYFILE, *options, **more)

    def start(self):
        self.port = self.fixed or self.port
        super().start()
        # the first time there is no user yet, and later (after a restore too) there is
        here = pymongo.MongoClient("127.0.0.1", self.port, directConnection=True)
        for c in (here, self.db):
            try:
                c.admin.command("replSetInitiate", {"_id": "rs0", "members": [{"_id": 0, "host": f"127.0.0.1:{self.port}"}]})
            except (pymongo.errors.OperationFailure, pymongo.errors.NotPrimaryError):
                pass
        until(lambda: here.admin.command("hello")["isWritablePrimary"])
        try:
            here.admin.command("createUser", "root", pwd="root", roles=["root"])
        except pymongo.errors.OperationFailure:
            pass

    def client(self, **more):
        # (checksums in trailers have a test of their own)
        return super().client(request_checksum_calculation="when_required", response_checksum_validation="when_required", **more)

    def backup(self):
        return self.db.admin.command("serverStatus")["kalkidb"]["backup"]

    def saved(self):
        """Waits until all that is there now is in the backup."""
        now = self.db.admin.command("serverStatus")["localTime"]
        until(lambda: self.backup()["state"] == "ok" and self.backup()["savedUpTo"] > now)

    def full(self):
        n = self.backup()["fullBackups"]
        self.db.admin.command("createBackup", 1)
        until(lambda: self.backup()["fullBackups"] > n)

    def newest(self):
        ts = self.db.local["oplog.rs"].find().sort("$natural", -1).limit(1)[0]["ts"]
        return f"{ts.time}:{ts.inc + 1}"


class Work:
    """Stores, replaces and deletes files, and knows what there has to be."""

    def __init__(self, s, seed):
        self.s, self.R, self.files = s, random.Random(seed), {}
        s.s3.create_bucket(Bucket="docs")

    def step(self, most=300_000):
        k = f"dir {self.R.randrange(40)}/ü"
        if self.R.random() < 0.3:
            self.s.s3.delete_object(Bucket="docs", Key=k)
            self.files.pop(k, None)
        else:
            b = self.R.randbytes(self.R.choice([0, 10, 70_000, self.R.randrange(most)]))
            self.s.s3.put_object(Bucket="docs", Key=k, Body=b)
            self.files[k] = b

    def run(self, n):
        for _ in range(n):
            self.step()


def restore(to, *a):
    r = subprocess.run([EXE, "restore", "--dbpath", to, *a], capture_output=True, text=True)
    return r.returncode, r.stdout + r.stderr


def look(to, files, but=(), port=None):
    """Compares all files of a data directory with what they should be."""
    with Member(dir=to, port=port) as s:
        there = {d["k"] for d in s.db.kalkidb_files.objects.find()}
        assert there == files.keys(), there ^ files.keys()
        for k, b in files.items():
            try:
                good = s.s3.get_object(Bucket="docs", Key=k)["Body"].read() == b
            except s.s3.exceptions.ClientError as e:
                assert e.response["ResponseMetadata"]["HTTPStatusCode"] == 500, e
                good = False
            assert good == (k not in but), k
        # and it goes on from there
        s.s3.put_object(Bucket="docs", Key="new", Body=b"new")
        assert s.s3.get_object(Bucket="docs", Key="new")["Body"].read() == b"new"
    shutil.rmtree(to)


def any_moment(place, seed):
    """Moments before, between and after full backups."""
    moments = []
    with Member("--backupTo", place, "--backupEvery", 1) as s:
        w = Work(s, seed)
        until(lambda: s.backup()["fullBackups"] > 0)
        for i in range(4):
            w.run(60)
            moments.append((s.newest(), dict(w.files)))
            w.run(30)
            if i % 2:
                s.full()
        s.saved()
        with ThreadPoolExecutor(3) as pool:
            list(pool.map(lambda m: back(place, *m), [*moments, (None, w.files)]))
        return moments[-1]


def back(place, before, files):
    to = tempfile.mkdtemp()
    code, said = restore(to, "--from", place, *(["--before", before] if before else []))
    assert code == 0 and "WARNING" not in said, said
    look(to, files)


def damage(place, moment):
    """A backup that lacks something restores nothing, unless it is asked to do so all the same."""
    before, files = moment
    pieces = sorted(glob.glob(f"{place}/volumes/*/*"))
    # (not every piece holds something of a file that is there at this moment)
    for big in sorted(pieces, key=os.path.getsize, reverse=True):
        os.rename(big, f"{place}/away")
        code, said = restore(tempfile.mkdtemp(), "--from", place, "--before", before)
        os.rename(f"{place}/away", big)
        if code == 1:
            break
    for harm in ("changed", "gone"):
        with open(big, "rb") as f:
            good = f.read()
        if harm == "changed":
            with open(big, "r+b") as f:
                f.seek(len(good) // 2)
                f.write(b"damage!!")
        else:
            os.remove(big)
        to = tempfile.mkdtemp()
        code, said = restore(to, "--from", place, "--before", before)
        assert code == 1 and "--evenDamaged" in said and "docs/dir " in said and not os.listdir(to), said
        code, said = restore(to, "--from", place, "--before", before, "--evenDamaged")
        assert code == 0 and "WARNING: the content of" in said, said
        hurt = {line.strip()[5:] for line in said.splitlines() if line.startswith("  docs/")}
        assert hurt and hurt < files.keys(), said
        look(to, files, hurt)
        with open(big, "wb") as f:
            f.write(good)
    os.rename(f"{place}/volumes", f"{place}/away")
    to = tempfile.mkdtemp()
    code, said = restore(to, "--from", place, "--before", before)
    assert code == 1 and "is missing from the backup" in said, said
    os.rename(f"{place}/away", f"{place}/volumes")


def copies(seed):
    """createBackup while files come and go: what a copy names is in it, and nothing that happens later shows in it."""
    base = tempfile.mkdtemp()
    with Member() as s:
        w = Work(s, seed)
        w.run(100)
        s.stop()
        s.start()  # nobody has written to the newest volume since
        r = s.db.admin.command("createBackup", 1, backupDir=f"{base}/first")
        assert r["bytes"] >= sum(map(len, w.files.values())), r
        first = dict(w.files)
        w.run(100)
        moment = (s.newest(), dict(w.files))
        over = threading.Event()

        def busy(n):
            c, R = s.client(), random.Random(n)
            while not over.is_set():
                k = f"busy {n} {R.randrange(5)}"
                b = R.randbytes(R.randrange(200_000))
                c.put_object(Bucket="docs", Key=k, Body=b, Metadata={"first": b[:8].hex()})
                if R.random() < 0.4:
                    c.delete_object(Bucket="docs", Key=k)

        threads = [threading.Thread(target=busy, args=(n,)) for n in range(4)]
        [t.start() for t in threads]
        for i in range(8):
            time.sleep(0.3)
            s.db.admin.command("createBackup", 1, backupDir=f"{base}/busy{i}")
        over.set()
        [t.join() for t in threads]
        for k, b in w.files.items():
            assert s.s3.get_object(Bucket="docs", Key=k)["Body"].read() == b
        to = tempfile.mkdtemp()
        code, said = restore(to, "--backup", f"{base}/first", "--changes", f"{base}/busy0", "--before", moment[0])
        # what was replaced before the second copy was made may be gone
        gone = {line.strip()[5:] for line in said.splitlines() if line.startswith("  docs/")}
        assert code == 0 and "WARNING" not in said and not gone, said
        look(to, moment[1])
    look(f"{base}/first", first, port=s.port)
    for i in range(8):
        with Member(dir=f"{base}/busy{i}", port=s.port) as c:
            for d in list(c.db.kalkidb_files.objects.find()):
                got = c.s3.get_object(Bucket="docs", Key=d["k"])
                b = got["Body"].read()
                assert len(b) == d["n"] and got["Metadata"].get("first", b[:8].hex()) == b[:8].hex(), (i, d)
    shutil.rmtree(base)


if __name__ == "__main__":
    with ThreadPoolExecutor(2) as pool:
        other = pool.submit(copies, 1)
        place = tempfile.mkdtemp()
        damage(place, any_moment(place, 2))
        shutil.rmtree(place)
        other.result()
    print("ok")

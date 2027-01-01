"""Stored files over several drives (--filesOn): drives go, come back, are emptied, replaced and damaged, and the server is killed in the middle of writes. No
file that a client was told is stored may be lost or wrong. Then the same with backups, repair, drives that come and go, and without the option."""
import concurrent.futures, os, random, shutil, subprocess, sys, tempfile, threading, time
import bson, pymongo
from datetime import datetime, timedelta, timezone
from botocore.exceptions import ClientError, EndpointConnectionError, ConnectionClosedError, ReadTimeoutError
from restore import Member
import server
from server import EXE, Server

server.DRIVES = 0   # (it says itself which servers have some)

SEED = int(os.environ.get("SEED", random.randrange(1 << 30)))
R = random.Random(SEED)
top = tempfile.mkdtemp(prefix="kalkidb-drives-")
print("seed", SEED, "in", top)


def drives(name, n):
    made = [os.path.join(top, name, f"drive{i}") for i in range(n)]
    [os.makedirs(d) for d in made]
    return made


def of(s):
    return s.db.admin.command("filesStatus").get("drives")


def settle(s, what, ok=lambda d: d["state"] == "ok" and not d["toRepair"] and not d["toMove"] and all(x["state"] == "good" for x in d["list"]), seconds=60):
    end = time.monotonic() + seconds
    while not ok(of(s)):
        assert time.monotonic() < end, (what, of(s))
        time.sleep(0.1)


def body(n, seed):
    return random.Random(seed).randbytes(n)


def size(r):
    return r.choice([0, 10, 5000, 70_000, 700_000])


class Files:
    """What was stored, as the clients know it."""

    def __init__(self, s, bucket="bucket"):
        self.s, self.bucket, self.known = s, bucket, {}
        s.s3.create_bucket(Bucket=bucket)

    def put(self, n, name=None):
        name, seed = name or f"f{len(self.known)}-{R.randrange(1 << 40)}", R.randrange(1 << 40)
        self.s.s3.put_object(Bucket=self.bucket, Key=name, Body=body(n, seed))
        self.known[name] = (n, seed)

    def some(self, count):
        with concurrent.futures.ThreadPoolExecutor(6) as p:
            list(p.map(lambda _: self.put(size(R)), range(count)))

    def drop(self, count):
        for name in R.sample(sorted(self.known), min(count, len(self.known))):
            self.s.s3.delete_object(Bucket=self.bucket, Key=name)
            del self.known[name]

    def check(self, when, s3=None):
        def one(x):
            name, (n, seed) = x
            got = (s3 or self.s.s3).get_object(Bucket=self.bucket, Key=name)["Body"].read()
            assert got == body(n, seed), f"{when}: {name} of {n} bytes is not what was stored"
        self.s.s3
        with concurrent.futures.ThreadPoolExecutor(6) as p:
            list(p.map(one, list(self.known.items())))


def lost_drives():
    d = drives("lost", 6)
    with Server("--filesOn", ",".join(d)) as s:
        f = Files(s)
        f.some(60)
        assert of(s)["spare"] == 2 and of(s)["state"] == "ok" and len(of(s)["list"]) == 6, of(s)
        assert not [x for x in os.listdir(os.path.join(s.dir, "files")) if x.endswith(".vol") and x != "0" * 16 + ".vol"]
        for gone in R.sample([(a, b) for a in range(6) for b in range(a)], 3):
            [os.rename(d[g], d[g] + ".off") for g in gone]
            f.check(f"{gone} are away")
            f.some(10)
            settle(s, "seen", lambda x: x["state"] == "last")
            s.stop(kill=True)
            s.start()
            f.check(f"{gone} are away, after a start")
            f.some(10)
            [os.rename(d[g] + ".off", d[g]) for g in gone]
            settle(s, "back")
        # one too many: an error, and nothing is forgotten
        [os.rename(x, x + ".off") for x in d[:3]]
        settle(s, "too many", lambda x: x["state"] == "lost")
        try:
            f.put(10)
            sys.exit("a file was stored on too few drives")
        except ClientError as e:
            assert e.response["ResponseMetadata"]["HTTPStatusCode"] == 503, e
        s.stop()
        s.start()
        s.db.admin.command("filesStatus")
        name = next(n for n, x in f.known.items() if x[0])
        try:
            s.s3.get_object(Bucket="bucket", Key=name)["Body"].read()
            sys.exit("a file was read from too few drives")
        except ClientError as e:
            assert e.response["ResponseMetadata"]["HTTPStatusCode"] >= 500, e
        time.sleep(3)
        [os.rename(x + ".off", x) for x in d[:3]]
        settle(s, "all back")
        f.check("all back")
        # a disk that failed: an empty directory is not used until somebody says so
        shutil.rmtree(d[4])
        os.mkdir(d[4])
        settle(s, "empty", lambda x: x["list"][4]["state"] == "empty")
        f.some(5)
        assert os.listdir(d[4]) == [], os.listdir(d[4])
        r = s.db.admin.command("manageFileDrives", "replace", id=of(s)["list"][4]["id"], place=d[4])
        assert r["drives"]["list"][4]["place"] == d[4]
        settle(s, "replaced", lambda x: x["state"] == "ok" and not x["toRepair"] and len(x["list"]) == 6)
        [os.rename(d[g], d[g] + ".off") for g in (0, 5)]
        f.check("a new drive serves for others")
    return "drives go and come back"


def killed():
    d = drives("killed", 4)
    with Server("--filesOn", ",".join(d)) as s:
        f = Files(s)
        s.s3
        for turn in range(5):
            stop = threading.Event()

            def write():
                r = random.Random(R.random())
                while not stop.is_set():
                    name, seed, n = f"k{r.randrange(1 << 50)}", r.randrange(1 << 40), size(r)
                    try:
                        s.s3.put_object(Bucket="bucket", Key=name, Body=body(n, seed))
                    except (EndpointConnectionError, ConnectionClosedError, ReadTimeoutError, OSError, ClientError):
                        return
                    f.known[name] = (n, seed)
            writers = [threading.Thread(target=write) for _ in range(5)]
            [t.start() for t in writers]
            time.sleep(R.uniform(0.3, 1.5))
            gone = R.sample(range(4), turn % 3)
            [os.rename(d[g], d[g] + ".off") for g in gone]
            time.sleep(R.uniform(0, 0.7))
            s.stop(kill=True)
            stop.set()
            [t.join() for t in writers]
            s.start()
            f.check(f"killed, without {gone}")
            f.drop(20)
            [os.rename(d[g] + ".off", d[g]) for g in gone]
            settle(s, "after a kill")
            f.check("all are back")
        assert not s.db.admin.command("filesStatus").get("unknown")
        # nothing is left of what is not needed: each drive has the same volumes
        names = [sorted(n[:16] for n in os.listdir(x) if n.endswith(".part")) for x in d]
        assert names.count(names[0]) == 4, names
    return "killed while files were written"


def damaged():
    d = drives("damaged", 5)
    with Server("--filesOn", ",".join(d), "--filesSpare", "2") as s:
        f = Files(s)
        f.some(80)
        s.stop()
        for x in R.sample(d, 2):
            for name in os.listdir(x):
                if name.endswith(".part"):
                    with open(os.path.join(x, name), "r+b") as p:
                        n = os.path.getsize(p.name)
                        for _ in range(4):
                            p.seek(R.randrange(n))
                            p.write(R.randbytes(R.randrange(1, 3000)))
        s.start()
        f.check("two drives are damaged")
        settle(s, "healed")
        f.check("healed")
    return "damage"


def come_and_go():
    d = drives("move", 7)
    with Server() as s:
        f = Files(s)
        f.some(60)
        def vols():
            return [x for x in os.listdir(os.path.join(s.dir, "files")) if x.endswith(".vol") and x != "0" * 16 + ".vol"]
        assert vols() and "drives" not in s.db.admin.command("filesStatus")
        for options in [("--filesOn", ",".join(d[:3])), ("--filesOn", ",".join(d[1:7])), ()]:
            s.stop()
            s.options = options
            s.start()
            f.check("while they move")
            settle(s, "moved")
            assert not vols()
            f.check("moved")
            f.some(5)
        assert not [x for x in os.listdir(d[0]) if x != "kalkidb.lock"], os.listdir(d[0])
        s.stop()
        s.options = ("--filesOn", "off")
        s.start()
        settle(s, "off", lambda x: x is None)
        f.check("off")
        assert vols() and not [n for x in d for n in os.listdir(x) if n != "kalkidb.lock"]
        s.stop()
        s.options = ()
        s.start()
        f.check("off for good")
        s.stop()
        for wrong, says in [(d[0], "2 to 16"), (",".join([d[0], "/nowhere/at/all"]), "Make the directory first"), (",".join([d[0], d[0]]), "twice")]:
            r = subprocess.run([EXE, "--dbpath", s.dir, "--port", str(s.port), "--filesOn", wrong], capture_output=True, text=True, timeout=30)
            assert r.returncode and says in r.stdout + r.stderr, (r, says)
        s.start()
        # two servers can't share a drive
        with Server("--filesOn", ",".join(d[:3])) as a:
            Files(a).some(3)
            r = subprocess.run([EXE, "--dbpath", s.dir + "2", "--port", "1", "--filesOn", ",".join(d[1:4])], capture_output=True, text=True, timeout=30)
            shutil.rmtree(s.dir + "2", ignore_errors=True)
            assert r.returncode and "another data directory" in r.stdout + r.stderr, r
    return "drives come and go"


def backups():
    d = drives("backup", 4)
    to = os.path.join(top, "saved")
    os.mkdir(to)
    with Member("--filesOn", ",".join(d), "--backupTo", to) as s:
        f = Files(s)
        f.some(40)
        os.rename(d[0], d[0] + ".off")
        f.some(20)
        first = dict(f.known)
        made = os.path.join(top, "made")
        s.db.admin.command("createBackup", 1, backupDir=made)
        f.check("after a backup")
        f.some(10)
        f.drop(10)
        s.saved()
        copy = dict(f.known)
        s.stop()
        # each way to come back, first without drives and then with other ones
        ways = [("from", ()), ("made", ("--filesOn", ",".join(drives("again", 3)))), ("repair", ())]
        for how, options in ways:
            back = os.path.join(top, f"back-{how}")
            if how == "made":
                shutil.copytree(made, back)
            else:
                args = [EXE, "restore", "--from", to, "--dbpath", back] if how == "from" else [EXE, "--dbpath", s.dir, "--repairTo", back]
                r = subprocess.run(args, capture_output=True, text=True, timeout=120)
                assert r.returncode == 0, (args, r.stdout[-2000:], r.stderr[-2000:])
            with Server(*options, dir=back) as b:
                f.s, f.known = b, first if how == "made" else copy
                f.check(f"restored: {how}")
                if options:
                    settle(b, "restored on drives")
                    f.check("restored on drives")
    return "backups and repair with a drive missing"


def machines():
    """Drives that other servers lend: those are killed, start again, and stay away for good."""
    key = os.path.join(top, "machines.key")
    with open(os.open(key, os.O_WRONLY | os.O_CREAT, 0o600), "w") as f:
        f.write("onlyForThisTest" * 3)
    own, lent = drives("own", 1), drives("lent", 4)
    others = [Server("--keyFile", key, "--filesLend", d) for d in lent]
    at = lambda i: f"localhost:{others[i].port}{lent[i]}"
    with Server("--keyFile", key, "--filesOn", ",".join([own[0], at(0), at(1), at(2)])) as s:
        f = Files(s)
        f.some(50)
        settle(s, "begun")
        for turn in range(4):
            stop = threading.Event()

            def write():
                r = random.Random(R.random())
                while not stop.is_set():
                    name, seed, n = f"m{r.randrange(1 << 50)}", r.randrange(1 << 40), size(r)
                    s.s3.put_object(Bucket="bucket", Key=name, Body=body(n, seed))
                    f.known[name] = (n, seed)
            with concurrent.futures.ThreadPoolExecutor(4) as p:
                all = [p.submit(write) for _ in range(4)]
                time.sleep(0.5)
                gone = R.sample(range(3), 1 + turn % 2)
                [others[g].stop(kill=True) for g in gone]
                time.sleep(1)
                if turn > 1:   # back so soon that nobody may have noticed
                    [others[g].start() for g in gone]
                    time.sleep(1)
                stop.set()
                [x.result() for x in all]
            f.check(f"{gone} are gone")
            if turn == 1:
                s.stop(kill=True)
                s.start()
                f.check(f"a start without {gone}")
            if turn < 2:
                [others[g].start() for g in gone]
            time.sleep(3)   # (until it has noticed that they were away, also if nobody read or wrote)
            settle(s, f"turn {turn}")
            f.check("all are there")
        # one goes for good, and its drive too: another machine takes its place
        others[1].stop(kill=True)
        shutil.rmtree(lent[1])
        lost = next(x for x in of(s)["list"] if x["place"] == at(1))
        s.db.admin.command("manageFileDrives", "replace", id=lost["id"], place=at(3))
        settle(s, "replaced", lambda x: x["state"] == "ok" and not x["toRepair"] and len(x["list"]) == 4)
        others[0].stop()
        os.rename(own[0], own[0] + ".off")
        f.check("on the new one and another")
        # what is not lent is not to be had, nor without the key
        for place in (f"localhost:{others[3].port}{top}", f"localhost:{others[3].port}{lent[3]}/.."):
            try:
                s.db.admin.command("manageFileDrives", "replace", id=lost["id"], place=place)
                sys.exit("a directory was used that is not lent")
            except pymongo.errors.OperationFailure:
                pass
        try:
            others[2].db.admin.command("_fileDrive", "list", dir=lent[2])
            sys.exit("a user could reach into a drive")
        except pymongo.errors.OperationFailure as e:
            assert e.code == 13, e
    for i in (2, 3):
        others[i].stop()
    [shutil.rmtree(o.dir) for o in others]
    return "drives on other machines"


def copied():
    """A copy of the data directory that is started beside the original, as for a test, leaves the drives that others lend to it. A backup that would lack what is on them isn't made, and a repair asks for them."""
    key = os.path.join(top, "copied.key")
    with open(os.open(key, os.O_WRONLY | os.O_CREAT, 0o600), "w") as f:
        f.write("onlyForThisTest" * 3)
    lent = drives("copied", 4)
    others = [Server("--keyFile", key, "--filesLend", d) for d in lent]
    with Server("--keyFile", key, "--filesOn", ",".join(f"localhost:{o.port}{d}" for o, d in zip(others, lent))) as s:
        f = Files(s)
        f.some(20)
        settle(s, "begun")
        twin = os.path.join(top, "twin")
        shutil.copytree(s.dir, twin, ignore=shutil.ignore_patterns("*.lock"))
        for _ in range(12):
            f.put(700_000)
        held = lambda: {d: sorted(n for n in os.listdir(d) if n.endswith(".vol")) for d in lent}
        before = held()
        with Server("--keyFile", key, dir=twin) as t:
            end = time.time() + 15
            while time.time() < end:
                assert of(s)["state"] == "ok", of(s)
                time.sleep(.5)
            f.check("while a copy runs")
            f.some(5)
            assert not [n for d in lent for n in before[d] if n not in held()[d]], "the copy took something away"
        s.stop()
        s.start()
        settle(s, "after the copy")
        f.check("after the copy and another start")
        # a backup without them would be of no use
        to = os.path.join(top, "copied-backup")
        [others[i].stop() for i in (0, 1, 2)]
        settle(s, "they are seen to be away", lambda x: x["state"] == "lost")
        try:
            s.db.admin.command("createBackup", 1, backupDir=to)
            sys.exit("a backup was made without the stored files")
        except pymongo.errors.OperationFailure:
            assert not os.path.exists(os.path.join(to, "catalog"))
        [others[i].start() for i in (0, 1, 2)]
        settle(s, "back")
        s.stop()
        to = os.path.join(top, "copied-repaired")
        repair = lambda *more: subprocess.run([EXE, "--dbpath", s.dir, "--repairTo", to, *more], capture_output=True, text=True, timeout=120)
        r = repair()   # (without the key they don't talk to it)
        assert r.returncode and "keyFile" in r.stdout + r.stderr, r
        shutil.rmtree(to, ignore_errors=True)
        r = repair("--keyFile", key)
        assert r.returncode == 0, r
        with Server(dir=to) as t:
            f.check("repaired", t.client(s.key, s.secret))
    [o.stop() for o in others]
    [shutil.rmtree(o.dir) for o in others]
    return "a copy beside the original"


def locked():
    """Locked versions outlive a lost, an emptied and a replaced drive, kills, and a change of the drives, and can't be deleted meanwhile."""
    d, till = drives("locked", 5), datetime.now(timezone.utc) + timedelta(days=30)
    with Server("--filesOn", ",".join(d[:4])) as s:
        s.s3.create_bucket(Bucket="safe", ObjectLockEnabledForBucket=True)
        kept = {}
        def put(n):
            for i in range(n):
                k, seed, n_ = f"k{i % 4}", R.randrange(1 << 40), R.choice([10, 70_000, 900_000])
                v = s.s3.put_object(Bucket="safe", Key=k, Body=body(n_, seed), ObjectLockMode="COMPLIANCE", ObjectLockRetainUntilDate=till)["VersionId"]
                kept[k, v] = (n_, seed)
        def check(when):
            for (k, v), x in kept.items():
                assert s.s3.get_object(Bucket="safe", Key=k, VersionId=v)["Body"].read() == body(*x), (when, k, v)
            k, v = R.choice(sorted(kept))
            try:
                s.s3.delete_object(Bucket="safe", Key=k, VersionId=v, BypassGovernanceRetention=True)
                sys.exit(f"{when}: a locked version was deleted")
            except ClientError as e:
                assert e.response["ResponseMetadata"]["HTTPStatusCode"] == 403, e
        put(12)
        [s.s3.delete_object(Bucket="safe", Key=f"k{i}") for i in range(4)]   # (only marks them)
        shutil.rmtree(d[1])
        os.rename(d[2], d[2] + ".off")
        settle(s, "two lost", lambda x: x["mayFail"] == 0)
        put(8)
        check("two drives lost")
        s.stop(kill=True)
        s.start()
        check("started with two lost")
        os.mkdir(d[1])
        settle(s, "empty", lambda x: x["list"][1]["state"] == "empty")
        s.db.admin.command("manageFileDrives", "replace", id=of(s)["list"][1]["id"], place=d[1])
        os.rename(d[2] + ".off", d[2])
        settle(s, "replaced")
        [os.rename(d[i], d[i] + ".off") for i in (0, 3)]
        settle(s, "the others lost", lambda x: x["mayFail"] == 0)
        check("what was made again serves")
        [os.rename(d[i] + ".off", d[i]) for i in (0, 3)]
        s.stop()
        s.options = ("--filesOn", ",".join(d[1:]))
        s.start()
        settle(s, "other drives", lambda x: x["state"] == "ok" and not x["toMove"] and not x["toRepair"] and len(x["list"]) == 4)
        check("moved to other drives")
    return "locked versions"


TESTS = [locked, lost_drives, killed, damaged, come_and_go, backups, machines, copied]
if __name__ == "__main__":
    only = sys.argv[1:]
    with concurrent.futures.ThreadPoolExecutor(3) as p:
        done = [p.submit(t) for t in TESTS if not only or t.__name__ in only]
        said = [x.result() for x in done]
    shutil.rmtree(top)
    print("ok:", ", ".join(said))

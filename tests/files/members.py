"""Files on the members of a replica set: a majority has them before an upload is confirmed, the others get them, whoever is killed.
Run: python3 tests/files/members.py [how often to kill the primary]"""
import hashlib, os, random, shutil, sys, tempfile, threading, time
import pymongo
from botocore.exceptions import BotoCoreError, ClientError
from pymongo.errors import PyMongoError
import server
from server import free_port

HOME = tempfile.mkdtemp(prefix="kalkidb-files-")
KEY_FILE = os.path.join(HOME, "key")
SET = ["--replSet", "rs", "--keyFile", KEY_FILE]
TROUBLE = (BotoCoreError, ClientError)
KILLS = int(sys.argv[1]) if len(sys.argv) > 1 else 5


class Member(server.Server):
    """One whose user and keys come with the set."""

    shared = None

    def start(self):
        self.log = open(os.path.join(self.dir, "out.log"), "ab")
        args = [server.EXE, "--dbpath", self.dir, "--port", self.port, "--auth", "--dashboard", "off", "--s3", self.s3_port, *self.options]
        self.process = server.subprocess.Popen([str(a) for a in args], env=self.env, stdout=self.log, stderr=self.log)
        self.host = f"127.0.0.1:{self.port}"
        self.db = pymongo.MongoClient(self.host, username="root", password="root", directConnection=True, serverSelectionTimeoutMS=2000, socketTimeoutMS=20000)
        self.own = None

    @property
    def key(self):
        """All members have the same keys, made on the primary."""
        Member.shared = Member.shared or primary().new_key()
        self.made = Member.shared
        return self.made[0]

    @property
    def s3(self):
        self.own = self.own or self.client(connect_timeout=2, read_timeout=30)
        return self.own

    def bare(self):
        return pymongo.MongoClient(self.host, directConnection=True, serverSelectionTimeoutMS=20000)


def until(what, f, most=40):
    end = time.time() + most
    why = "no"
    while True:
        try:
            r = f()
            if r:
                return r
        except (PyMongoError, *TROUBLE) as e:
            why = e
        assert time.time() < end, f"in vain: {what}: {why}; the files are in {HOME}"
        time.sleep(0.05)


def primary():
    return until("a primary", lambda: next((m for m in members if m.process.poll() is None and is_primary(m)), None))


def is_primary(m):
    try:
        return m.db.admin.command("hello")["isWritablePrimary"]
    except PyMongoError:
        return False


def whole(m):
    """It is up, has all changes, and lacks no content."""
    s = m.db.admin.command("replSetGetStatus")
    last = primary().db.admin.command("replSetGetStatus")["optimes"]["appliedOpTime"]["ts"]
    return s["myState"] in (1, 2) and "files" not in s and s["optimes"]["appliedOpTime"]["ts"] >= last


def md5(b):
    return hashlib.md5(b).hexdigest()


def read(m, key):
    return m.s3.get_object(Bucket="docs", Key=key)["Body"].read()


members = []
may_be = {}  # by key: the sums of what it may hold. More than one if an upload has ended with an error
lock, stop, confirmed = threading.Lock(), threading.Event(), [0]


def load(n):
    R, i = random.Random(n), 0
    while not stop.is_set():
        i += 1
        key = f"{n}/{i}" if R.random() < 0.6 else f"{n}/again{R.randrange(5)}"
        body = os.urandom(R.choice([0, 10, 5000, 70_000, 300_000, 5_000_000]))
        with lock:
            may_be.setdefault(key, {None}).add(md5(body))
        try:
            target[0].s3.put_object(Bucket="docs", Key=key, Body=body)
            with lock:
                may_be[key] = {md5(body)}
                confirmed[0] += 1
        except TROUBLE:
            time.sleep(0.1)


def check(m, how):
    bad = []
    for key, sums in may_be.items():
        try:
            got = md5(read(m, key))
        except ClientError as e:
            got = None if e.response["Error"]["Code"] == "NoSuchKey" else str(e)
        if got not in sums:
            bad.append(f"{key}: {got}, not {sums}")
    assert not bad, f"{how}: {len(bad)} of {len(may_be)} files are not as confirmed: {bad[:3]}; the files are in {HOME}"


try:
    with open(KEY_FILE, "w") as f:
        f.write("c2VjcmV0" * 4)
    os.chmod(KEY_FILE, 0o600)
    members += [Member(*SET, dir=tempfile.mkdtemp(dir=HOME)) for _ in range(3)]
    config = {"_id": "rs", "members": [{"_id": i, "host": m.host} for i, m in enumerate(members)], "settings": {"electionTimeoutMillis": 2000, "heartbeatIntervalMillis": 200}}
    until("the start", lambda: members[0].bare().admin.command("replSetInitiate", config))
    until("a user", lambda: members[0].bare().admin.command("createUser", "root", pwd="root", roles=["root"]))
    p = primary()
    until("a bucket", lambda: p.s3.create_bucket(Bucket="docs"))
    [until("all members", lambda: whole(m)) for m in members]

    # every member has a file soon, and shows it. Only the primary takes one
    big = os.urandom(9_000_001)
    start = time.time()
    p.s3.put_object(Bucket="docs", Key="big", Body=big)
    print(f"9 MB in {time.time() - start:.2f} s")
    may_be["big"] = {md5(big)}
    for m in members:
        until("the change", lambda: whole(m))
        assert read(m, "big") == big
        if m is not p:
            for f in (lambda: m.s3.put_object(Bucket="docs", Key="x", Body=b"x"), lambda: m.s3.delete_object(Bucket="docs", Key="big")):
                try:
                    f()
                except ClientError as e:
                    assert e.response["ResponseMetadata"]["HTTPStatusCode"] == 503 and p.host in str(e), e
                else:
                    raise AssertionError("a secondary has taken a write")
    n, start = 100, time.time()
    for i in range(n):
        p.s3.put_object(Bucket="docs", Key="small", Body=b"%d" % i)
    print(f"a small file: {(time.time() - start) / n * 1000:.1f} ms")
    may_be["small"] = {md5(b"%d" % (n - 1))}

    # the primary dies again and again while files come
    target = [p]
    threads = [threading.Thread(target=load, args=(n,)) for n in range(4)]
    [t.start() for t in threads]
    for i in range(KILLS):
        time.sleep(random.uniform(1, 2.5))
        old = primary()
        with lock:
            sure = [(k, *v) for k, v in may_be.items() if len(v) == 1 and "again" not in k][-150:]
        # a large one takes the others a moment, and the primary dies as soon as it has confirmed it
        large = os.urandom(40_000_000)
        try:
            old.s3.put_object(Bucket="docs", Key=f"large{i}", Body=large)
            sure.append((f"large{i}", md5(large)))
        except TROUBLE:
            pass
        may_be[f"large{i}"] = {md5(large)} if sure[-1][0] == f"large{i}" else {None, md5(large)}
        old.stop(kill=True)
        target[0] = primary()
        # what was confirmed is there without the one that took it
        for key, sum in sure:
            assert md5(until(f"{key} without the old primary", lambda: [read(primary(), key)], 10)[0]) == sum, key
        time.sleep(random.uniform(0, 1))
        old.start()
        until("it is back", lambda: old.db.admin.command("replSetGetStatus")["myState"] in (1, 2))
    stop.set()
    [t.join() for t in threads]
    print(f"killed {KILLS} times: {confirmed[0]} uploads confirmed, {len([s for s in may_be.values() if len(s) > 1])} files uncertain")
    assert confirmed[0] > 20 * KILLS

    # one that has lost everything copies all, and can be read from as soon as it is a secondary
    p = primary()
    empty = next(m for m in members if m is not p)
    empty.stop(kill=True)
    shutil.rmtree(empty.dir)
    os.mkdir(empty.dir)
    empty.start()
    until("the first copy", lambda: empty.db.admin.command("replSetGetStatus")["myState"] == 2)
    lacks = empty.db.admin.command("replSetGetStatus").get("files")
    check(empty, "a new member")
    until("all content", lambda: whole(empty))
    print("a new member lacked", lacks)

    # alone, a member takes no file, and says so before long
    [until("all content", lambda: whole(m)) for m in members]
    [m.stop(kill=True) for m in members if m is not p]
    start = time.time()
    try:
        p.s3.put_object(Bucket="docs", Key="alone", Body=b"x")
    except TROUBLE as e:
        print(f"refused without a majority after {time.time() - start:.1f} s: {e}")
    else:
        raise AssertionError("one member of three has confirmed a file")
    may_be["alone"] = {None, md5(b"x")}
    p.stop(kill=True)

    # what each has on its own disk, with nobody to ask
    def alone(m):
        m.options = []
        m.start()
        until("a start alone", lambda: m.db.admin.command("ping"))
        try:
            check(m, f"member {members.index(m)} alone")
        except AssertionError as e:
            wrong.append(e)
    wrong = []
    threads = [threading.Thread(target=alone, args=(m,)) for m in members]
    [t.start() for t in threads]
    [t.join() for t in threads]
    assert not wrong, wrong
finally:
    stop.set()
    [m.process.kill() for m in members]
shutil.rmtree(HOME)
print("ok")

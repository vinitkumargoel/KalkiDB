"""Damaged content is mended with that of other members, and nobody who reads notices. Without a member that has it, filesStatus names the file.
Run: python3 tests/files/mend.py"""
import glob, hashlib, os, random, shutil, tempfile, threading, time
import pymongo
from botocore.exceptions import BotoCoreError, ClientError
from pymongo.errors import PyMongoError
import server
from lab import until

HOME = tempfile.mkdtemp(prefix="kalkidb-files-")
KEY_FILE = os.path.join(HOME, "key")
TROUBLE = (BotoCoreError, ClientError)
QUICK = {"KALKIDB_FILES_HURRY": "1"}   # (debug builds check often then)
R = random.Random(8)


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
        Member.shared = Member.shared or primary().new_key()
        self.made = Member.shared
        return self.made[0]

    def bare(self):
        return pymongo.MongoClient(self.host, directConnection=True, serverSelectionTimeoutMS=20000)


def soon(what, f, seconds=60):
    def quiet():
        try:
            return f()
        except (PyMongoError, *TROUBLE):
            return None
    return until(quiet, seconds, f"{what}; the files are in {HOME}")


def primary():
    return soon("a primary", lambda: next((m for m in members if m.db.admin.command("hello")["isWritablePrimary"]), None))


def counts(m):
    return m.db.admin.command("serverStatus")["files"]


def said(m):
    with open(os.path.join(m.dir, "out.log"), errors="replace") as f:
        return f.read()


def whole(m):
    s = m.db.admin.command("replSetGetStatus")
    last = primary().db.admin.command("replSetGetStatus")["optimes"]["appliedOpTime"]["ts"]
    return s["myState"] in (1, 2) and "files" not in s and s["optimes"]["appliedOpTime"]["ts"] >= last


def damage(m, share):
    """Writes nonsense over places in all volumes of a running member. Not in their headers, without which no start is possible."""
    n = 0
    for name in glob.glob(os.path.join(m.dir, "files", "*.vol")):
        try:
            f = open(name, "r+b", buffering=0)
        except FileNotFoundError:
            continue   # nothing in it was needed any more
        with f:
            size = os.path.getsize(f.fileno())
            for at in range(64, size - 64, 64 << 10):
                if R.random() < share:
                    f.seek(R.randrange(at, min(size, at + (64 << 10))))
                    f.write(os.urandom(R.choice([1, 40, 5000])))
                    n += 1
    return n


def md5(b):
    return hashlib.md5(b).hexdigest()


members, fixed, wrong = [], {}, []
lone = [None]   # when the primary was damaged
stop, reads, writes = threading.Event(), [0], [0]


def reader(n):
    """Reads files that never change, whole or in part, from all members in turn. Any answer but the right one is a fault."""
    mine = random.Random(n)
    while not stop.is_set():
        m, (key, body) = members[mine.randrange(3)], mine.choice(list(fixed.items()))
        a = mine.choice([0, mine.randrange(len(body))])
        b = mine.choice([len(body), mine.randrange(a, len(body)) + 1])
        try:
            got = m.s3.get_object(Bucket="docs", Key=key, Range=f"bytes={a}-{b - 1}")["Body"].read()
            if got != body[a:b]:
                wrong.append(f"{key} {a}-{b} from member {members.index(m)}: other bytes")
        except Exception as e:
            wrong.append(f"{key} {a}-{b} from member {members.index(m)}: {e!r}")
        reads[0] += 1


def writer(n, kept):
    """Stores, replaces and deletes files of its own."""
    mine, i = random.Random(n), 0
    while not stop.is_set():
        i += 1
        key, body = f"w{n}/{mine.randrange(20)}", os.urandom(mine.choice([10, 5000, 70_000, 700_000]))
        try:
            if mine.random() < .2:
                target.s3.delete_object(Bucket="docs", Key=key)
                kept.pop(key, None)
            else:
                start = time.monotonic()
                try:
                    target.s3.put_object(Bucket="docs", Key=key, Body=body)
                except ClientError as e:
                    # its content was damaged on the primary before any other member had it: nobody can mend that, so it has to be refused
                    if not ("too few members have taken" in str(e) and lone[0] and start < lone[0] + .5):
                        raise
                    target.s3.put_object(Bucket="docs", Key=key, Body=body)
                kept[key] = md5(body)
            writes[0] += 1
        except Exception as e:
            wrong.append(f"writing {key}: {e!r}")
        time.sleep(.02)


def alone():
    """A server without a set: a damaged file ends the connection, and is named at once."""
    with server.Server(env=QUICK) as s:
        s.s3.create_bucket(Bucket="docs")
        good, bad = os.urandom(300_000), os.urandom(900_000)
        s.s3.put_object(Bucket="docs", Key="a \"file\"", Body=bad)
        s.s3.put_object(Bucket="docs", Key="good", Body=good)
        name = glob.glob(os.path.join(s.dir, "files", "*.vol"))[0]
        with open(name, "r+b", buffering=0) as f:
            at = f.read().index(bad[500_000:500_100])
            f.seek(at)
            f.write(b"damage")
        try:
            s.s3.get_object(Bucket="docs", Key="a \"file\"")["Body"].read()
        except TROUBLE:
            pass
        else:
            raise AssertionError("a damaged file was read")
        assert counts(s)["damaged"] == 1, "not noted at once"
        until(lambda: 'the content of a file is damaged in the bucket "docs"' in said(s), 5, "the log tells of the file")
        assert s.db.admin.command("filesStatus")["hurt"] == [{"bucket": "docs", "key": 'a "file"'}] and 'a \\"file' not in said(s) and 'a "file' not in said(s)
        assert s.s3.get_object(Bucket="docs", Key="good")["Body"].read() == good
        assert s.s3.get_object(Bucket="docs", Key="a \"file\"", Range="bytes=0-99")["Body"].read() == bad[:100]
        time.sleep(3)
        assert said(s).count("in the bucket") == 1, "told more than once"
        s.s3.put_object(Bucket="docs", Key="a \"file\"", Body=bad)
        assert counts(s)["damaged"] == 0 and s.s3.get_object(Bucket="docs", Key="a \"file\"")["Body"].read() == bad


alone()
try:
    with open(KEY_FILE, "w") as f:
        f.write("c2VjcmV0" * 4)
    os.chmod(KEY_FILE, 0o600)
    members += [Member("--replSet", "rs", "--keyFile", KEY_FILE, dir=tempfile.mkdtemp(dir=HOME), env=QUICK) for _ in range(3)]
    config = {"_id": "rs", "members": [{"_id": i, "host": m.host} for i, m in enumerate(members)]}
    soon("the start", lambda: members[0].bare().admin.command("replSetInitiate", config))
    soon("a user", lambda: members[0].bare().admin.command("createUser", "root", pwd="root", roles=["root"]))
    target = primary()
    soon("a bucket", lambda: target.s3.create_bucket(Bucket="docs"))
    for i in range(150):
        fixed[f"f{i}"] = os.urandom(R.choice([1, 300, 5000, 66_000, 200_000, 900_000]))
    fixed["large"] = os.urandom(12_000_000)
    for key, body in fixed.items():
        target.s3.put_object(Bucket="docs", Key=key, Body=body)
    [soon("all members", lambda: whole(m)) for m in members]
    [m.s3 for m in members]

    kept = [{}, {}]
    threads = [threading.Thread(target=reader, args=(n,)) for n in range(4)] + [threading.Thread(target=writer, args=(n, kept[n])) for n in range(2)]
    [t.start() for t in threads]
    time.sleep(1)
    # a secondary, then the primary, then two at once: hardly a piece is damaged on both, and the third has it anyway
    others = [m for m in members if m is not target]
    for hurt in ([others[0]], [target], others):
        # what is still damaged where nobody has looked would be damaged on all three: it is found and mended by reading it
        for m in members:
            for key in [*fixed, *list(kept[0]), *list(kept[1])]:
                try:
                    m.s3.get_object(Bucket="docs", Key=key)["Body"].read()
                except TROUBLE:
                    assert key not in fixed, key   # (the others may be replaced or deleted just now)
        soon("nothing damaged that is known", lambda: all(counts(m)["damaged"] == 0 for m in members))
        n = [damage(m, .3) for m in hurt]
        if target in hurt:
            lone[0] = time.monotonic()
        start, most = time.monotonic(), 0
        while time.monotonic() - start < 6:
            most = max([most, *(counts(m)["damaged"] for m in hurt)])
            time.sleep(.1)
        assert most > 0, "nobody has found any damage"
        print(f"{n} places damaged, up to {most} contents known to be, {reads[0]} reads and {writes[0]} writes so far")
    # the check has to find what nobody reads: it goes round within this time also in a build that doesn't hurry
    for m in members:
        soon("nothing damaged", lambda: counts(m)["damaged"] == 0, 120)
    stop.set()
    [t.join() for t in threads]
    assert not wrong, f"{len(wrong)} of {reads[0]} reads and {writes[0]} writes went wrong: {wrong[:5]}; the files are in {HOME}"
    mended = sum(said(m).count("have been mended") for m in members)
    assert mended >= 3, "nothing was mended"
    assert not any("in the bucket" in said(m) for m in members), "a file counts as lost"

    # reading all of it finds the last damage, and from then on each has all by itself
    sums = {**{k: md5(b) for k, b in fixed.items()}, **kept[0], **kept[1]}
    [soon("all members", lambda: whole(m)) for m in members]
    for m in members:
        for key, sum_ in sums.items():
            assert md5(m.s3.get_object(Bucket="docs", Key=key)["Body"].read()) == sum_, key
    for m in members:
        soon("nothing damaged at the end", lambda: counts(m)["damaged"] == 0)

    # one that nobody has whole: said once, by each. The same bytes are damaged on all
    body = fixed["large"]
    def damage(m):
        """False: a volume went meanwhile, whose content is in another one now."""
        for name in glob.glob(os.path.join(m.dir, "files", "*.vol")):
            try:
                f = open(name, "r+b", buffering=0)
            except FileNotFoundError:
                return False
            with f:
                all_, at = f.read(), -1
                while (at := all_.find(body[7_000_000:7_000_064], at + 1)) >= 0:
                    f.seek(at)
                    f.write(b"damage")
        return True
    [until(lambda: damage(m), 10, "all volumes stay while they are damaged") for m in members]
    for m in members:
        try:
            m.s3.get_object(Bucket="docs", Key="large")["Body"].read()
        except TROUBLE:
            continue
        raise AssertionError("a file was read that nobody has whole")
    line = 'the content of a file is damaged in the bucket "docs", and no other member'
    [until(lambda: line in said(m), 30, "the log names the lost file") for m in members]
    time.sleep(3)
    assert [said(m).count(line) for m in members] == [1, 1, 1] and all(counts(m)["damaged"] == 1 for m in members)
    primary().s3.put_object(Bucket="docs", Key="large", Body=body)
    [soon("all members", lambda: whole(m)) for m in members]
    assert counts(primary())["damaged"] == 0

    # what each has on its own disk, with nobody to ask
    [m.stop(kill=True) for m in members]
    for m in members:
        m.options = ()
        m.start()
    for m in members:
        soon("a start alone", lambda: m.db.admin.command("ping"))
        for key, sum_ in sums.items():
            assert md5(m.s3.get_object(Bucket="docs", Key=key)["Body"].read()) == sum_, f"{key} on member {members.index(m)} alone"
finally:
    stop.set()
    [m.process.kill() for m in members]
shutil.rmtree(HOME)
print(f"ok: {reads[0]} reads and {writes[0]} writes while three members were damaged")

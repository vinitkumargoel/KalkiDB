"""Three members save to one place, and whichever takes the writes is killed five times. Another one goes on saving, and must not send again
what is there. The place is a small S3 server in this file, with a slow line for the content of files, which counts what comes.

- What is sent stays within 1.3 times the files.
- The database's changes are in the backup within seconds, also while a member has much to send.
- Any moment comes back whole. One whose files had not come yet comes back with their names.
- The newest data comes back wherever in a file the backup ends.
- What was replaced, and waits for the backup, doesn't fill small disks, also when members are restarted (needs root).
- The same while old backups are deleted all the time, and in a place that an older version has begun.

Run: python3 tests/files/backup_takeover.py [part of a test's name]. With KALKIDB_BEFORE, the path of an older version, it also has that one
begin, restore and check a backup. Meant for a build with --features tiny-segments, where another member takes over after seconds."""
import contextlib, email.utils, http.server, os, random, re, shutil, subprocess, sys, tempfile, threading, time, urllib.parse
import pymongo
from botocore.exceptions import BotoCoreError, ClientError
import backup, server
from backup import status, until
from server import EXE, Server

HOME, R = tempfile.mkdtemp(prefix="kalkidb-takeover-"), random.Random(5)
KEY, STORE = f"{HOME}/key", f"{HOME}/store"
MB = 200
PLACE = "s3://bucket/one"
BEFORE = os.environ.get("KALKIDB_BEFORE")
OLD_FAULT = []  # moments that the older version can't restore, as two members have saved the same changes for a while


class Place(http.server.ThreadingHTTPServer):
    """As much of S3 as a backup needs, in a directory. `speed`: bytes of files' content that it takes in a second."""

    daemon_threads = True

    def __init__(self):
        super().__init__(("127.0.0.1", 0), Asked)
        self.speed, self.came, self.line, self.uploads = 1 << 40, 0, threading.Lock(), {}
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def handle_error(self, *_):
        pass  # whoever asked was killed


class Asked(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def answer(self, code, body=b"", **headers):
        self.send_response(code)
        for k, v in {"Content-Length": len(body), **headers}.items():
            self.send_header(k.replace("_", "-"), str(v))
        self.end_headers()
        self.wfile.write(body)

    def asked(self):
        u = urllib.parse.urlsplit(self.path)
        self.q = dict(urllib.parse.parse_qsl(u.query, keep_blank_values=True))
        self.key = urllib.parse.unquote(u.path).split("/", 2)[2:]
        self.key = self.key[0] if self.key else ""
        self.file = f"{STORE}/{self.key}"
        b = self.rfile.read(int(self.headers.get("content-length", 0)))
        assert len(b) == int(self.headers.get("content-length", 0)), "cut short"
        return b

    def keep(self, b):
        os.makedirs(os.path.dirname(self.file), exist_ok=True)
        part = f"{os.path.dirname(self.file)}/.{random.random()}"
        with open(part, "wb") as f:
            f.write(b)
        os.replace(part, self.file)
        self.answer(200, ETag='"x"')

    def do_PUT(self):
        b = self.asked()
        if self.key.startswith("one/volumes/"):
            with self.server.line:
                self.server.came += len(b)
                time.sleep(len(b) / self.server.speed)
        if "uploadId" in self.q:
            self.server.uploads[self.q["uploadId"]][int(self.q["partNumber"])] = b
            return self.answer(200, ETag='"x"')
        self.keep(b)

    def do_POST(self):
        self.asked()
        if "uploads" in self.q:
            id = str(random.random())
            self.server.uploads[id] = {}
            return self.answer(200, f"<InitiateMultipartUploadResult><UploadId>{id}</UploadId></InitiateMultipartUploadResult>".encode())
        parts = self.server.uploads.pop(self.q["uploadId"])
        body = b"<CompleteMultipartUploadResult><ETag>x</ETag></CompleteMultipartUploadResult>"
        os.makedirs(os.path.dirname(self.file), exist_ok=True)
        with open(self.file, "wb") as f:
            f.write(b"".join(parts[n] for n in sorted(parts)))
        self.answer(200, body)

    def do_DELETE(self):
        self.asked()
        if os.path.exists(self.file):
            os.remove(self.file)
        self.answer(204)

    def do_GET(self):
        self.asked()
        if "list-type" in self.q:
            return self.list(self.q["prefix"])
        if not os.path.isfile(self.file):
            return self.answer(404, b"<Error><Code>NoSuchKey</Code></Error>")
        b = open(self.file, "rb").read()
        self.answer(200, b, ETag='"x"', Last_Modified=email.utils.formatdate(usegmt=True))

    def list(self, prefix):
        names = []
        for d, _, fs in os.walk(f"{STORE}/{prefix.rpartition('/')[0]}"):
            names += [os.path.relpath(f"{d}/{f}", STORE) for f in fs if not f.startswith(".")]
        out, groups = "", set()
        for n in sorted(n for n in names if n.startswith(prefix)):
            if "delimiter" in self.q and "/" in n[len(prefix) :]:
                groups.add(prefix + n[len(prefix) :].split("/")[0] + "/")
                continue
            try:
                m = os.stat(f"{STORE}/{n}")
            except FileNotFoundError:
                continue
            out += f"<Contents><Key>{n}</Key><Size>{m.st_size}</Size><LastModified>{time.strftime('%Y-%m-%dT%H:%M:%S.000Z', time.gmtime(m.st_mtime))}</LastModified></Contents>"
        out += "".join(f"<CommonPrefixes><Prefix>{g}</Prefix></CommonPrefixes>" for g in sorted(groups))
        self.answer(200, f"<ListBucketResult>{out}<IsTruncated>false</IsTruncated></ListBucketResult>".encode())


class Member(Server):
    shared = None

    def __init__(self, *more, exe=EXE):
        self.host, self.exe = None, exe
        options = "--replSet", "rs0", "--keyFile", KEY, "--backupTo", PLACE, "--backupEvery", "1", *more
        dir = tempfile.mkdtemp(dir=HOME)
        if SMALL:
            subprocess.run(["mount", "-t", "tmpfs", "-o", f"size={SMALL}m", "none", dir], check=True)
            os.chmod(dir, 0o700)
        super().__init__(*options, dir=dir, env=ENV)

    def start(self):
        server.EXE = self.exe
        try:
            super().start()
        except pymongo.errors.PyMongoError:
            pass
        finally:
            server.EXE = EXE
        self.host = f"127.0.0.1:{self.port}"
        self.db = pymongo.MongoClient(self.host, username="root", password="root", directConnection=True, serverSelectionTimeoutMS=2000, socketTimeoutMS=20000)
        self.own = None

    @property
    def key(self):
        """All members have the same keys, made on the primary."""
        Member.shared = Member.shared or primary().new_key()
        self.made = Member.shared
        return self.made[0]

    def tells(self, f):
        try:
            return self.process.poll() is None and f()
        except pymongo.errors.PyMongoError:
            return False


def find(f):
    found = []
    until(lambda: found.extend(m for m in members if m.tells(lambda: f(m))) or found)
    return found[0]


def primary():
    return find(lambda m: m.db.admin.command("hello")["isWritablePrimary"])


def saves(m):
    b = status(m)
    return b["state"] == "ok" and b


def tool(*a, exe=EXE):
    r = subprocess.run([exe, *a], capture_output=True, text=True, env={**os.environ, **ENV})
    return r.returncode, r.stdout + r.stderr


class Load(threading.Thread):
    """Stores, replaces and deletes files, and notes what there is after each change, and how the backup follows."""

    def __init__(self):
        super().__init__(daemon=True)
        self.files, self.moments, self.stored, self.go, self.bad = {}, [], 0, True, None
        self.pause, self.most = 0.0, None  # so many files at most: then nearly all are replaced soon

    def change(self, f):
        """Does something until it is confirmed."""
        end = time.time() + 60
        while True:
            try:
                return f(primary())
            except (ClientError, BotoCoreError, pymongo.errors.PyMongoError):
                assert time.time() < end, "no change is taken"
                time.sleep(0.2)

    def step(self, i):
        k = f"f{R.randrange(self.most)}" if self.most else f"f{i}" if len(self.files) < 20 or R.random() < 0.8 else R.choice(list(self.files))
        b = os.urandom(R.choice([R.randrange(20_000), R.randrange(400_000), R.randrange(4_000_000)]))
        self.change(lambda p: p.s3.put_object(Bucket="bucket", Key=k, Body=b))
        self.files[k] = hash(b)
        self.stored += len(b)
        if R.random() < 0.08:
            k = R.choice(list(self.files))
            self.change(lambda p: p.s3.delete_object(Bucket="bucket", Key=k))
            del self.files[k]
        # which optime is after all of this and before what comes next
        # (one that a kill left without an answer may be there all the same, and must not count twice)
        d = self.change(lambda p: p.db.x.marks.with_options(write_concern=pymongo.WriteConcern("majority")).replace_one({"_id": i}, {"i": i}, upsert=True) and p.db.admin.command("hello"))
        t = d["lastWrite"]["majorityOpTime"]["ts"] if "majorityOpTime" in d["lastWrite"] else d["lastWrite"]["opTime"]["ts"]
        self.moments.append((f"{t.time}:{t.inc + 1}", i, dict(self.files)))

    def run(self):
        i = 0
        try:
            while self.go:
                self.step(i)
                i += 1
                time.sleep(self.pause)
        except BaseException as e:
            self.bad = e


class Watch(threading.Thread):
    """How far the changes of the database are behind in the backup, whoever saves them."""

    def __init__(self):
        super().__init__(daemon=True)
        self.go, self.seen, self.upto = True, [], 0

    def run(self):
        while self.go:
            now = [m.tells(lambda: saves(m)) for m in members]
            upto = [b["changesSavedUpTo"].timestamp() for b in now if b and "changesSavedUpTo" in b]
            left = sum(b.get("fileBytesToSend", 0) for b in now if b)
            self.upto = max([self.upto, *upto])  # (while nobody saves, it is what the last one said)
            self.seen.append((time.time(), time.time() - self.upto if self.upto else None, left))
            time.sleep(0.2)


def restored(before, i, files, late=False, exe=EXE):
    """Brings back a moment and compares all files, but for those that the restore names. Those are returned."""
    with tempfile.TemporaryDirectory(dir=HOME) as dir:
        code, said = tool("restore", "--from", PLACE, "--dbpath", f"{dir}/d", *(("--before", before) if before else ()), exe=exe)
        if exe != EXE and "a record from another member is older than what is here" in said:
            OLD_FAULT.append(before)
            return set()
        assert code == 0 or late and code == 3, said
        named = set(re.findall(r"^  bucket/(\S+)$", said, re.M))
        if code == 3:
            # the moment that it names has data and files both
            moment = re.search(r"With --before (\S+) and another", said)[1]
            code, whole = tool("restore", "--from", PLACE, "--dbpath", f"{dir}/whole", "--before", moment, exe=exe)
            assert code == 0 and "bucket/" not in whole, whole
        assert late or not named, said
        s = Server(dir=f"{dir}/d")
        try:
            assert not before or s.db.x.marks.count_documents({}) == i + 1, "it is another moment"
            got = {d["k"] for d in s.db.kalkidb_files.objects.find()}
            assert got == set(files), f"{len(got - set(files))} too many, {len(set(files) - got)} missing"
            for k, h in files.items():
                assert k in named or hash(s.s3.get_object(Bucket="bucket", Key=k)["Body"].read()) == h, k
        finally:
            s.stop()
        return named


def begin():
    bare = pymongo.MongoClient(members[0].host, directConnection=True)
    config = {"_id": "rs0", "members": [{"_id": i, "host": m.host} for i, m in enumerate(members)], "settings": {"electionTimeoutMillis": 2000, "heartbeatIntervalMillis": 200}}
    bare.admin.command("replSetInitiate", config)
    until(lambda: bare.admin.command("hello")["isWritablePrimary"])
    bare.admin.command("createUser", "root", pwd="root", roles=["root"])
    until(lambda: all(m.tells(lambda: m.db.admin.command("replSetGetStatus")["myState"] in (1, 2)) for m in members))
    primary().s3.create_bucket(Bucket="bucket")


def kill(load, n):
    """Kills the primary and the one that saves, which may be another one: the first is what matters, the second makes sure that somebody
    takes over. One after the other, as two can't go on without the third."""
    p = primary()
    w = find(saves)
    for m in {p, w} if n % 2 else {p}:
        m.stop(kill=True)
        time.sleep(2)
        find(lambda x: x is not m and saves(x))  # another one has taken over
        m.start()
        until(lambda: m.tells(lambda: m.db.admin.command("replSetGetStatus")["myState"] in (1, 2)))
    assert not load.bad, load.bad
    return members.index(w)


def quiet():
    """Everything is saved."""
    t = primary().db.admin.command("serverStatus")["localTime"]
    find(lambda m: saves(m) and status(m).get("savedUpTo", t) > t)


@contextlib.contextmanager
def three(*more, exe=EXE, env={}):
    """A place and a new set of three members that save there."""
    global place, ENV
    place = Place()
    ENV = {"AWS_ACCESS_KEY_ID": "a", "AWS_SECRET_ACCESS_KEY": "b", "AWS_REGION": "us-east-1", "AWS_ENDPOINT_URL_S3": f"http://127.0.0.1:{place.server_address[1]}", **env}
    shutil.rmtree(STORE, ignore_errors=True)
    os.mkdir(STORE)
    Member.shared = None
    try:
        for _ in range(3):
            members.append(Member(*more, exe=exe))
        begin()
        yield
    finally:
        [m.stop(kill=True) for m in members]
        if SMALL:
            [subprocess.run(["umount", "-l", m.dir]) for m in members]
        members.clear()
        place.shutdown()


def checked():
    code, said = tool("backup", "verify", "--from", PLACE)
    assert code == 0 and "DAMAGED" not in said, said


def takeovers():
    with three():
        load, watch = Load(), Watch()
        # so slow that a member which sent all again would need much longer than the test takes, and faster than files come
        place.speed, load.pause = 12e6, 0.12
        load.start()
        find(saves)
        watch.start()
        writers = []
        for n in range(5):
            until(lambda: load.stored >= MB * 1e6 * (n + 1) / 6 or load.bad)
            writers.append(kill(load, n))
        until(lambda: load.stored >= MB * 1e6 or load.bad)
        load.go = False
        load.join()
        assert not load.bad, load.bad
        quiet()
        ratio = place.came / load.stored
        # all that changes until another one has seen that the first is gone waits: 4 s, 1 s more for the primary, and an election
        behind = sorted(b for _, b, _ in watch.seen if b is not None)
        said = f"{load.stored / 1e6:.0f} MB stored, {ratio:.2f} times that sent, saved in turn by {writers}. Changes were {behind[len(behind) // 2]:.1f} s behind, at most {behind[-1]:.1f}"
        assert ratio < 1.3 and behind[-1] < 20, said
        checked()
        for m in R.sample(load.moments[len(load.moments) // 10 :], 5) + [(None, 0, load.files)]:
            restored(*m)
        named = over_a_slow_line(load)
        return f"{said}. {named} files named that had not come yet"


def over_a_slow_line(load):
    """Much comes at once: the changes go on, and a moment meanwhile names the files that are not there."""
    place.speed = 1.5e6
    w = find(saves)
    more = Load()
    more.files, i = dict(load.files), len(load.moments)
    for _ in range(12):
        b = os.urandom(3_000_000)
        more.change(lambda p: p.s3.put_object(Bucket="bucket", Key=f"g{i}", Body=b))
        more.files[f"g{i}"] = hash(b)
        more.step(i)
        i += 1
    until(lambda: status(w).get("fileBytesToSend"))
    t, start = primary().db.admin.command("serverStatus")["localTime"], time.time()
    until(lambda: status(w)["changesSavedUpTo"] > t)
    took, b = time.time() - start, status(w)
    assert b["fileBytesToSend"] > 5e6 and b["savedUpTo"] < t and took < 12, (took, b)
    w.stop(kill=True)
    said = tool("backup", "list", "--from", PLACE)[1]
    assert "Not all stored files" in said, said
    named = restored(None, 0, more.files, late=True)
    assert named, "no file is named"
    # the next one brings the rest
    place.speed = 1 << 40
    w.start()
    quiet()
    checked()
    said = tool("backup", "list", "--from", PLACE)[1]
    assert "Not all stored files" not in said, said
    restored(None, 0, more.files)
    restored(*R.choice(more.moments))
    if BEFORE:
        code, said = tool("backup", "verify", "--from", PLACE, exe=BEFORE)
        assert code == 0, said
        restored(None, 0, more.files, exe=BEFORE)
    return len(named)


def cut_within_a_file():
    """All are lost while small files are on their way, each a single piece. Wherever in such a piece the backup ends, the newest data comes back and names what had not come yet."""
    with three():
        find(lambda m: saves(m) and status(m).get("lastFullBackup"))
        quiet()
        place.speed, files, p = 1.5e6, {}, primary()
        for i in range(300):
            b = os.urandom(R.randrange(40_000, 60_000))
            p.s3.put_object(Bucket="bucket", Key=f"s{i}", Body=b)
            files[f"s{i}"] = hash(b)
        # (the changes are ahead of the files, and more than one part of these is there)
        until(lambda: any(m.tells(lambda: status(m).get("fileBytesToSend", 0) > 1e6 and status(m)["changesSavedUpTo"] > status(m)["savedUpTo"]) for m in members))
        until(lambda: place.came > 6e6)
        [m.stop(kill=True) for m in members]
        ranges = lambda: sorted((f"{d}/{f}" for d, _, fs in os.walk(f"{STORE}/one/volumes") for f in fs if not f.startswith(".")), key=lambda f: f.split("/")[-2:])
        ends = []
        while len(ranges()) > 1 and len(ends) < 4:
            ends.append(len(restored(None, 0, files, late=True)))
            os.remove(ranges()[-1])  # as if they had been lost a little sooner
        assert len(ends) == 4 and ends == sorted(ends) and ends[0] > 0, ends
        return f"{ends} of {len(files)} files named, by where the backup ends"


def replaced_on_small_disks():
    """One file is replaced again and again, and all members are restarted now and then. What they keep for the backup stays within a tenth of their disks, also what was replaced before a restart."""
    global SMALL
    if os.name != "posix" or os.geteuid() or os.environ.get("KALKIDB_DRIVES"):
        return "NOT RUN: it needs root, for small disks, and files on one drive"
    SMALL = 300
    try:
        with three():
            held = lambda: [sum(os.path.getsize(f"{m.dir}/files/{f}") for f in os.listdir(f"{m.dir}/files")) / 1e6 for m in members]
            most = []
            for n in range(4):
                for _ in range(45):
                    b = os.urandom(1_000_000)
                    primary().s3.put_object(Bucket="bucket", Key="one", Body=b)
                quiet()
                end = time.time() + 15  # (room is won back every ten seconds)
                while max(held()) > 50 and time.time() < end:
                    time.sleep(0.5)
                most.append(max(held()))
                [m.stop(kill=n % 2) for m in members]
                [m.start() for m in members]
                until(lambda: all(m.tells(lambda: m.db.admin.command("replSetGetStatus")["myState"] in (1, 2)) for m in members))
            assert primary().s3.get_object(Bucket="bucket", Key="one")["Body"].read() == b
            quiet()
            restored(None, 0, {"one": hash(b)})
            said = f"{4 * 45} MB replaced, and the members had {', '.join(f'{x:.0f}' for x in most)} MB of it before each restart"
            assert most[-1] <= 50, said
            return said
    finally:
        SMALL = None


def replaced_while_away():
    """Files come and go while the member that saves is down: it still gets what they were, and every moment can be restored."""
    with three():
        load = Load()
        for i in range(10):
            load.step(i)
        quiet()
        w = find(saves)
        if w is primary():
            w.stop(kill=True)
            find(lambda m: m is not w and saves(m))
            w.start()
            quiet()
            w = find(saves)
        w.stop(kill=True)
        moments = []
        for i in range(10, 16):
            for n in range(3):
                b = os.urandom(200_000)
                load.change(lambda p: p.s3.put_object(Bucket="bucket", Key=f"r{n}", Body=b))
                load.files[f"r{n}"] = hash(b)
            load.step(i)
            moments.append(load.moments[-1])
        w.start()
        until(lambda: w.tells(lambda: w.db.admin.command("replSetGetStatus")["myState"] in (1, 2)))
        quiet()
        checked()
        for m in moments:
            restored(*m)
        return f"{len(moments)} moments of the time it was away"


def old_ones_go():
    """Full backups one after the other, of which few are kept, by members that take over from each other: what a kept moment needs stays."""
    keep = 12
    # (the members free the space of deleted files within seconds, else all that they still have is kept)
    with three("--backupKeep", str(keep / 86400), env={"KALKIDB_FILES_HURRY": "1"}):
        load, go, made = Load(), True, []
        place.speed, load.pause, load.most = 30e6, 0.1, 20

        def fulls():
            while go:
                for m in list(members):
                    if m.tells(lambda: saves(m)) and m.tells(lambda: m.db.admin.command("createBackup")):
                        made.append(m)
                time.sleep(1.5)

        load.start()
        find(saves)
        maker = threading.Thread(target=fulls, daemon=True)
        maker.start()
        checks = 0
        for n in range(5):
            time.sleep(4)
            kill(load, n)
        load.go = False
        load.join()
        assert not load.bad, load.bad
        time.sleep(keep / 2 + (20 if os.environ.get("KALKIDB_DRIVES") else 0))   # (volumes on several drives go a little later: they are made whole first)
        go = False
        maker.join()
        quiet()
        [m.stop() for m in members]
        checked()
        line = os.listdir(f"{STORE}/one/lines")[0]
        full = min(os.listdir(f"{STORE}/one/lines/{line}/full")).split("-")[1].split(".")[0]
        first = int(full[:8], 16), int(full[8:], 16)
        kept = [m for m in load.moments if tuple(map(int, m[0].split(":"))) > first]
        assert len(kept) < len(load.moments), "nothing was deleted"
        for m in R.sample(kept, min(6, len(kept))) + kept[:1] + [(None, 0, load.files)]:
            restored(*m)
            checks += 1
        left = {f"{d}" for d in os.listdir(f"{STORE}/one/volumes") if os.listdir(f"{STORE}/one/volumes/{d}")}
        size = sum(os.path.getsize(f"{STORE}/one/volumes/{d}/{f}") for d in left for f in os.listdir(f"{STORE}/one/volumes/{d}"))
        assert size < 0.95 * place.came, f"{size} bytes are left of {place.came}"
        lists = {d for d in os.listdir(f"{STORE}/one/blobs") if os.listdir(f"{STORE}/one/blobs/{d}")}
        assert lists <= left, f"lists of volumes that are gone: {lists - left}"
        return f"{len(load.moments)} moments, {len(kept)} kept, {checks} restored, {len(made)} full backups, {size / 1e6:.0f} MB of files left of {place.came / 1e6:.0f}"


def begun_by_an_older_version():
    if not BEFORE:
        return "NOT RUN: KALKIDB_BEFORE names no older version"
    with three(exe=BEFORE):
        load = Load()
        load.pause = 0.05
        load.start()
        find(saves)
        until(lambda: load.stored >= 60e6 or load.bad)
        # one after the other gets the new version, and at last the one that saves
        w = find(saves)
        for m in sorted(members, key=lambda m: m is w):
            m.stop()
            m.exe = EXE
            m.start()
            until(lambda: m.tells(lambda: m.db.admin.command("replSetGetStatus")["myState"] in (1, 2)))
        kill(load, 1)
        until(lambda: load.stored >= 100e6 or load.bad)
        load.go = False
        load.join()
        assert not load.bad, load.bad
        quiet()
        ratio = place.came / load.stored
        checked()
        for m in R.sample(load.moments[len(load.moments) // 10 :], 4) + [(None, 0, load.files)]:
            restored(*m)
        restored(None, 0, load.files, exe=BEFORE)
        # and back again
        [m.stop() for m in members]
        for m in members:
            m.exe = BEFORE
            m.start()
        load = after(load)
        quiet()
        [m.stop() for m in members]
        checked()
        restored(None, 0, load.files)
        restored(None, 0, load.files, exe=BEFORE)
        return f"{ratio:.2f} times the files sent until all had the new version and two more were killed"


def after(load):
    """Some more changes."""
    more = Load()
    more.files = dict(load.files)
    for i in range(20):
        more.step(len(load.moments) + i)
    return more


with open(KEY, "w", opener=lambda p, f: os.open(p, f, 0o600)) as f:
    f.write("onlyForThisTest")
members, place, ENV, SMALL, all_said = [], None, {}, None, []
for t in takeovers, old_ones_go, replaced_while_away, cut_within_a_file, replaced_on_small_disks, begun_by_an_older_version:
    if len(sys.argv) < 2 or sys.argv[1] in t.__name__:
        start = time.time()
        said = t()
        all_said.append(said)
        print(f"{t.__name__}: {said} ({time.time() - start:.0f} s)", flush=True)
if OLD_FAULT:
    print(f"The older version could not restore {len(OLD_FAULT)} times where two members had saved the same changes, a fault of its own")
shutil.rmtree(HOME)
print("ok: " + all_said[0])

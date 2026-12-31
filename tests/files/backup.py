"""`--backupTo` with stored files: each byte is sent once, also when the server is killed in the middle, and what is saved brings all files
back. Run: python3 tests/files/backup.py [part of a test's name]. The test with an S3 place needs S3_SERVER, the path of versitygw
(go install github.com/versity/versitygw/cmd/versitygw@latest). A build with --features tiny-segments has many small volumes."""
import contextlib, hashlib, os, random, re, shutil, subprocess, sys, tempfile, threading, time
import boto3, pymongo, zstandard
from botocore.config import Config
from server import EXE, Server, free_port

R = random.Random(7)


class Set(Server):
    """A replica set of one member, which saves changes too."""

    def start(self):
        new = not os.path.exists(f"{self.dir}/replset")
        if new:  # the first user, before there is a set
            options, self.options = self.options, ()
            super().start()
            self.stop()
            self.options = (*options, "--keyFile", f"{self.dir}/key")
            with open(f"{self.dir}/key", "w", opener=lambda p, f: os.open(p, f, 0o600)) as f:
                f.write("a key that the members of a set share")
        super().start()
        if new:
            self.db.admin.command("replSetInitiate", {"_id": "rs0", "members": [{"_id": 0, "host": f"127.0.0.1:{self.port}"}]})
        until(lambda: self.db.admin.command("hello")["isWritablePrimary"])


def until(f, seconds=150):
    end = time.time() + seconds
    while not f():
        assert time.time() < end, "it takes too long"
        time.sleep(0.05)


def status(s):
    return s.db.admin.command("serverStatus")["kalkidb"]["backup"]


def settled(s, full=False):
    """Waits until all that is there now is saved, and in a full backup too if that is asked for."""
    t = s.db.admin.command("serverStatus")["localTime"]
    if full:
        s.db.admin.command("createBackup")
    until(lambda: status(s)["state"] == "ok" and status(s)["savedUpTo"] > t and (not full or status(s)["lastFullBackup"] >= t))


def put(s, files, n, size):
    """Stores new files, and replaces and deletes some."""
    for _ in range(n):
        k = f"f{len(files)}" if len(files) < 10 or R.random() < 0.7 else R.choice(list(files))
        files[k] = os.urandom(R.randrange(size))
        s.s3.put_object(Bucket="bucket", Key=k, Body=files[k])
        if R.random() < 0.1:
            del files[k]
            s.s3.delete_object(Bucket="bucket", Key=k)


def tool(*a, env=None):
    r = subprocess.run([EXE, *a], capture_output=True, text=True, env={**os.environ, **(env or {})})
    assert r.returncode == 0, r.stdout + r.stderr
    return r.stdout


def opened(name, b):
    """What went into an object of an archive without a key (src/backups/vault/seal.rs)."""
    assert b[:9] == b"KALKIBK1\0"
    at, n, out = 41, 0, []
    while True:
        word = int.from_bytes(b[at : at + 4], "little")
        size = word & (1 << 30) - 1
        body, proof = b[at + 4 : at + 4 + size], b[at + 4 + size : at + 20 + size]
        assert hashlib.sha256(n.to_bytes(8, "little") + word.to_bytes(4, "little") + name.encode() + body).digest()[:16] == proof
        out.append(zstandard.ZstdDecompressor().decompress(body, 1 << 20) if word >> 31 else body)
        at, n = at + 20 + size, n + 1
        if word >> 30 & 1:
            assert at == len(b)
            return b"".join(out)


def volumes(at):
    """{id: content} of all volumes in a directory with an archive."""
    v = {}
    for d in sorted(os.listdir(f"{at}/volumes")) if os.path.exists(f"{at}/volumes") else []:
        v[d] = b""
        for f in sorted(f for f in os.listdir(f"{at}/volumes/{d}") if not f.startswith(".")):
            a, b = (int(x, 16) for x in f.split("-"))
            part = opened(f"volumes/{d}/{f}", open(f"{at}/volumes/{d}/{f}", "rb").read())
            assert a == len(v[d]) and b - a == len(part), f"{d}/{f}: {len(v[d])}"
            v[d] += part
    return v


def back(at, files, *options, place=None, env=None):
    """Restores, and compares all files."""
    with tempfile.TemporaryDirectory(prefix="kalkidb-back-") as dir:
        to = f"{dir}/d"
        tool("restore", "--from", place or at, "--dbpath", to, *options, env=env)
        if not os.path.exists(f"{to}/files"):  # until restore brings them by itself
            os.mkdir(f"{to}/files")
            for id, b in volumes(at).items():
                open(f"{to}/files/{id}.vol", "wb").write(b)
        s = Server(dir=to)
        try:
            got = {d["k"] for d in s.db.kalkidb_files.objects.find()}
            assert got == set(files), f"{len(got - set(files))} too many, {len(set(files) - got)} missing"
            for k, b in files.items():
                assert s.s3.get_object(Bucket="bucket", Key=k)["Body"].read() == b, k
        finally:
            s.stop()


def sent_once(at, s, some=1.03):
    """All bytes in the archive's volumes, against those in the server's. Volumes that the server has deleted since are in the archive too,
    and there no byte may be twice."""
    had = {f[:-4]: os.path.getsize(f"{s.dir}/files/{f}") for f in os.listdir(f"{s.dir}/files")}
    saved = {id: [f for f in os.listdir(f"{at}/volumes/{id}") if not f.startswith(".")] for id in os.listdir(f"{at}/volumes")}
    for id in saved.keys() - had.keys():
        ends = sorted([int(x, 16) for x in f.split("-")] for f in saved[id])
        assert all(a[1] == b[0] for a, b in zip([[0, 0], *ends], ends)), f"volume {id} is not there once: {ends}"
    sent = sum(os.path.getsize(f"{at}/volumes/{id}/{f}") for id in saved.keys() & had.keys() for f in saved[id])
    had = sum(had.values())
    assert 0.97 < sent / had < some, f"{sent} bytes sent of {had}"
    return f"{sent / had:.3f} times the bytes"


@contextlib.contextmanager
def places(n=1):
    dirs = [tempfile.mkdtemp(prefix="kalkidb-archive-") for _ in range(n)]
    try:
        yield dirs[0] if n == 1 else dirs
    finally:
        [shutil.rmtree(d) for d in dirs]


def options(at, *more):
    return "--replSet", "rs0", "--backupTo", at, "--backupEvery", "1", *more


def killed_in_the_middle():
    """The server is killed while it sends. Each byte is there once in the end."""
    with places() as at, Set(*options(at)) as s:
        s.s3.create_bucket(Bucket="bucket")
        files, cut = {}, 0
        for _ in range(8):
            before = status(s)["fileBytesSaved"]
            put(s, files, 12, 3_000_000)
            until(lambda: status(s)["fileBytesSaved"] > before)
            s.stop(kill=True)
            cut += sum(map(len, volumes(at).values())) < sum(os.path.getsize(f"{s.dir}/files/{f}") for f in os.listdir(f"{s.dir}/files"))
            s.start()
        # much at once, so that it is in the middle for certain
        s.stop()
        with_backup, s.options = s.options, tuple(o for o in s.options if o not in ("--backupTo", at, "--backupEvery", "1"))
        s.start()
        put(s, files, 6, 60_000_000)
        s.stop()
        s.options = with_backup
        s.start()
        until(lambda: status(s)["fileBytesSaved"] > 0)
        s.stop(kill=True)
        saved = sum(map(len, volumes(at).values()))
        assert saved < sum(os.path.getsize(f"{s.dir}/files/{f}") for f in os.listdir(f"{s.dir}/files")), "it was not killed in the middle"
        s.start()
        settled(s, full=True)
        assert status(s)["fileBytesSaved"] > 0
        put(s, files, 10, 500_000)
        settled(s)
        n = sent_once(at, s, 1.05)
        said = tool("backup", "verify", "--from", at)
        assert "volumes of stored files" in said and "DAMAGED" not in said, said
        assert "Stored files: " in tool("backup", "list", "--from", at)
        back(at, files)
        return f"{len(files)} files, killed {cut + 1} times while it sent, {n}"


def without_a_set():
    """Only full backups are made, and each has the files of its time."""
    with places() as at, Server("--backupTo", at) as s:
        s.s3.create_bucket(Bucket="bucket")
        files = {}
        for _ in range(3):
            put(s, files, 15, 2_000_000)
            n = status(s)["fullBackups"]
            s.db.admin.command("createBackup")
            until(lambda: status(s)["fullBackups"] > n and "fullBackupSince" not in status(s))
        n = sent_once(at, s)
        tool("backup", "verify", "--from", at)
        back(at, files)
        return n


def an_older_state_comes_back():
    """The newest volume goes on differently from the one that is saved: that one stays as it is."""
    with places() as at, Set(*options(at)) as s:
        s.s3.create_bucket(Bucket="bucket")
        files = {}
        put(s, files, 10, 1_000_000)
        settled(s, full=True)
        s.stop()
        old, first = s.dir + ".old", dict(files)
        shutil.copytree(s.dir, old)
        s.start()
        put(s, first, 10, 1_000_000)
        settled(s)
        s.stop()
        shutil.rmtree(s.dir)
        os.rename(old, s.dir)
        s.start()
        put(s, files, 10, 1_000_000)
        settled(s, full=True)
        put(s, files, 5, 1_000_000)
        settled(s)
        said = tool("backup", "verify", "--from", at)
        assert "DAMAGED" not in said, said
        lines = re.findall(r"Line (\S+),", tool("backup", "list", "--from", at))
        assert len(lines) == 2, lines
        back(at, first, "--line", lines[0])
        back(at, files, "--line", lines[1])
        return f"{len(volumes(at))} volumes"


def another_member_goes_on():
    """One member of a set saves, and dies. Another one goes on, with volumes of its own, and all files come back, those from before its
    first full backup too."""
    with places() as at, Set(*options(at)) as a, tempfile.TemporaryDirectory(prefix="kalkidb-b-") as dir:
        a.s3.create_bucket(Bucket="bucket")
        files = {}
        shutil.copy(f"{a.dir}/key", f"{dir}/key")
        b = Server("--replSet", "rs0", "--keyFile", f"{dir}/key", dir=dir)
        try:
            admin = a.db.admin
            # (two can't go on without one of them, so the other one needs no vote while there are two)
            conf = admin.command("replSetGetConfig")["config"]
            conf["version"] += 1
            conf["members"].append({"_id": 1, "host": f"127.0.0.1:{b.port}", "votes": 0, "priority": 0})
            admin.command("replSetReconfig", conf)
            put(a, files, 15, 1_000_000)
            settled(a, full=True)
            put(a, files, 5, 1_000_000)
            settled(a)
            until(lambda: b.db.admin.command("hello").get("secondary") and b.db.kalkidb_files.get_collection("objects", read_preference=pymongo.ReadPreference.SECONDARY).count_documents({}) == len(files))
            a.stop()
            b.stop()
            b.options += ("--backupTo", at, "--backupEvery", "1")
            b.start()
            conf["version"] += 1
            conf["members"] = [{"_id": 1, "host": f"127.0.0.1:{b.port}"}]
            b.db.admin.command("replSetReconfig", conf, force=True)
            until(lambda: b.db.admin.command("hello")["isWritablePrimary"])
            put(b, files, 10, 1_000_000)
            settled(b)
            tool("backup", "verify", "--from", at)
            back(at, files)
        finally:
            b.stop()


def old_ones_go():
    """Volumes that no kept backup needs are deleted, and all that is needed stays."""
    with places() as at, Set(*options(at, "--backupKeep", str(3 / 86400))) as s:
        s.s3.create_bucket(Bucket="bucket")
        files = {}
        put(s, files, 10, 1_000_000)
        settled(s, full=True)
        # one that a member has left behind that is gone
        lost = f"{at}/volumes/{1 << 20:016x}"
        shutil.copytree(f"{at}/volumes/{sorted(volumes(at))[0]}", lost)
        time.sleep(3.5)
        for _ in range(3):
            put(s, files, 5, 1_000_000)
            settled(s, full=True)
            time.sleep(1)
        until(lambda: not os.path.exists(lost))
        tool("backup", "verify", "--from", at)
        back(at, files)


def damage_is_found():
    with places() as at, Set(*options(at)) as s:
        s.s3.create_bucket(Bucket="bucket")
        put(s, {}, 10, 1_000_000)
        settled(s, full=True)
        s.stop()
        names = sorted(f"{d}/{f}" for d, _, fs in os.walk(f"{at}/volumes") for f in fs)
        whole = open(names[0], "rb").read()
        for b in None, whole[:-9], whole[:5000] + bytes([whole[5000] ^ 1]) + whole[5001:]:
            os.remove(names[0]) if b is None else open(names[0], "wb").write(b)
            r = subprocess.run([EXE, "backup", "verify", "--from", at], capture_output=True, text=True)
            assert r.returncode == 2 and "DAMAGED" in r.stdout, r
        open(names[0], "wb").write(whole)
        tool("backup", "verify", "--from", at)


class Slow(threading.Thread):
    """Stands before a server, and cuts some connections in the middle."""

    def __init__(self, to):
        super().__init__(daemon=True)
        import socket

        self.to, self.socket, self.cuts = to, socket, 0
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.port = self.listener.getsockname()[1]
        self.start()

    def run(self):
        while True:
            a = self.listener.accept()[0]
            b = self.socket.create_connection(("127.0.0.1", self.to))
            most = R.randrange(1 << 20) if R.random() < 0.08 else None
            for x, y, m in (a, b, most), (b, a, None):
                threading.Thread(target=self.carry, args=(x, y, m), daemon=True).start()

    def carry(self, x, y, most):
        with contextlib.suppress(OSError):
            while d := x.recv(65536):
                if most is not None and (most := most - len(d)) < 0:
                    self.cuts += 1
                    break
                y.sendall(d)
        for s in x, y:
            with contextlib.suppress(OSError):
                s.shutdown(self.socket.SHUT_RDWR)


def in_a_bucket():
    """The place is S3, its connections break, and the server is killed while it sends."""
    if not os.environ.get("S3_SERVER"):
        return "NOT RUN: S3_SERVER names no server"
    with places() as store:
        port, log = free_port(), open(f"{store}.log", "w")
        os.makedirs(f"{store}/kalki-backups")
        env = {"AWS_ACCESS_KEY_ID": "tester", "AWS_SECRET_ACCESS_KEY": "a secret/with+signs", "AWS_REGION": "eu-west-1"}
        gate = subprocess.Popen([os.environ["S3_SERVER"], "--port", f"127.0.0.1:{port}", "--region", "eu-west-1", "--access", "tester", "--secret", env["AWS_SECRET_ACCESS_KEY"], "posix", store], stdout=log, stderr=log)
        try:
            time.sleep(1)
            cut = Slow(port)
            env["AWS_ENDPOINT_URL_S3"] = f"http://127.0.0.1:{cut.port}"
            place = "s3://kalki-backups/one"
            with Set(*options(place), env=env) as s:
                s.s3.create_bucket(Bucket="bucket")
                files = {}
                for _ in range(4):
                    before = status(s)["fileBytesSaved"]
                    put(s, files, 12, 2_000_000)
                    until(lambda: status(s)["fileBytesSaved"] > before)
                    s.stop(kill=True)
                    s.start()
                settled(s, full=True)
                n = sent_once(f"{store}/kalki-backups/one", s, 1.05)
                tool("backup", "verify", "--from", place, env=env)
                back(f"{store}/kalki-backups/one", files, place=place, env=env)
                return f"{n}, {cut.cuts} connections cut"
        finally:
            gate.kill()
            os.remove(f"{store}.log")


TESTS = [killed_in_the_middle, without_a_set, another_member_goes_on, an_older_state_comes_back, old_ones_go, damage_is_found, in_a_bucket]
if __name__ == "__main__":
    for t in TESTS:
        if len(sys.argv) < 2 or sys.argv[1] in t.__name__:
            start = time.time()
            print(f"{t.__name__}: {t() or 'ok'} ({time.time() - start:.0f} s)", flush=True)
    print("ok")

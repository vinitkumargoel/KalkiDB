"""The door for SFTP (--sftp): what programs see and do there, that it refuses whatever S3 refuses, and that nothing leads past that.

With paramiko, message by message, and with the programs people use, as far as they are here: sftp, scp, psftp, lftp, rclone and sshfs."""
import concurrent.futures, hashlib, io, os, random, shutil, signal, socket, stat, struct, subprocess, sys, tempfile, time

try:
    import paramiko
except ImportError:
    print("needs paramiko: pip install paramiko")
    sys.exit(3)
import logging
from paramiko.sftp import CMD_READ, CMD_WRITE
from server import EXE, Server, free_port

logging.getLogger("paramiko").setLevel(logging.CRITICAL)
DONE = []
ONLY = sys.argv[1:]


def test(f):
    DONE.append(f)
    return f


def same(got, want, what=""):
    assert got == want, f"{what}: {got!r}, not {want!r}"


class Lab(Server):
    """A server with this door. `s.sftp()` is a session of a key that may do everything."""

    def __init__(self, *options, **more):
        self.at = free_port()
        self.open = []
        super().__init__("--sftp", self.at, *options, **more)

    def line(self, user=None, password=None):
        t = paramiko.Transport(("127.0.0.1", self.at))
        self.open.append(t)
        t.connect(username=user or self.key, password=password or self.secret)
        return t

    def sftp(self, user=None, password=None):
        return paramiko.SFTPClient.from_transport(self.line(user, password))

    def stop(self, kill=False):
        for t in self.open:
            t.close()
        self.open = []
        super().stop(kill)

    def get(self, bucket, key):
        return self.s3.get_object(Bucket=bucket, Key=key)["Body"].read()

    def keys(self, bucket):
        return [o["Key"] for o in self.s3.list_objects_v2(Bucket=bucket).get("Contents", [])]

    def user(self, name, roles):
        self.db.admin.command("createUser", name, pwd=name, roles=roles)
        return name, name


def refused(f, *a, code="denied", **k):
    """What the door says: denied (3), missing (2) or a failure (4)."""
    try:
        r = f(*a, **k)
    except PermissionError:
        got = "denied"
    except FileNotFoundError:
        got = "missing"
    except OSError as e:
        got = "failure" if e.args[0] != "Garbage packet received" else "garbage"
    else:
        got = f"done: {r!r}"
    same(got, code, f"{getattr(f, '__name__', f)}{a}")


def put(c, path, data, mode="wb"):
    with c.open(path, mode) as f:
        f.write(data)


def get(c, path):
    with c.open(path, "rb") as f:
        return f.read()


def shut_out(c):
    """The session is closed, and soon."""
    for _ in range(80):
        if not c.get_channel().get_transport().is_active():
            return
        time.sleep(.1)
    raise AssertionError("the session is still open")


# ---- files and folders ----

@test
def files_are_the_same_as_over_s3(s):
    c = s.sftp()
    c.mkdir("/box")
    data = os.urandom(3_000_000)
    put(c, "/box/a/b/file.PNG", data)
    same(s.get("box", "a/b/file.PNG"), data)
    h = s.s3.head_object(Bucket="box", Key="a/b/file.PNG")
    same((h["ETag"], h["ContentType"]), (f'"{hashlib.md5(data).hexdigest()}"', "image/png"))
    s.s3.put_object(Bucket="box", Key="from-s3.txt", Body=b"hello")
    same((get(c, "/box/from-s3.txt"), sorted(c.listdir("/box")), c.listdir("/box/a")), (b"hello", ["a", "from-s3.txt"], ["b"]))
    st = c.stat("/box/from-s3.txt")
    assert st.st_size == 5 and stat.S_ISREG(st.st_mode) and abs(st.st_mtime - time.time()) < 100
    assert all(stat.S_ISDIR(c.stat(p).st_mode) for p in ("/", "/box", "/box/a", "/box/a/b", "box/a/../a/./b//"))
    for p in ("/box/a/c", "/box/A", "/box/from-s3.txt/x", "/none", "/none/x"):
        refused(c.stat, p, code="missing")
    put(c, "/box/from-s3.txt", b"bye")
    same(s.get("box", "from-s3.txt"), b"bye")
    put(c, "/box/empty", b"")
    same((s.get("box", "empty"), get(c, "/box/empty")), (b"", b""))
    c.remove("/box/empty")
    refused(c.remove, "/box/empty", code="missing")
    refused(c.remove, "/box/a", code="failure")
    refused(c.open, "/box/a", code="failure")
    refused(c.open, "/box/a", "w", code="failure")


@test
def folders(s):
    c = s.sftp()
    c.mkdir("/box")
    refused(c.mkdir, "/box", code="failure")
    refused(c.mkdir, "/Not a bucket", code="failure")
    c.mkdir("/box/d")
    same((c.listdir("/box"), c.listdir("/box/d"), s.keys("box")), (["d"], [], ["d/"]))
    refused(c.mkdir, "/box/d", code="failure")
    put(c, "/box/d/x", b"1")
    refused(c.rmdir, "/box/d", code="failure")
    refused(c.rmdir, "/box/d/x", code="failure")
    refused(c.rmdir, "/box", code="failure")
    c.remove("/box/d/x")
    same(c.listdir("/box/d"), [])
    c.rmdir("/box/d")
    same(s.keys("box"), [])
    refused(c.rmdir, "/box/d", code="missing")
    # a folder that only its files make is gone with the last of them. Whoever deletes all of it still gets to the end
    put(c, "/box/p/q/r", b"1")
    c.remove("/box/p/q/r")
    same(c.listdir("/box/p/q"), [])
    c.rmdir("/box/p/q")
    c.rmdir("/box/p")
    refused(c.stat, "/box/p", code="missing")
    c.rmdir("/box")
    same(c.listdir("/"), [])
    refused(c.rmdir, "/box", code="missing")
    refused(c.rmdir, "/", code="denied")


@test
def long_lists(s):
    s.s3.create_bucket(Bucket="many")
    names = [f"d/{i:05}" for i in range(2300)] + [f"d/{i:05}/x" for i in range(0, 2300, 5)] + ["d/z/1", "d//hidden", "d/../up", "d/./dot", "d/new\nline"]
    with concurrent.futures.ThreadPoolExecutor(16) as pool:
        list(pool.map(lambda k: s.s3.put_object(Bucket="many", Key=k, Body=b"x", Metadata={"mtime": "1000000000.5"}), names))
    c = s.sftp()
    all = c.listdir_attr("/many/d")
    # (where a file and a folder have one name, the file is there. What no path can name is left out)
    same(sorted(a.filename for a in all), sorted([f"{i:05}" for i in range(2300)] + ["z", "new\nline"]))
    assert all[0].st_mtime == 1_000_000_000 and "\n" not in "".join(a.longname for a in all)
    same(get(c, "/many/d/00005/x"), b"x")
    same(len(c.listdir("/many")), 1)


@test
def new_names(s):
    c = s.sftp()
    for b in ("one", "two", "kept"):
        c.mkdir("/" + b)
    s.s3.put_bucket_versioning(Bucket="kept", VersioningConfiguration={"Status": "Enabled"})
    for b in ("one", "kept"):
        put(c, f"/{b}/a", b"a")
        put(c, f"/{b}/b", b"b")
        refused(c.rename, f"/{b}/a", f"/{b}/b", code="failure")
        same((get(c, f"/{b}/a"), get(c, f"/{b}/b")), (b"a", b"b"))
        c.posix_rename(f"/{b}/a", f"/{b}/b")
        same((get(c, f"/{b}/b"), c.listdir("/" + b)), (b"a", ["b"]))
        c.rename(f"/{b}/b", f"/{b}/c/d")
        same((get(c, f"/{b}/c/d"), c.listdir("/" + b)), (b"a", ["c"]))
        put(c, f"/{b}/c/e", b"e")
        c.rename(f"/{b}/c", f"/{b}/f/g")
        same((sorted(s.keys(b)), get(c, f"/{b}/f/g/e")), (["f/g/d", "f/g/e"], b"e"))
        refused(c.rename, f"/{b}/f", f"/{b}/f/h", code="failure")
        refused(c.rename, f"/{b}/none", f"/{b}/x", code="missing")
        c.rename(f"/{b}/f", f"/two/{b}")
        same(s.keys(b), [])
    same(sorted(s.keys("two")), ["kept/g/d", "kept/g/e", "one/g/d", "one/g/e"])
    refused(c.rename, "/two", "/three", code="failure")
    refused(c.rename, "/two/one/g/d", "/none/d", code="missing")
    refused(c.posix_rename, "/two/one/g/d", "/two/kept", code="failure")


@test
def times_stay(s):
    c = s.sftp()
    c.mkdir("/box")
    put(c, "/box/a", b"1")
    c.utime("/box/a", (5, 1_000_000_000))
    same((c.stat("/box/a").st_mtime, c.listdir_attr("/box")[0].st_mtime), (1_000_000_000, 1_000_000_000))
    same(s.s3.head_object(Bucket="box", Key="a")["Metadata"], {"mtime": "1000000000"})
    c.chmod("/box/a", 0o600)
    c.chown("/box/a", 5, 5)
    refused(c.utime, "/box/none", (1, 1), code="missing")
    # what somebody has said of the file over S3 is still there after a small change
    s.s3.put_object(Bucket="box", Key="t", Body=b"123456", Metadata={"by": "me"}, ContentType="a/b", Tagging="k=v")
    c.truncate("/box/t", 3)
    h = s.s3.head_object(Bucket="box", Key="t")
    same((s.get("box", "t"), h["Metadata"], h["ContentType"], s.s3.get_object_tagging(Bucket="box", Key="t")["TagSet"]), (b"123", {"by": "me"}, "a/b", [{"Key": "k", "Value": "v"}]))
    c.truncate("/box/t", 0)
    same(s.get("box", "t"), b"")
    c.truncate("/box/t", 100)
    same(s.get("box", "t"), bytes(100))


# ---- how files are written ----

@test
def writes_in_many_ways(s):
    c = s.sftp()
    c.mkdir("/box")
    n = random.Random(3)
    old = n.randbytes(700_000)
    # out of order, as from programs that don't wait
    parts = [(i, old[i:i + 30_000]) for i in range(0, len(old), 30_000)]
    n.shuffle(parts)
    with c.open("/box/f", "wb") as f:
        for at, p in parts:
            f.seek(at)
            f.write(p)
        same(f.stat().st_size, len(old))
        same(c.stat("/box/f").st_size, len(old))
        same(s.keys("box"), [])   # it is there when it is whole
    same(s.get("box", "f"), old)
    with c.open("/box/f", "ab") as f:
        f.write(b"more")
    same(s.get("box", "f"), old + b"more")
    # a part in the middle and at the end, and all else stays
    with c.open("/box/f", "r+b") as f:
        same(f.read(10), old[:10])
        f.seek(100_000)
        f.write(b"X" * 5)
        f.seek(600_000)
        f.write(b"Y" * 5)
    same(s.get("box", "f"), old[:100_000] + b"X" * 5 + old[100_005:600_000] + b"Y" * 5 + old[600_005:] + b"more")
    with c.open("/box/gap", "wb") as f:
        f.seek(1000)
        f.write(b"z")
    same(s.get("box", "gap"), bytes(1000) + b"z")
    # what can't be done is said, and leaves the old file
    before = s.get("box", "f")
    f = c.open("/box/f", "wb")
    f.write(b"a" * 1000)
    f.seek(10)
    refused(f.write, b"b", code="failure")
    refused(f.write, b"c", code="failure")
    try:
        f.close()
    except OSError:
        pass
    f = c.open("/box/gap2", "wb")
    f.seek(1 << 40)
    f.write(b"z")
    closes_with_error(f)
    same((s.get("box", "f"), sorted(s.keys("box"))), (before, ["f", "gap"]))
    refused(c.open, "/box/f", "wx", code="failure")
    put(c, "/box/new", b"1", "wx")
    same(s.get("box", "new"), b"1")


def closes_with_error(f):
    """paramiko passes over errors when a file is closed, so the message goes by hand."""
    from paramiko.sftp import CMD_CLOSE
    try:
        f.sftp._request(CMD_CLOSE, f.handle)
    except OSError:
        f._closed = True
        return
    raise AssertionError("it was closed without an error")


@test
def changes_before_the_end(s):
    """sshfs says that a file is written only after it has asked for more to be done with it."""
    c = s.sftp()
    c.mkdir("/box")
    f = c.open("/box/a", "wb")
    f.write(b"new")
    c.utime("/box/a", (1, 1_000_000_000))
    same(s.keys("box"), [])
    c.posix_rename("/box/a", "/box/b")
    same((s.keys("box"), c.stat("/box/b").st_mtime, f.stat().st_size), (["b"], 1_000_000_000, 3))
    refused(f.write, b"more", code="failure")
    f.close()
    g = c.open("/box/b", "wb")
    g.write(b"never")
    c.remove("/box/b")
    g.close()
    same(s.keys("box"), [])
    # but nobody else's
    f = c.open("/box/a", "wb")
    f.write(b"1")
    refused(s.sftp().rename, "/box/a", "/box/b", code="missing")
    f.close()
    same(s.keys("box"), ["a"])


@test
def many_questions_at_once(s):
    """Far more is asked for than there is room for on the line, and nobody takes the answers at first."""
    data = os.urandom(20_000_000)
    s.s3.create_bucket(Bucket="box")
    s.s3.put_object(Bucket="box", Key="f", Body=data)
    c = s.sftp()
    f = c.open("/box/f")
    ch, got = c.get_channel(), {}
    ch.settimeout(20)
    ch.in_window_threshold = 0   # it says of each byte it takes that there is room again, as rclone does
    for i in range(0, len(data), 10_000):
        m = struct.pack(">BI", 5, i) + struct.pack(">I", len(f.handle)) + f.handle + struct.pack(">QI", i, 10_000)
        ch.sendall(struct.pack(">I", len(m)) + m)
    more = b""
    while len(got) < len(data) // 10_000:
        more += ch.recv(3000)
        while len(more) >= 4 and len(more) >= 4 + (n := struct.unpack(">I", more[:4])[0]):
            kind, id, size = struct.unpack(">BII", more[4:13])
            same((kind, size, n), (103, 10_000, 10_009))
            got[id], more = more[13:4 + n], more[4 + n:]
    assert b"".join(got[i] for i in range(0, len(data), 10_000)) == data


@test
def two_at_the_same_file(s):
    a, b = s.sftp(), s.sftp()
    a.mkdir("/box")
    f, g = a.open("/box/f", "wb"), b.open("/box/f", "wb")
    f.write(b"first" * 10_000)
    g.write(b"second" * 10_000)
    f.close()
    same(s.get("box", "f"), b"first" * 10_000)
    r = a.open("/box/f", "rb")
    same(r.read(5), b"first")
    g.close()
    same(s.get("box", "f"), b"second" * 10_000)
    # who adds to a file that was replaced meanwhile would lose what the other one wrote
    f = a.open("/box/f", "ab")
    f.write(b"!")
    put(b, "/box/f", b"third")
    closes_with_error(f)
    same(s.get("box", "f"), b"third")
    f, g = a.open("/box/n", "wx"), b.open("/box/n", "wx")
    f.close()
    closes_with_error(g)


@test
def what_breaks_off_leaves_nothing(s):
    c = s.sftp()
    c.mkdir("/box")
    put(c, "/box/f", b"old")
    for name in ("f", "g"):
        t = s.line()
        f = paramiko.SFTPClient.from_transport(t).open("/box/" + name, "wb")
        f.write(os.urandom(2_000_000))
        t.close()
    time.sleep(1)
    same((s.get("box", "f"), s.keys("box")), (b"old", ["f"]))
    put(c, "/box/f", b"x" * 3_000_000)
    s.stop(kill=True)
    s.start()
    c = s.sftp()
    same((get(c, "/box/f"), c.listdir("/box")), (b"x" * 3_000_000, ["f"]))


@test
def full_buckets(s):
    s.s3.create_bucket(Bucket="small")
    from bson.int64 import Int64
    s.inside.kalkidb_files.buckets.update_one({"_id": "small"}, {"$set": {"most": {"bytes": Int64(2_000_000)}}})
    c = s.sftp()
    put(c, "/small/a", bytes(1_000_000))
    f = c.open("/small/b", "wb")
    try:
        f.write(bytes(1_500_000))
    except OSError:
        pass
    closes_with_error(f)
    same(s.keys("small"), ["a"])


# ---- who may do what ----

ACT = [{"bucket": "box", "folder": "in/", "level": "write"}]


def fill(s):
    s.s3.create_bucket(Bucket="box")
    s.s3.create_bucket(Bucket="other")
    for k in ("top", "in/a", "in/deep/b", "inner/c", "out/d"):
        s.s3.put_object(Bucket="box", Key=k, Body=k.encode())
    s.s3.put_object(Bucket="other", Key="secret", Body=b"s")


@test
def a_key_for_one_folder(s):
    fill(s)
    c = s.sftp(*s.new_key(ACT))
    same((c.listdir("/"), c.listdir("/box"), sorted(c.listdir("/box/in")), c.listdir("/box/in/deep")), (["box"], ["in"], ["a", "deep"], ["b"]))
    same(get(c, "/box/in/a"), b"in/a")
    put(c, "/box/in/new", b"1")
    c.rename("/box/in/new", "/box/in/newer")
    c.remove("/box/in/newer")
    ways = ["/box/{}", "/box/in/../{}", "/box/in/deep/../../{}", "box/./in/..//{}", "/other/../box/{}", "/../box/in/../{}", "/box/in/x/../../{}"]
    for w in ways:
        for k in ("top", "out/d", "inner/c", "nothing"):
            p = w.format(k)
            for f in (c.stat, c.lstat, c.open, c.remove, c.rmdir, c.mkdir):
                refused(f, p)
            refused(c.open, p, "w")
            refused(c.open, p, "a")
            refused(c.rename, p, "/box/in/x")
            refused(c.rename, "/box/in/a", p)
            refused(c.posix_rename, "/box/in/a", p)
            refused(c.utime, p, (1, 1))
            refused(c.truncate, p, 0)
        refused(c.listdir, w.format("out"))
        refused(c.listdir, w.format("inner"))
    for p in ("/other", "/other/secret", "/nobucket", "/kalkidb_files", "/etc/passwd", "/box/in\\..\\..\\out\\d", "/box/%69n/a", "/box/IN/a", "/box/in%2f..%2ftop"):
        refused(c.stat, p)
        refused(c.open, p, code="denied" if p.count("/") > 1 else "failure")   # (no bucket is a file, so this tells nothing)
    refused(c.listdir, "/other")
    refused(c.mkdir, "/new-bucket")
    refused(c.rmdir, "/box")
    refused(c.rmdir, "/other")
    refused(c.rename, "/box/in", "/box/elsewhere")
    refused(c.rename, "/box/out", "/box/in/out")
    # no links, neither made nor followed
    for f in (lambda: c.symlink("/box/top", "/box/in/link"), lambda: c.symlink("../top", "/box/in/link"), lambda: c.readlink("/box/in/a")):
        refused(f, code="failure")
    same(c.normalize("/box/in/../../../x/."), "/x")
    # keys that no path can mean don't mean another one
    s.s3.put_object(Bucket="box", Key="in/../top2", Body=b"odd")
    s.s3.put_object(Bucket="box", Key="top2", Body=b"mine")
    refused(c.open, "/box/in/../top2")
    same(sorted(c.listdir("/box/in")), ["a", "deep"])
    same(sorted(s.keys("box")), sorted(["top", "in/a", "in/deep/b", "inner/c", "out/d", "in/../top2", "top2"]))


@test
def a_key_that_only_uploads(s):
    fill(s)
    for access, base, up in (([{"bucket": "box", "folder": "in/", "can": ["upload"]}], "/box/in", "/box/in"), ([{"bucket": "box", "can": ["upload"]}], "/box", "/box")):
        c = s.sftp(*s.new_key(access))
        same(c.listdir("/"), ["box"])
        put(c, up + "/sent", b"new")
        same(s.get("box", (up + "/sent")[5:]), b"new")
        same(stat.S_ISDIR(c.stat(up).st_mode), True)
        refused(c.listdir, up)
        for k in ("a", "sent", "none", "deep"):
            for f in (c.stat, c.open, c.remove):
                refused(f, f"/box/in/{k}")
            refused(c.rename, f"/box/in/{k}", "/box/in/z")
            refused(c.open, f"/box/in/{k}", "r+")
            refused(c.open, f"/box/in/{k}", "a")
            refused(c.utime, f"/box/in/{k}", (1, 1))
        refused(c.listdir, "/box/in")
        refused(c.listdir, "/box/in/deep")
        refused(c.rmdir, "/box/in/deep")
        f = c.open(base + "/w", "w+")
        f.close()
    same(s.get("box", "in/a"), b"in/a")


@test
def keys_that_read_and_keys_that_write(s):
    fill(s)
    c = s.sftp(*s.new_key([{"bucket": "box", "level": "read"}]))
    same((get(c, "/box/in/a"), sorted(c.listdir("/box"))), (b"in/a", ["in", "inner", "out", "top"]))
    refused(c.stat, "/box/none", code="missing")
    for f, a in ((c.remove, ["/box/top"]), (c.open, ["/box/top", "w"]), (c.open, ["/box/n", "w"]), (c.open, ["/box/top", "r+"]), (c.mkdir, ["/box/n"]), (c.rename, ["/box/top", "/box/n"]), (c.utime, ["/box/top", (1, 1)]), (c.truncate, ["/box/top", 1])):
        refused(f, *a)
    c = s.sftp(*s.new_key([{"bucket": "box", "level": "write"}, {"bucket": "other", "level": "read"}]))
    refused(c.rename, "/box/top", "/other/top")
    refused(c.rename, "/other/secret", "/box/secret")
    refused(c.rmdir, "/box")
    refused(c.mkdir, "/third")
    c.rename("/box/top", "/box/bottom")
    # what a policy denies is denied here too
    s.db.admin.command({"manageS3Access": "setPolicy", "name": "no-secrets", "policy": '{"Statement":[{"Effect":"Allow","Action":"s3:*","Resource":"*"},{"Effect":"Deny","Action":"s3:*","Resource":"arn:aws:s3:::box/out/*"},'
                               '{"Effect":"Deny","Action":"s3:DeleteObject","Resource":"*"},{"Effect":"Deny","Action":"s3:GetObject","Resource":"arn:aws:s3:::box/in/*","Condition":{"Bool":{"aws:SecureTransport":"true"}}}]}'})
    c = s.sftp(*s.new_key([{"bucket": "box", "level": "write"}], policies=["no-secrets"]))
    refused(c.open, "/box/out/d")
    refused(c.open, "/box/out/n", "w")
    refused(c.remove, "/box/bottom")
    refused(c.rename, "/box/bottom", "/box/x")
    refused(c.open, "/box/in/a")
    put(c, "/box/in/w", b"1")


@test
def users_of_the_database(s):
    fill(s)
    c = s.sftp(*s.user("reader", [{"role": "read", "db": "kalkidb_files"}]))
    same((c.listdir("/"), get(c, "/box/top")), (["box", "other"], b"top"))
    refused(c.open, "/box/n", "w")
    refused(c.remove, "/box/top")
    w = s.sftp(*s.user("writer", [{"role": "readWrite", "db": "kalkidb_files"}]))
    put(w, "/box/n", b"1")
    w.mkdir("/third")
    n = s.sftp(*s.user("nobody", [{"role": "readWrite", "db": "shop"}]))
    same(n.listdir("/"), [])
    refused(n.stat, "/box")
    refused(n.open, "/box/top")
    same(s.sftp("root@admin", "root").listdir("/box/in/deep"), ["b"])
    # less rights hold at once, also for what is open
    f = w.open("/box/late", "wb")
    f.write(b"1")
    r = w.open("/box/top")
    s.db.admin.command("revokeRolesFromUser", "writer", roles=[{"role": "readWrite", "db": "kalkidb_files"}])
    refused(w.stat, "/box/top")
    time.sleep(1.1)
    refused(r.read, code="failure")
    closes_with_error(f)
    same(s.s3.list_objects_v2(Bucket="box", Prefix="late")["KeyCount"], 0)
    # another password ends the session, and so does the end of the user
    s.db.admin.command("updateUser", "reader", pwd="other")
    shut_out(c)
    s.db.admin.command("dropUser", "nobody")
    shut_out(n)


@test
def keys_that_end(s):
    fill(s)
    change = lambda id, what="update", **more: s.db.admin.command("manageS3Keys", what, id=id, **more)
    access = [{"bucket": "box", "level": "write"}]
    import datetime
    for end in (lambda id: change(id, label="t", access=access, stopped=True), lambda id: change(id, "delete"), lambda id: change(id, "renew"), lambda id: change(id, label="t", access=access, **{"from": ["10.1.2.3"]}),
                lambda id: (change(id, label="t", access=access, expires=datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(seconds=1)), time.sleep(1.1))):
        id, secret = s.new_key(access)
        idle, busy = s.sftp(id, secret), s.sftp(id, secret)
        f = busy.open("/box/busy", "wb")
        f.write(b"1" * 100_000)
        end(id)
        try:
            for _ in range(40):
                f.write(b"2" * 100_000)
                time.sleep(.05)
            f.close()
        except (OSError, EOFError, paramiko.SSHException):
            pass
        shut_out(busy)
        shut_out(idle)
        same(s.s3.list_objects_v2(Bucket="box", Prefix="busy")["KeyCount"], 0)
        try:
            s.sftp(id, secret)
            raise AssertionError("it may still come in")
        except paramiko.AuthenticationException:
            pass
    assert "sftp: closed a session of" in open(s.log.name).read()


@test
def locked_files(s):
    """What nobody may change or delete yet stays as it is, whatever comes over SFTP."""
    s.s3.create_bucket(Bucket="locked", ObjectLockEnabledForBucket=True)
    s.s3.put_object(Bucket="locked", Key="held", Body=b"kept", ObjectLockLegalHoldStatus="ON")
    s.s3.put_object_lock_configuration(Bucket="locked", ObjectLockConfiguration={"ObjectLockEnabled": "Enabled", "Rule": {"DefaultRetention": {"Mode": "COMPLIANCE", "Days": 1}}})
    c = s.sftp()
    with c.open("/locked/d/usual", "wb") as f:   # (it is locked as the bucket says, however it comes)
        f.write(b"kept")
        f.utime((1, 1_000_000_000))
    h = s.s3.head_object(Bucket="locked", Key="d/usual")
    same((h["ObjectLockMode"], h["Metadata"]), ("COMPLIANCE", {"mtime": "1000000000"}))
    all = {k: s.s3.head_object(Bucket="locked", Key=k)["VersionId"] for k in ("held", "d/usual")}
    for k in all:
        refused(c.utime, f"/locked/{k}", (5, 5))
    # as over S3, another version may hide it, and the locked one is still there
    put(c, "/locked/held", b"new")
    c.remove("/locked/held")
    c.rename("/locked/d", "/locked/e")
    c.posix_rename("/locked/e/usual", "/locked/f")
    c.truncate("/locked/f", 1)
    c.remove("/locked/f")
    same(c.listdir("/locked"), [])
    refused(c.rmdir, "/locked", code="failure")
    for k, v in all.items():
        same(s.s3.get_object(Bucket="locked", Key=k, VersionId=v)["Body"].read(), b"kept")


@test
def temporary_keys(s):
    """They need a session token, for which SFTP has no place, so they are no way in, with or without it."""
    s.sftp().mkdir("/box")
    import boto3
    k = boto3.client("sts", endpoint_url=f"http://127.0.0.1:{s.s3_port}", aws_access_key_id=s.key, aws_secret_access_key=s.secret, region_name="us-east-1").assume_role(RoleArn="arn:aws:iam::000000000000:role/any", RoleSessionName="test")["Credentials"]
    for pwd in (k["SecretAccessKey"], k["SessionToken"], k["SecretAccessKey"] + k["SessionToken"]):
        try:
            s.sftp(k["AccessKeyId"], pwd)
        except paramiko.AuthenticationException:
            continue
        raise AssertionError("let in")


# ---- the door itself ----

@test
def guessing_is_slow(s):
    s.sftp().mkdir("/box")
    if shutil.which("sftp"):
        r = run(["sftp", *ssh(s), "-o", "NumberOfPasswordPrompts=20", "-b", "-", f"{s.key}@127.0.0.1"], s, password="wrong", input="ls\n", ok=False)
        assert r.returncode and r.stderr.count("please try again") == 3 and "Too many" in r.stderr, r.stderr
    else:
        [guess(s, s.key) for _ in range(4)]
    # those for the key count apart, as it has signed in from here. Of the others ten are free, whatever name they are for
    [guess(s, u) for u in ("root", "nobody") * 5]
    # now each one that is looked at makes the next wait longer, which is refused without a look when it comes too early
    took = [guess(s, u) for u in ("nobody", "root", "nobody", "root")]
    assert took[1] > .6 and took[3] > 1.5, took  # (1 and 2 seconds since the one before)
    # and whoever has signed in from here before doesn't notice
    begun = time.monotonic()
    same(s.sftp().listdir("/"), ["box"])
    assert time.monotonic() - begun < 1


def guess(s, user):
    begun = time.monotonic()
    try:
        s.sftp(user, "wrong")
        raise AssertionError("a guess was right")
    except paramiko.AuthenticationException:
        return time.monotonic() - begun


@test
def nothing_but_files(s):
    t = s.line()
    ch = t.open_session()
    ch.exec_command("cat /etc/passwd")
    same((ch.recv(100), ch.recv_exit_status()), (b"", 1))
    ch = t.open_session()
    ch.invoke_shell()
    same((ch.recv(100), ch.recv_exit_status()), (b"", 1))
    for sub in ("shell", "netconf"):
        try:
            t.open_session().invoke_subsystem(sub)
            raise AssertionError(sub)
        except paramiko.SSHException:
            pass
    for kind in ("direct-tcpip", "forwarded-tcpip"):
        try:
            t.open_channel(kind, ("127.0.0.1", s.port), ("127.0.0.1", 1))
            raise AssertionError(kind)
        except paramiko.SSHException:
            pass
    try:
        t.request_port_forward("127.0.0.1", 0)
        raise AssertionError("it listens for others")
    except paramiko.SSHException:
        pass
    # no other way to sign in
    for f in (lambda t: t.auth_none("root"), lambda t: t.auth_publickey("root", paramiko.Ed25519Key(file_obj=io.StringIO(new_key())))):
        t = paramiko.Transport(("127.0.0.1", s.at))
        s.open.append(t)
        t.start_client(timeout=20)
        try:
            f(t)
            raise AssertionError("let in")
        except paramiko.BadAuthenticationType as e:
            same(e.allowed_types, ["password"])
    try:
        t.open_session(timeout=2)
        raise AssertionError("a session without a sign-in")
    except (paramiko.SSHException, EOFError):
        pass


def new_key():
    with tempfile.TemporaryDirectory() as d:
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", d + "/k"], check=True)
        return open(d + "/k").read()


@test
def the_servers_own_key(s):
    f = os.path.join(s.dir, "sftp_host_key")
    same(os.stat(f).st_mode & 0o777, 0o600)
    first = s.line().get_remote_server_key().get_fingerprint()
    s.stop()
    s.start()
    same(s.line().get_remote_server_key().get_fingerprint(), first)
    s.stop()
    open(f, "w").write(new_key())
    s.start()
    assert s.line().get_remote_server_key().get_fingerprint() != first
    for options in (["--sftp", "0"], ["--sftp", "0", "--noAuth"]):
        r = subprocess.run([EXE, "--dbpath", tempfile.mkdtemp(), "--port", str(free_port()), *options], capture_output=True, text=True, timeout=20)
        assert r.returncode == 1 and "--sftp needs --auth" in r.stderr, r


@test
def broken_messages(s):
    """Whatever comes, the server goes on, and others notice nothing."""
    n = random.Random(int(os.environ.get("SEED", "1")))
    good = s.sftp()
    good.mkdir("/box")
    put(good, "/box/f", b"kept")
    limited = s.new_key([{"bucket": "box", "folder": "in/", "level": "write"}])
    text = lambda b: struct.pack(">I", len(b)) + b
    hello = struct.pack(">IBI", 5, 1, 3)
    names = [b"/box/f", b"/box/in/x", b"/", b"", b"/box/in/../f", b"\xff\xfe", b"/box/\0", b"/" + b"a" * 5000, b"/box/" + b"../" * 1000 + b"f", b"/box/in/" + b"d/" * 400]
    for i in range(150):
        ch = s.line(*limited).open_session() if i % 25 == 0 else t.open_session()
        t = ch.get_transport()
        ch.settimeout(20)
        ch.invoke_subsystem("sftp")
        out = hello if i % 10 else n.randbytes(20)
        for id in range(n.randrange(1, 60)):
            kind = n.choice([*range(0, 23), 200, 255])
            body = n.choice([
                lambda: text(n.choice(names)) + struct.pack(">II", n.getrandbits(6), n.choice([0, 1, 4, 8, 15, 1 << 31, 0xffffffff])) + n.randbytes(n.randrange(30)),
                lambda: text(struct.pack(">I", n.randrange(4))) + struct.pack(">QI", n.choice([0, 5, 1 << 63, (1 << 64) - 1]), n.choice([0, 5, 1 << 31, 0xffffffff])) + b"x" * 5,
                lambda: text(n.choice(names)) + text(n.choice(names)),
                lambda: text(n.choice([b"posix-rename@openssh.com", b"limits@openssh.com", b"copy-data", b"hardlink@openssh.com"])) + text(n.choice(names)) + text(n.choice(names)),
                lambda: n.randbytes(n.randrange(60)),
            ])()
            m = struct.pack(">BI", kind, id) + body
            out += struct.pack(">I", len(m) if n.random() < .97 else n.choice([0, 3, 1 << 20, 0xffffffff])) + m
        try:
            ch.sendall(out)
            ch.shutdown_write()
            while ch.recv(65536):
                pass
        except (OSError, EOFError):
            pass
        ch.close()
    # and SSH itself
    for i in range(60):
        k = socket.create_connection(("127.0.0.1", s.at), 10)
        k.settimeout(.05)
        try:
            k.sendall(n.choice([b"", b"SSH-2.0-x\r\n", b"GET / HTTP/1.1\r\n\r\n", b"SSH-1.0-x\r\n"]) + n.randbytes(n.randrange(3000)))
            k.recv(10000)
        except OSError:
            pass
        k.close()
    same((get(good, "/box/f"), [k for k in s.keys("box") if not k.startswith("in/")]), (b"kept", ["f"]))
    assert s.process.poll() is None and "panicked" not in open(s.log.name).read()


@test
def crowds(s):
    s.sftp().mkdir("/box")
    # strangers who say nothing, and more of them than there is room for: whoever has signed in goes on
    known = s.sftp()
    quiet = [socket.create_connection(("127.0.0.1", s.at)) for _ in range(200)]
    time.sleep(.5)
    put(known, "/box/a", b"1")
    alive = 0
    for q in quiet:
        q.settimeout(1)
        try:
            alive += q.recv(10) != b""
        except OSError:
            pass
        q.close()
    assert alive == 32, f"{alive} connections of strangers"
    time.sleep(.5)
    # sixteen at once, each with its own files
    data = [os.urandom(400_000) for _ in range(16)]

    def one(i):
        c = s.sftp()
        for j in range(4):
            put(c, f"/box/{i}/{j}", data[i])
            assert get(c, f"/box/{i}/{j}") == data[i]
        return len(c.listdir(f"/box/{i}"))
    with concurrent.futures.ThreadPoolExecutor(16) as pool:
        same(list(pool.map(one, range(16))), [4] * 16)
    # so many files can be open, and no more
    c = s.sftp()
    all = [c.open(f"/box/o{i}", "wb") for i in range(64)]
    refused(c.open, "/box/more", "wb", code="failure")
    [f.close() for f in all]
    same(s.s3.list_objects_v2(Bucket="box", Prefix="o")["KeyCount"], 64)


@test
def counted_like_others(s):
    s.sftp().mkdir("/box")
    label = s.db.admin.command("manageS3Keys", "create", label="by sftp", access=[{"bucket": None, "level": "manage"}])
    c = s.sftp(label["id"], label["secret"])
    before = s.db.admin.command("filesStatus")["traffic"]
    put(c, "/box/a", b"x" * 1000)
    get(c, "/box/a")
    c.listdir("/box")
    c.remove("/box/a")
    st = s.db.admin.command("filesStatus")
    same({k: st["traffic"][k] - before[k] for k in ("reads", "writes", "lists", "deletes", "bytesIn", "bytesOut", "failed", "running")}, {"reads": 1, "writes": 1, "lists": 1, "deletes": 1, "bytesIn": 1000, "bytesOut": 1000, "failed": 0, "running": 0})
    same([(r["key"], r["what"], r["file"]) for r in st["recent"][:4]][::-1], [("by sftp", "put", "a"), ("by sftp", "get", "a"), ("by sftp", "list", ""), ("by sftp", "delete", "a")])
    k = [k for k in s.db.admin.command("manageS3Keys", "list")["keys"] if k["id"] == label["id"]][0]
    assert k["calls"] >= 4 and "last" in k


# ---- programs ----

def ssh(s):
    """Options for the programs of OpenSSH."""
    return ["-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null", "-o", "LogLevel=ERROR", "-o", "BatchMode=no", "-P", s.at]


def run(args, s, password=None, input=None, ok=True):
    """A program of OpenSSH's asks a script for the password. lftp wants to be asked itself."""
    d = tempfile.mkdtemp()
    with open(os.open(d + "/ask", os.O_WRONLY | os.O_CREAT, 0o700), "w") as f:
        f.write(f"#!/bin/sh\necho '{password or s.secret}'\n")
    asks = {} if args[0] == "lftp" else {"SSH_ASKPASS": d + "/ask", "SSH_ASKPASS_REQUIRE": "force", "DISPLAY": ":0"}
    r = subprocess.run([str(a) for a in args], input=input, capture_output=True, text=True, timeout=60, env={**os.environ, "HOME": d, **asks})
    shutil.rmtree(d)
    assert not ok or r.returncode == 0, (args, r.stdout[-2000:], r.stderr[-2000:])
    return r


def tree(root):
    """Files and what is in them."""
    o = {}
    for at, _, files in os.walk(root):
        for f in files:
            p = os.path.join(at, f)
            o[os.path.relpath(p, root)] = hashlib.md5(open(p, "rb").read()).hexdigest()
    return o


@test
def programs(s):
    there = {p for p in ("sftp", "scp", "psftp", "lftp", "rclone", "sshfs") if shutil.which(p)}
    s.sftp().mkdir("/box")
    d = tempfile.mkdtemp()
    src = d + "/src"
    os.makedirs(src + "/sub/deep er")
    n = random.Random(5)
    for name, size in (("a.txt", 10), ("empty", 0), ("sub/ü ö.jpg", 100_000), ("sub/deep er/big", 40_000_000), ("sub/'quote\"", 5)):
        open(f"{src}/{name}", "wb").write(n.randbytes(size))
        os.utime(f"{src}/{name}", (1_500_000_000, 1_500_000_000))
    want = tree(src)
    o = ssh(s)
    at = f"{s.key}@127.0.0.1"
    back = lambda: tree(d + "/back")
    clean = lambda: shutil.rmtree(d + "/back", ignore_errors=True)
    if "sftp" in there:
        r = run(["sftp", *o, "-b", "-", at], s, input=f"mkdir /box/sftp\nput -Rp {src} /box/sftp/\nls -la /box/sftp/src\nget -Rp /box/sftp/src {d}/back\nrename /box/sftp/src/a.txt /box/sftp/src/b.txt\nrm /box/sftp/src/b.txt\n")
        assert r.stderr == "" or "post-quantum" not in r.stderr, r.stderr
        same(back(), want)
        same(int(os.stat(d + "/back/a.txt").st_mtime), 1_500_000_000)
        clean()
        # goes on with a part that is there
        s.s3.put_object(Bucket="box", Key="part", Body=open(src + "/sub/deep er/big", "rb").read()[:10_000_000])
        run(["sftp", *o, "-b", "-", at], s, input=f"reput '{src}/sub/deep er/big' /box/part\n")
        same(hashlib.md5(s.get("box", "part")).hexdigest(), want["sub/deep er/big"])
        assert "Permission denied" in run(["sftp", *o, "-b", "-", at], s, password="wrong", input="ls\n", ok=False).stderr
    if "scp" in there:
        run(["scp", *o, "-rp", src, f"{at}:/box/scp"], s)
        run(["scp", *o, "-rp", src, f"{at}:/box/scp"], s)   # (once more, over what is there: into it, as cp does)
        assert {"scp/src/" + k for k in want} <= set(s.keys("box"))
        run(["scp", *o, "-r", f"{at}:/box/scp/src", d + "/back"], s)
        same(back(), want)
        clean()
    if "psftp" in there:
        r = run(["psftp", "-P", s.at, "-l", s.key, "-pw", s.secret, "-batch", "-hostkey", fingerprint(s), "-b", script(d, f"mkdir /box/putty\nput -r {src} /box/putty/src\nget -r /box/putty/src {d}/back\nquit\n"), "127.0.0.1"], s)
        same(back(), want)
        clean()
    if "lftp" in there:
        url = f"set sftp:connect-program 'ssh -a -x -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null'; set net:max-retries 2; open -u {s.key},{s.secret} sftp://127.0.0.1:{s.at};"
        run(["lftp", "-c", f"{url} mirror -R -P 4 {src} /box/lftp; mirror -P 4 /box/lftp {d}/back; mirror -R {src} /box/lftp; rm -r /box/lftp/sub; ls /box/lftp"], s)
        same(back(), want)
        same([k for k in s.keys("box") if k.startswith("lftp/sub/")], [])
        clean()
    if "rclone" in there:
        secret = subprocess.run(["rclone", "obscure", s.secret], capture_output=True, text=True, check=True).stdout.strip()
        r = lambda *a: run(["rclone", "--config", "/dev/null", *a, "--sftp-host", "127.0.0.1", "--sftp-port", s.at, "--sftp-user", s.key, "--sftp-pass", secret, "--retries", "1", "--low-level-retries", "2"], s)
        r("sync", src, ":sftp:/box/rclone")
        r("copy", ":sftp:/box/rclone", d + "/back")
        same(back(), want)
        assert "0 differences" in r("check", "--download", src, ":sftp:/box/rclone").stderr
        assert "There was nothing to transfer" in r("sync", "-v", src, ":sftp:/box/rclone").stderr
        r("moveto", ":sftp:/box/rclone/sub", ":sftp:/box/rclone/moved")
        r("purge", ":sftp:/box/rclone")
        same([k for k in s.keys("box") if k.startswith("rclone")], [])
        clean()
    if "sshfs" in there and os.path.exists("/dev/fuse") and os.geteuid() == 0:
        m = d + "/mount"
        os.mkdir(m)
        r = subprocess.run(["sshfs", *[str(a) for a in o[:-2]], "-p", str(s.at), "-o", "password_stdin", f"{at}:/box", m], input=s.secret, text=True, capture_output=True, timeout=30)
        if r.returncode == 0:
            try:
                shutil.copytree(src, m + "/mounted")
                same(tree(m + "/mounted"), want)
                with open(m + "/mounted/a.txt", "a") as f:
                    f.write("more")
                for _ in range(50):   # (sshfs doesn't wait for the end of a file)
                    if len(s.get("box", "mounted/a.txt")) > 10:
                        break
                    time.sleep(.1)
                same(s.get("box", "mounted/a.txt"), open(src + "/a.txt", "rb").read() + b"more")
                os.rename(m + "/mounted/a.txt", m + "/mounted/empty")
                shutil.rmtree(m + "/mounted")
                same([k for k in s.keys("box") if k.startswith("mounted")], [])
            finally:
                subprocess.run(["fusermount3", "-u", m], check=False)
        else:
            there.discard("sshfs")
    shutil.rmtree(d, ignore_errors=True)
    return "with " + ", ".join(sorted(there))


def script(d, text):
    with open(d + "/script", "w") as f:
        f.write(text)
    return d + "/script"


def fingerprint(s):
    k = s.line().get_remote_server_key()
    import base64
    return "SHA256:" + base64.b64encode(hashlib.sha256(k.asbytes()).digest()).decode().rstrip("=")


def main():
    said = []
    tests = [f for f in DONE if not ONLY or any(o in f.__name__ for o in ONLY)]

    def one(f):
        with Lab(inside=True) as s:
            r = f(s)
            assert s.process.poll() is None, "the server ended"
            return r
    failed = 0
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        for f, r in [(f, pool.submit(one, f)) for f in tests]:
            try:
                r = r.result()
                said += [r] if r else []
                print(f"{f.__name__}: ok", flush=True)
            except Exception:
                import traceback
                failed += 1
                print(f"{f.__name__}: FAILED\n{traceback.format_exc()}", flush=True)
    print(f"{len(tests) - failed} of {len(tests)} tests passed; {'; '.join(said)}")
    sys.exit(failed > 0)


if __name__ == "__main__":
    main()

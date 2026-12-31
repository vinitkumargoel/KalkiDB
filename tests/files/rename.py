"""Files get other names: with conditions, over files that are there, while others read, delete and upload, through kills, and in a replica set.
At any moment a file is whole under one of its names. Run: python3 tests/files/rename.py [seconds] [seed]"""
import datetime, os, random, shutil, sys, tempfile, threading, time
from urllib.parse import quote
import pymongo
from botocore.exceptions import BotoCoreError, ClientError
from lab import LONG, code_of, keys_of, refused, sha, until
from server import MEMBERS, Server

SECONDS = float(sys.argv[1]) if len(sys.argv) > 1 else 600 if LONG else 20
SEED = int(sys.argv[2]) if len(sys.argv) > 2 else random.randrange(10**6)
BOX = {"Bucket": "box"}
HURRY = {"KALKIDB_FILES_HURRY": "1"}   # a debug build looks for leftovers every two seconds
print("seed", SEED, flush=True)


def rename(s3, old, new, **more):
    return s3.rename_object(**BOX, Key=new, RenameSource="/box/" + quote(old), **more)


def body(s3, key):
    return s3.get_object(**BOX, Key=key)["Body"].read()


def in_parts(s3, key, fill):
    up = {**BOX, "Key": key, "UploadId": s3.create_multipart_upload(**BOX, Key=key)["UploadId"]}
    parts = [{"PartNumber": n, "ETag": s3.upload_part(**up, PartNumber=n, Body=b)["ETag"]} for n, b in [(1, fill * (5 << 20)), (2, fill * 9)]]
    return lambda: s3.complete_multipart_upload(**up, MultipartUpload={"Parts": parts})


def plain(s):
    s3 = s.s3
    s3.put_object(**BOX, Key="a", Body=b"one", ContentType="text/x", CacheControl="no-store", Metadata={"by": "me"})
    was = s3.head_object(**BOX, Key="a")
    rename(s3, "a", "b/ü &+%41.txt")
    now = s3.head_object(**BOX, Key="b/ü &+%41.txt")
    same = lambda r: [r[k] for k in ("ETag", "ContentType", "CacheControl", "Metadata", "LastModified", "ContentLength")]
    assert same(was) == same(now) and body(s3, "b/ü &+%41.txt") == b"one" and keys_of(s3, "box") == ["b/ü &+%41.txt"]
    refused(lambda: s3.head_object(**BOX, Key="a"), "404")
    refused(lambda: rename(s3, "a", "c"), "NoSuchKey")
    refused(lambda: rename(s3, "b/ü &+%41.txt", "b/ü &+%41.txt"), "InvalidArgument")
    refused(lambda: s3.rename_object(**BOX, Key="c", RenameSource="/other/a"), "NoSuchKey")
    # (with the bucket before it, or the key alone, as S3's own examples have it)
    for i, source in enumerate(("from", "/from", "box/from", "/box/from")):
        s3.put_object(**BOX, Key="from", Body=b"%d" % i)
        s3.rename_object(**BOX, Key="to", RenameSource=source)
        assert body(s3, "to") == b"%d" % i, source
    s3.delete_object(**BOX, Key="to")
    s3.put_object(**BOX, Key="old", Body=b"old" * 100_000)
    rename(s3, "b/ü &+%41.txt", "old")
    assert body(s3, "old") == b"one" and keys_of(s3, "box") == ["old"]
    s3.put_object(**BOX, Key="empty", Body=b"")
    rename(s3, "old", "empty")
    rename(s3, "empty", "old")
    # conditions, of both
    s3.put_object(**BOX, Key="new", Body=b"two")
    old, new = s3.head_object(**BOX, Key="old"), s3.head_object(**BOX, Key="new")
    hour = datetime.timedelta(hours=1)
    for p in [{"DestinationIfNoneMatch": "*"}, {"DestinationIfMatch": old["ETag"]}, {"DestinationIfNoneMatch": new["ETag"]}, {"DestinationIfUnmodifiedSince": new["LastModified"] - hour}, {"DestinationIfModifiedSince": new["LastModified"]},
              {"SourceIfMatch": new["ETag"]}, {"SourceIfNoneMatch": old["ETag"]}, {"SourceIfUnmodifiedSince": old["LastModified"] - hour}, {"SourceIfModifiedSince": old["LastModified"]}]:
        refused(lambda: rename(s3, "old", "new", **p), "PreconditionFailed")
    refused(lambda: rename(s3, "old", "third", DestinationIfMatch="*"), "PreconditionFailed")
    assert (body(s3, "old"), body(s3, "new")) == (b"one", b"two")
    token = {"ClientToken": "once"}
    rename(s3, "old", "new", DestinationIfMatch=new["ETag"], SourceIfMatch=old["ETag"], **token)
    assert body(s3, "new") == b"one"
    # whoever didn't get the answer asks again
    s3.put_object(**BOX, Key="old", Body=b"three")
    rename(s3, "old", "new", DestinationIfMatch=new["ETag"], SourceIfMatch=old["ETag"], **token)
    assert (body(s3, "old"), body(s3, "new")) == (b"three", b"one"), "done twice"
    refused(lambda: rename(s3, "old", "third", **token), "IdempotentParameterMismatch")
    reader = s.client(*s.new_key([{"bucket": "box", "level": "read"}]))
    refused(lambda: rename(reader, "old", "new"), "AccessDenied")
    s3.delete_objects(**BOX, Delete={"Objects": [{"Key": k} for k in keys_of(s3, "box")]})
    print("ok  names, conditions of both files, and the same request twice")


def after_parts(s):
    """An upload that a crash has left behind after its file was there: its parts name the same content. (Only the server may write that.)"""
    s3, db = s.s3, s.inside.kalkidb_files
    done = in_parts(s3, "x", b"x")
    left = list(db.uploads.find()), list(db.parts.find())
    done()
    db.uploads.insert_many(left[0])
    db.parts.insert_many(left[1])
    rename(s3, "x", "y")
    assert not db.uploads.count_documents({}) and not db.parts.count_documents({})
    assert body(s3, "y") == b"x" * ((5 << 20) + 9)
    # and one that is ended at the same moment
    for n in range(20):
        done, ready = in_parts(s3, "x", b"z"), threading.Barrier(2)
        t = threading.Thread(target=lambda: (ready.wait(), done()))
        t.start()
        ready.wait()
        until(lambda: code_of(lambda: rename(s3, "x", "y")) is None, 20, "the end of the upload")
        t.join()
        assert body(s3, "y") == b"z" * ((5 << 20) + 9), n
    s3.delete_object(**BOX, Key="y")
    print("ok  files that came in parts, also while the upload ends")


class Crowd:
    """Some rename files among a few names, some store and delete there, some read. Each content says how long it is and what follows."""

    def __init__(self, s, R):
        self.s, self.R, self.stop, self.wrong, self.done = s, R, threading.Event(), [], 0
        self.names = [f"n{i}" for i in range(6)]

    def content(self, R):
        n = R.choice([1, 5_000, 70_000, 300_000])
        b = os.urandom(n)
        return sha(b).encode() + b

    def whole(self, b):
        return b == b"" or sha(b[64:]).encode() == b[:64]

    def one(self, seed, what):
        R, s3 = random.Random(seed), self.s.client()
        while not self.stop.is_set():
            a, b = R.sample(self.names, 2)
            try:
                if what == "rename":
                    got = code_of(lambda: rename(s3, a, b))
                    if got == "lost":
                        return
                    if got not in (None, "NoSuchKey", "OperationAborted"):
                        self.wrong.append(f"{a} to {b}: {got}")
                    self.done += got is None
                elif what == "read":
                    if not self.whole(body(s3, a)):
                        self.wrong.append(f"{a} is broken")
                elif R.random() < .7:
                    s3.put_object(**BOX, Key=a, Body=self.content(R))
                elif R.random() < .5:
                    s3.delete_object(**BOX, Key=a)
                else:
                    bad = s3.delete_objects(**BOX, Delete={"Objects": [{"Key": a}, {"Key": b}]}).get("Errors")
                    if bad:
                        self.wrong.append(bad)
            except ClientError as e:
                if e.response["Error"]["Code"] not in ("NoSuchKey",):
                    self.wrong.append(f"{what} {a}: {e}")
            except (BotoCoreError, OSError):
                return

    def run(self, seconds, kill):
        kinds = ["rename"] * 3 + ["change"] * 2 + ["read"]
        self.stop.clear()
        all = [threading.Thread(target=self.one, args=(self.R.random(), k)) for k in kinds]
        [t.start() for t in all]
        time.sleep(seconds)
        if kill:
            self.s.stop(kill=True)
        self.stop.set()
        [t.join() for t in all]
        assert not self.wrong, self.wrong[:5]


def look(s):
    """Every file is whole, and no content belongs to two."""
    s3, seen = s.s3, set()
    for k in keys_of(s3, "box"):
        b = body(s3, k)
        assert sha(b[64:]).encode() == b[:64], f"{k} is broken"
    for d in s.db.kalkidb_files.objects.find():
        for c in d["c"]:
            assert c["i"] not in seen, f"two files have one content: {d['k']}"
            seen.add(c["i"])


def crowd(s):
    R = random.Random(SEED)
    c, kills, end = Crowd(s, R), 0, time.monotonic() + SECONDS
    while time.monotonic() < end:
        c.run(R.uniform(.2, 1.5), True)
        s.start()
        look(s)
        kills += 1
    print(f"ok  {c.done} renames among writers and readers, with {kills} kills: every file whole, none twice")
    # what is over goes, and nothing else: the first passes come after the margin of 12 s
    c.run(3, False)
    want = lambda: sum(len(d["c"]) for d in s.db.kalkidb_files.objects.find())
    until(lambda: s.db.admin.command("serverStatus")["files"]["blobs"] == want(), 60, "leftovers to go")
    look(s)
    print("ok  nothing is left over, and nothing went that is needed")


def in_one_step(s):
    """Whoever looks finds a file under the new name at any moment, and its old or its new content."""
    s3, stop, wrong = s.s3, threading.Event(), []
    s3.put_object(**BOX, Key="to", Body=b"0")
    def reader():
        mine, last = s.client(), 0
        while not stop.is_set():
            try:
                n = int(body(mine, "to"))
                if n < last:
                    wrong.append(f"{n} after {last}")
                last = n
            except (ClientError, ValueError) as e:
                wrong.append(repr(e))
    all = [threading.Thread(target=reader) for _ in range(3)]
    [t.start() for t in all]
    for n in range(1, 400):
        s3.put_object(**BOX, Key="from", Body=str(n).encode())
        rename(s3, "from", "to")
    stop.set()
    [t.join() for t in all]
    assert not wrong, wrong[:5]
    print("ok  400 times over a file that others read: it was never away")


class Member(Server):
    """Its user comes with the set."""

    def bare(self):
        return pymongo.MongoClient("127.0.0.1", self.port, username="__system", password=MEMBERS, authSource="local", authMechanism="SCRAM-SHA-256", directConnection=True)


def in_a_set():
    d = tempfile.mkdtemp(prefix="kalkidb-rename-")
    with open(os.open(f"{d}/key", os.O_WRONLY | os.O_CREAT, 0o600), "w") as f:
        f.write(MEMBERS)
    every = []
    try:
        for i in range(3):
            os.mkdir(f"{d}/{i}")
            every.append(Member("--replSet", "rs", "--keyFile", f"{d}/key", dir=f"{d}/{i}", env=HURRY))
        every[0].bare().admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": i, "host": f"127.0.0.1:{m.port}", "priority": 2 if i == 0 else 1} for i, m in enumerate(every)]})
        first = every[0]
        until(lambda: first.bare().admin.command("hello")["isWritablePrimary"], 40, "a primary")
        first.bare().admin.command("createUser", "root", pwd="root", roles=["root"])
        first.s3.create_bucket(**BOX)
        in_one_step(first)
        c = Crowd(first, random.Random(SEED))
        c.run(6, False)
        cards = lambda m: sorted((x["k"], x["e"], x["at"], str(x["c"])) for x in m.bare().kalkidb_files.objects.find())
        until(lambda: all_same([cards(m) for m in every]), 30, "all members to have the same files")
        until(lambda: all("files" not in m.bare().admin.command("replSetGetStatus") for m in every), 30, "all members to have the content")
        for m in every:
            mine = m.client(first.key, first.secret)
            for k in keys_of(mine, "box"):
                b = body(mine, k)
                assert k == "to" or sha(b[64:]).encode() == b[:64], f"{k} is broken on a member"
        print(f"ok  a set of three: {c.done} renames, and the same on each member")
    finally:
        [m.stop(kill=True) for m in every]
        shutil.rmtree(d, ignore_errors=True)


def all_same(l):
    return all(x == l[0] for x in l)


with Server(env=HURRY, inside=True) as s:
    s.s3.create_bucket(**BOX)
    plain(s)
    after_parts(s)
    in_one_step(s)
    s.s3.delete_object(**BOX, Key="to")
    crowd(s)
in_a_set()
print("ok")

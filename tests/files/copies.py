"""Live copies of a bucket on another server: what is sent, settings in S3's own form, servers that are away or killed, large files that
break off, two servers that copy to each other, and another primary. Run: python3 tests/files/copies.py [part ...]
With MINIO=<its program> the part "minio" copies to MinIO too."""
import datetime, http.server, os, random, shutil, socket, subprocess, sys, tempfile, threading, time
import boto3, pymongo
from botocore.config import Config
from botocore.exceptions import BotoCoreError, ClientError
from pymongo.errors import OperationFailure, PyMongoError
import server
from lab import memory
from server import MEMBERS, Server, free_port

OPEN = ["--bucketCopiesTo", "127.0.0.1"]
TROUBLE = (BotoCoreError, ClientError, PyMongoError)


def until(what, f, most=40):
    end = time.time() + most
    while True:
        why = "no"
        try:
            if r := f():
                return r
        except TROUBLE as e:
            why = e
        assert time.time() < end, f"in vain: {what}: {why}"
        time.sleep(0.05)


def fails(f, code, word=""):
    try:
        f()
    except OperationFailure as e:
        assert e.code == code and word in str(e), e
        return
    except ClientError as e:
        assert e.response["Error"]["Code"] == code and word in str(e), e
        return
    raise AssertionError("it was not refused")


def manage(s, what, **more):
    return s.db.admin.command("manageBucketCopies", what, **more)


def copy_to(a, b, bucket, to, **more):
    return manage(a, "create", bucket=bucket, url=f"http://127.0.0.1:{b.s3_port}", to=to, accessKey=b.key, secretKey=b.secret, **more)


def state(s, bucket, i=0):
    return manage(s, "list", bucket=bucket)["copies"][i]


def idle(s, bucket):
    """Nothing waits, and nothing is being compared."""
    return all(c["waiting"] == 0 and "compared" not in c for c in manage(s, "list", bucket=bucket)["copies"])


def settled(s, bucket, most=60):
    try:
        until("all is copied", lambda: idle(s, bucket), most)
    except AssertionError as e:
        raise AssertionError(f"{e}: {manage(s, 'list', bucket=bucket)['copies']}, {list(s.db.kalkidb_files.copies.find().limit(5))}") from None


def files(s3, bucket):
    all = {}
    for page in s3.get_paginator("list_objects_v2").paginate(Bucket=bucket):
        all |= {o["Key"]: (o["ETag"], o["Size"]) for o in page.get("Contents", [])}
    return all


def about(s3, bucket, key):
    h = s3.head_object(Bucket=bucket, Key=key)
    tags = sorted((t["Key"], t["Value"]) for t in s3.get_object_tagging(Bucket=bucket, Key=key)["TagSet"])
    return [h.get(k) for k in ("ContentType", "CacheControl", "ContentDisposition", "ContentEncoding", "ContentLanguage", "Metadata", "ETag", "ContentLength")] + [tags]


def there(s3, bucket, key):
    try:
        return s3.get_object(Bucket=bucket, Key=key)["Body"].read()
    except ClientError as e:
        assert e.response["Error"]["Code"] in ("NoSuchKey", "404"), e


def in_parts(s3, bucket, key, parts, **more):
    id = s3.create_multipart_upload(Bucket=bucket, Key=key, **more)["UploadId"]
    done = [{"PartNumber": n, "ETag": s3.upload_part(Bucket=bucket, Key=key, UploadId=id, PartNumber=n, Body=p)["ETag"]} for n, p in enumerate(parts, 1)]
    s3.complete_multipart_upload(Bucket=bucket, Key=key, UploadId=id, MultipartUpload={"Parts": done})


ODD = ["a b/ü+&%.txt", "a//b", "x" * 1000, "<&>\"'", "\u65e5\u672c/\U0001f600", "~tilde*()!", "tab\there", "\x01\ufffe", ".", "a?b=c#d"]


def what_is_copied(a, b, far=None, bucket="far"):
    """All that a file has goes to the other side, which may be another program: `far` is a client of it."""
    far = far or b.s3
    settled(a, "near")
    more = dict(ContentType="text/x", CacheControl="no-store", ContentDisposition='attachment; filename="a  b.txt"', ContentEncoding="gzip", ContentLanguage="de", Metadata={"by": "me", "two": "a   b"}, Tagging="a=1&b%20c=x%2By")
    a.s3.put_object(Bucket="near", Key="all", Body=b"content", ChecksumAlgorithm="SHA256", **more)
    a.s3.put_object(Bucket="near", Key="empty", Body=b"")
    odd = [k for k in ODD if b or k not in ("a//b", ".", "\x01\ufffe", "x" * 1000)]   # (MinIO keeps files as files)
    for k in odd:
        a.s3.put_object(Bucket="near", Key=k, Body=k.encode())
    parts = [os.urandom(5 << 20), os.urandom(6 << 20), b"end"]
    in_parts(a.s3, "near", "large", parts, Metadata={"in": "parts"}, Tagging="x=y")
    settled(a, "near")
    s = state(a, "near")
    assert s["refused"] == 0 and "failing" not in s, s
    for k in ["all", "empty", "large", *odd]:
        assert there(far, bucket, k) == there(a.s3, "near", k) and there(far, bucket, k) is not None, k
        assert about(a.s3, "near", k) == about(far, bucket, k), (about(a.s3, "near", k), about(far, bucket, k))
        assert a.s3.head_object(Bucket="near", Key=k)["ReplicationStatus"] == "COMPLETED"
    # new tags, and new headers of small and of large files
    big = os.urandom(3 << 20)
    a.s3.put_object(Bucket="near", Key="big", Body=big, ContentType="a/b")
    settled(a, "near")
    a.s3.put_object_tagging(Bucket="near", Key="big", Tagging={"TagSet": [{"Key": "new", "Value": "1 2"}]})
    a.s3.delete_object_tagging(Bucket="near", Key="all")
    settled(a, "near")
    a.s3.copy_object(Bucket="near", Key="big", CopySource="near/big", MetadataDirective="REPLACE", ContentType="c/d", Metadata={"x": "1"})
    a.s3.copy_object(Bucket="near", Key="empty", CopySource="near/empty", MetadataDirective="REPLACE", ContentType="e/f")
    settled(a, "near")
    for k in ("big", "all", "empty"):
        assert about(a.s3, "near", k) == about(far, bucket, k), (about(a.s3, "near", k), about(far, bucket, k))
    assert there(far, bucket, "big") == big
    # replaced, copied and deleted: deletes stay here until that is wanted
    a.s3.put_object(Bucket="near", Key="all", Body=b"new")
    a.s3.copy_object(Bucket="near", Key="twin", CopySource="near/large")
    a.s3.delete_object(Bucket="near", Key="empty")
    settled(a, "near")
    assert there(far, bucket, "all") == b"new" and there(far, bucket, "twin") == b"".join(parts) and there(far, bucket, "empty") == b""
    manage(a, "update", bucket="near", id=s["id"], deletes=True)
    a.s3.delete_objects(Bucket="near", Delete={"Objects": [{"Key": "all"}, {"Key": "big"}, {"Key": "none"}]})
    a.s3.delete_object(Bucket="near", Key="large")
    settled(a, "near")
    assert not {"all", "big", "large"} & set(files(far, bucket)) and "empty" in files(far, bucket)
    # the other side has it right already, so nothing is sent
    sent = state(a, "near")["sent"]
    manage(a, "compare", bucket="near", id=s["id"])
    settled(a, "near")
    # (a comparison begins with new counts only if the server does)
    assert state(a, "near")["sent"] == sent, (sent, state(a, "near"))


def sending():
    with Server(*OPEN) as a, Server() as b:
        a.s3.create_bucket(Bucket="near")
        b.s3.create_bucket(Bucket="far")
        copy_to(a, b, "near", "far")
        what_is_copied(a, b)
        # a file that gets another name is a new one and a deleted one
        a.s3.put_object(Bucket="near", Key="old name", Body=b"1")
        settled(a, "near")
        a.s3.rename_object(Bucket="near", Key="new name", RenameSource="near/old%20name") if hasattr(a.s3, "rename_object") else None
        settled(a, "near")
        assert files(a.s3, "near").keys() <= files(b.s3, "far").keys() and there(b.s3, "far", "old name") == there(a.s3, "near", "old name")


def locked():
    """Lock dates and legal holds go along, and a lock there never becomes shorter."""
    from datetime import datetime, timedelta, timezone
    now = datetime.now(timezone.utc).replace(microsecond=0)
    day = lambda n: now + timedelta(days=n)
    with Server(*OPEN) as a, Server() as b:
        a.s3.create_bucket(Bucket="near", ObjectLockEnabledForBucket=True)
        b.s3.create_bucket(Bucket="far", ObjectLockEnabledForBucket=True)
        b.s3.create_bucket(Bucket="unlocked")
        key, secret = b.new_key([{"bucket": "far", "level": "manage"}])
        id = manage(a, "create", bucket="near", url=f"http://127.0.0.1:{b.s3_port}", to="far", accessKey=key, secretKey=secret, deletes=True)["id"]

        def same(k):
            settled(a, "near")
            x, y = a.s3.head_object(Bucket="near", Key=k), b.s3.head_object(Bucket="far", Key=k)
            its = lambda h: [h.get(n) for n in ("ObjectLockMode", "ObjectLockRetainUntilDate", "ObjectLockLegalHoldStatus")]
            assert its(x) == its(y), (k, its(x), its(y))
            return its(y)
        until = lambda n, mode="GOVERNANCE": {"ObjectLockMode": mode, "ObjectLockRetainUntilDate": day(n)}
        a.s3.put_object(Bucket="near", Key="small", Body=b"1", **until(5))
        a.s3.put_object(Bucket="near", Key="held", Body=b"1", ObjectLockLegalHoldStatus="ON")
        in_parts(a.s3, "near", "large", [os.urandom(5 << 20), b"x"], **until(9, "COMPLIANCE"))
        assert same("small") == ["GOVERNANCE", day(5), None] and same("held")[2] == "ON" and same("large")[:2] == ["COMPLIANCE", day(9)]
        # later: a lock, a longer one, a hold and its end. Nothing is sent again for that, so there is one version there
        a.s3.put_object(Bucket="near", Key="later", Body=b"1")
        assert same("later") == [None] * 3
        a.s3.put_object_retention(Bucket="near", Key="later", Retention={"Mode": "GOVERNANCE", "RetainUntilDate": day(2)})
        assert same("later")[1] == day(2)
        a.s3.put_object_retention(Bucket="near", Key="later", Retention={"Mode": "COMPLIANCE", "RetainUntilDate": day(3)})
        a.s3.put_object_legal_hold(Bucket="near", Key="later", LegalHold={"Status": "ON"})
        assert same("later") == ["COMPLIANCE", day(3), "ON"]
        a.s3.put_object_legal_hold(Bucket="near", Key="later", LegalHold={"Status": "OFF"})
        assert same("later")[2] is None
        assert len(b.s3.list_object_versions(Bucket="far", Prefix="later")["Versions"]) == 1
        # ended early here: it stays there
        a.s3.put_object_retention(Bucket="near", Key="small", Retention={}, BypassGovernanceRetention=True)
        settled(a, "near")
        assert b.s3.head_object(Bucket="far", Key="small")["ObjectLockRetainUntilDate"] == day(5) and state(a, "near")["refused"] == 0
        # what is deleted here gets a marker there, and the version stays
        a.s3.delete_object(Bucket="near", Key="large")
        settled(a, "near")
        assert there(b.s3, "far", "large") is None and len(b.s3.list_object_versions(Bucket="far", Prefix="large")["Versions"]) == 1
        # a bucket without locks takes no locked files, and it says so
        manage(a, "delete", bucket="near", id=id)
        copy_to(a, b, "near", "unlocked")
        s = globals()["until"]("the locked ones are refused", lambda: (s := state(a, "near"))["refused"] == 2 and s)
        assert {f["key"] for f in s["files"]} == {"held", "later"} and there(b.s3, "unlocked", "small") == b"1", s


def settings():
    with Server(*OPEN) as a, Server() as b, Server() as shut:
        a.s3.create_bucket(Bucket="near")
        b.s3.create_bucket(Bucket="far")
        b.s3.create_bucket(Bucket="far2")
        good = dict(bucket="near", url=f"http://127.0.0.1:{b.s3_port}", to="far", accessKey=b.key, secretKey=b.secret)
        new = lambda **more: manage(a, "create", **{**good, **more})
        for bad in [{"url": "x"}, {"url": "ftp://a"}, {"url": good["url"] + "/?a"}, {"to": "No"}, {"to": "missing"}, {"secretKey": "wrong"}, {"accessKey": "nobody"}, {"accessKey": "a/b"}, {"prefix": "x" * 1025}, {"wanted": 1}, {"deletes": 1}, {"on": True}, {"secretKey": ""},
                    {"url": f"http://127.0.0.1:{free_port()}"}, {"url": f"http://127.0.0.1:{b.port}"}]:
            fails(lambda: new(**bad), 2)
        fails(lambda: new(bucket="none"), 26)
        fails(lambda: manage(a, "make"), 2, "has to be one of")
        for private in ["http://10.0.0.1", "http://169.254.169.254", "http://[::1]", "http://192.168.1.1:9000"]:
            fails(lambda: new(url=private), 2, "--bucketCopiesTo")
        shut.s3.create_bucket(Bucket="near")
        fails(lambda: manage(shut, "create", **good), 2, "--bucketCopiesTo")
        r = new(prefix="in/", deletes=True)
        log = b"".join(open(os.path.join(d, f), "rb").read() for d, _, names in os.walk(a.dir) for f in names if "log" in d or f.endswith(".log"))
        assert b"starting: process" in log and b.secret.encode() not in log
        fails(new, 2, "already")
        # nobody sees the secret
        user = [u for u in a.db["$external"].command("usersInfo", 1)["users"] if u["user"] == f"s3.copy.{r['id']}"]
        assert len(user) == 1 and "secret" not in str(user), user
        everything = str([list(a.db.kalkidb_files[c].find()) for c in a.db.kalkidb_files.list_collection_names()]) + str(list(a.db.admin["system.users"].find())) + str(manage(a, "list"))
        assert b.secret not in everything and b.key in everything
        assert r["id"] not in str(a.db.admin.command("manageS3Keys", "list"))
        # who may
        a.db.app.command("createUser", "app", pwd="p", roles=["readWrite", {"role": "read", "db": "kalkidb_files"}])
        app = pymongo.MongoClient("127.0.0.1", a.port, username="app", password="p", authSource="app")
        assert len(app.admin.command("manageBucketCopies", "list")["copies"]) == 1
        for what, more in [("create", good), ("delete", {"bucket": "near", "id": r["id"]}), ("test", {"bucket": "near", "id": r["id"]}), ("compare", {"bucket": "near", "id": r["id"]})]:
            fails(lambda: app.admin.command("manageBucketCopies", what, **more), 13)
        assert manage(a, "test", bucket="near", id=r["id"])["reached"]
        # only names that begin so
        for k in ("in/1", "out/1"):
            a.s3.put_object(Bucket="near", Key=k, Body=b"1")
        settled(a, "near")
        assert set(files(b.s3, "far")) == {"in/1"} and "ReplicationStatus" not in a.s3.head_object(Bucket="near", Key="out/1")
        manage(a, "update", bucket="near", id=r["id"], prefix="")
        settled(a, "near")
        assert set(files(b.s3, "far")) == {"in/1", "out/1"}
        # switched off, all is caught up on later
        manage(a, "update", bucket="near", id=r["id"], on=False)
        a.s3.put_object(Bucket="near", Key="late", Body=b"1")
        a.s3.delete_object(Bucket="near", Key="in/1")
        time.sleep(1)
        assert state(a, "near")["waiting"] == 2 and set(files(b.s3, "far")) == {"in/1", "out/1"}
        manage(a, "update", bucket="near", id=r["id"], on=True)
        settled(a, "near")
        assert set(files(b.s3, "far")) == {"late", "out/1"}

        # as S3 has it
        get = lambda: a.s3.get_bucket_replication(Bucket="near")["ReplicationConfiguration"]
        put = lambda rules: a.s3.put_bucket_replication(Bucket="near", ReplicationConfiguration={"Role": "arn:aws:iam::1:role/x", "Rules": rules})
        first = get()["Rules"]
        assert len(first) == 1 and first[0]["Destination"]["Bucket"] == r["arn"] and first[0]["DeleteMarkerReplication"]["Status"] == "Enabled", first
        second = new(to="far2", existing=False)
        rule = lambda id, n, to, filter, **more: {"ID": id, "Priority": n, "Status": "Enabled", "Filter": filter, "DeleteMarkerReplication": {"Status": "Disabled"}, "ExistingObjectReplication": {"Status": "Disabled"}, "Destination": {"Bucket": to}, **more}
        mine = [rule("tagged", 9, second["arn"], {"Tag": {"Key": "to", "Value": "both"}}), rule("some", 3, "arn:aws:s3:::far", {"And": {"Prefix": "p/", "Tags": [{"Key": "a", "Value": "1"}]}}), rule("docs", 2, "arn:aws:s3:::far", {"Prefix": "docs/"}, DeleteMarkerReplication={"Status": "Enabled"})]
        put(mine)
        assert get() == {"Role": "arn:aws:iam::1:role/x", "Rules": mine}, get()
        for k, tags in [("docs/1", ""), ("docs/2", "to=both"), ("p/1", "a=1"), ("p/2", "a=2"), ("else", "to=both")]:
            a.s3.put_object(Bucket="near", Key=k, Body=k.encode(), Tagging=tags)
        settled(a, "near")
        assert {"docs/1", "docs/2", "p/1"} <= set(files(b.s3, "far")) and not {"p/2", "else"} & set(files(b.s3, "far"))
        assert set(files(b.s3, "far2")) == {"docs/2", "else"}
        # a tag that comes later counts too
        a.s3.put_object_tagging(Bucket="near", Key="p/2", Tagging={"TagSet": [{"Key": "a", "Value": "1"}]})
        settled(a, "near")
        assert there(b.s3, "far", "p/2") == b"p/2"
        fails(lambda: put([rule("x", 1, "arn:aws:s3:::nowhere", {"Prefix": ""})]), "ReplicationDestinationNotFoundError")
        fails(lambda: put([rule("x", 1, "arn:aws:s3:::far", {"Prefix": ""}), rule("y", 1, "arn:aws:s3:::far", {"Prefix": "a"})]), "InvalidRequest")
        fails(lambda: put([rule("x", 1, "arn:aws:s3:::far", {"Tag": {"Key": "a", "Value": ""}}, DeleteMarkerReplication={"Status": "Enabled"})]), "InvalidRequest", "tag")
        assert get()["Rules"] == mine
        # several rules are changed there only
        fails(lambda: manage(a, "update", bucket="near", id=r["id"], prefix="x"), 2, "several rules")
        a.s3.delete_bucket_replication(Bucket="near")
        fails(get, "ReplicationConfigurationNotFoundError")
        a.s3.put_object(Bucket="near", Key="docs/3", Body=b"1")
        assert state(a, "near")["waiting"] == 0 and len(manage(a, "list")["copies"]) == 2 and not state(a, "near")["on"]
        # a key that only stores files can't set this
        id, secret = a.new_key([{"bucket": "near", "level": "write"}])
        fails(lambda: a.client(id, secret).delete_bucket_replication(Bucket="near"), "AccessDenied")
        # gone with its secret and its marks
        manage(a, "update", bucket="near", id=r["id"], on=True)
        manage(a, "delete", bucket="near", id=r["id"])
        manage(a, "delete", bucket="near", id=second["id"])
        until("the secrets are gone", lambda: "s3.copy" not in str(a.db["$external"].command("usersInfo", 1)))
        assert manage(a, "list")["copies"] == [] and "copies" not in a.db.kalkidb_files.buckets.find_one({"_id": "near"})
        until("no marks are left", lambda: a.db.kalkidb_files.copies.count_documents({}) == 0)
        # a bucket that is deleted takes its places along
        for k in files(a.s3, "near"):
            a.s3.delete_object(Bucket="near", Key=k)
        new(existing=False)
        a.s3.delete_bucket(Bucket="near")
        until("the secret is gone with the bucket", lambda: "s3.copy" not in str(a.db["$external"].command("usersInfo", 1)), 60)


def existing():
    """Files that were there before are compared, and only those that differ are sent."""
    with Server(*OPEN) as a, Server() as b:
        for s, k in ((a, "near"), (b, "far")):
            s.s3.create_bucket(Bucket=k)
        rnd = random.Random(5)
        names = sorted({f"{rnd.choice('abc')}/{rnd.random():.6f}" for _ in range(3500)})
        from concurrent.futures import ThreadPoolExecutor
        with ThreadPoolExecutor(16) as pool:
            list(pool.map(lambda k: a.s3.put_object(Bucket="near", Key=k, Body=k.encode()), names))
            # the other side has some of them, some others under the same name, and some that nobody else has
            list(pool.map(lambda k: b.s3.put_object(Bucket="far", Key=k, Body=k.encode()), names[::2]))
            list(pool.map(lambda k: b.s3.put_object(Bucket="far", Key=k, Body=b"other"), names[1::50]))
            list(pool.map(lambda k: b.s3.put_object(Bucket="far", Key=k + "-theirs", Body=b"theirs"), names[::9]))
        had = files(b.s3, "far")
        want = {**{k: v for k, v in had.items() if k.endswith("-theirs")}, **files(a.s3, "near")}
        copy_to(a, b, "near", "far", deletes=True)
        settled(a, "near")
        assert files(b.s3, "far") == want
        s = state(a, "near")
        assert s["sent"] == len(names) - len(names[::2]), (s, len(names))
        # what is lost over there comes back when somebody asks for it, also after a restart in the middle
        with ThreadPoolExecutor(16) as pool:
            list(pool.map(lambda k: b.s3.delete_object(Bucket="far", Key=k), names[::3]))
        manage(a, "compare", bucket="near", id=s["id"])
        a.stop(kill=True)
        a.start()
        settled(a, "near")
        assert files(b.s3, "far") == want


class Wire:
    """A connection between two servers that can be cut, and that can end after so many bytes."""

    def __init__(self, to):
        self.to, self.port, self.cut, self.most = to, free_port(), False, None
        self.listen = socket.create_server(("127.0.0.1", self.port))
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        while True:
            c, _ = self.listen.accept()
            if self.cut:
                c.close()
                continue
            try:
                s = socket.create_connection(("127.0.0.1", self.to))
            except OSError:
                c.close()
                continue
            for x, y, counts in ((c, s, True), (s, c, False)):
                threading.Thread(target=self.pump, args=(x, y, counts), daemon=True).start()

    def pump(self, x, y, counts):
        try:
            while d := x.recv(65536):
                if self.cut:
                    break
                if counts and self.most is not None:
                    self.most -= len(d)
                    if self.most < 0:
                        self.cut = True
                        break
                y.sendall(d)
        except OSError:
            pass
        for s in (x, y):
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass


def away():
    """The other side is away while much happens, and a large file breaks off and goes on where it was."""
    with Server(*OPEN) as a, Server() as b:
        a.s3.create_bucket(Bucket="near")
        b.s3.create_bucket(Bucket="far")
        w = Wire(b.s3_port)
        id = manage(a, "create", bucket="near", url=f"http://127.0.0.1:{w.port}", to="far", accessKey=b.key, secretKey=b.secret, deletes=True)["id"]
        for i in range(50):
            a.s3.put_object(Bucket="near", Key=f"f{i}", Body=b"1")
        settled(a, "near")
        w.cut = True
        for i in range(0, 50, 2):
            a.s3.delete_object(Bucket="near", Key=f"f{i}")
        for n in range(3):
            for i in range(1, 80, 2):
                a.s3.put_object(Bucket="near", Key=f"f{i}", Body=b"%d" % n)
        s = until("it knows that the other side is away", lambda: (s := state(a, "near")).get("failing") and s)
        assert s["waiting"] == 65 and str(w.port) in s["failing"]["why"], s     # (a file that changes often waits once)
        assert a.s3.head_object(Bucket="near", Key="f1")["ReplicationStatus"] == "PENDING"
        assert not manage(a, "test", bucket="near", id=id)["reached"]
        a.stop(kill=True)
        a.start()
        assert state(a, "near")["waiting"] == 65
        w.cut = False
        settled(a, "near", 90)
        assert files(a.s3, "near") == files(b.s3, "far") and len(files(b.s3, "far")) == 40
        assert "failing" not in state(a, "near")
        # it breaks off in the middle, and this server is killed too
        w.most = 23 << 20
        parts = [os.urandom(5 << 20) for _ in range(8)]
        in_parts(a.s3, "near", "large", parts)
        until("it broke off", lambda: w.cut)
        until("it is noted", lambda: a.db.kalkidb_files.copies.find_one({"k": "large", "up": {"$exists": True}}))
        up = b.s3.list_multipart_uploads(Bucket="far")["Uploads"]
        assert len(up) == 1
        had = b.s3.list_parts(Bucket="far", Key="large", UploadId=up[0]["UploadId"]).get("Parts", [])
        assert 3 <= len(had) <= 4, len(had)
        a.stop(kill=True)
        a.start()
        w.most = (40 - 5 * len(had) << 20) + (1 << 20)     # (enough for the rest only)
        w.cut = False
        settled(a, "near", 90)
        assert not w.cut and there(b.s3, "far", "large") == b"".join(parts) and "Uploads" not in b.s3.list_multipart_uploads(Bucket="far")
        assert files(a.s3, "near") == files(b.s3, "far")
        # one that is replaced while it is on its way leaves nothing behind
        w.most, w.cut = 12 << 20, False
        in_parts(a.s3, "near", "large", [os.urandom(5 << 20) for _ in range(6)])
        until("it broke off", lambda: w.cut)
        a.s3.put_object(Bucket="near", Key="large", Body=b"small now")
        w.most, w.cut = None, False
        settled(a, "near", 90)
        assert there(b.s3, "far", "large") == b"small now" and "Uploads" not in b.s3.list_multipart_uploads(Bucket="far")


def refused():
    """The other side refuses a file: only that one waits. When it refuses the key, all do, and the state says why."""
    with Server(*OPEN) as a, Server() as b:
        a.s3.create_bucket(Bucket="near")
        b.s3.create_bucket(Bucket="far")
        id = copy_to(a, b, "near", "far")["id"]
        key, secret = b.new_key([{"bucket": "far", "level": "read"}])
        a.s3.put_object(Bucket="near", Key="1", Body=b"1")
        settled(a, "near")
        manage(a, "update", bucket="near", id=id, accessKey=key, secretKey=secret)
        a.s3.put_object(Bucket="near", Key="2", Body=b"2")
        s = until("the file is refused", lambda: (s := state(a, "near"))["refused"] and s)
        assert s["files"][0]["key"] == "2" and "AccessDenied" in s["files"][0]["why"], s
        assert a.s3.head_object(Bucket="near", Key="2")["ReplicationStatus"] == "FAILED"
        fails(lambda: manage(a, "update", bucket="near", id=id, secretKey="wrong"), 2, "secret")
        manage(a, "update", bucket="near", id=id, accessKey=b.key, secretKey=b.secret)
        settled(a, "near")
        assert there(b.s3, "far", "2") == b"2"
        # the key there is deleted
        key, secret = b.new_key()
        manage(a, "update", bucket="near", id=id, accessKey=key, secretKey=secret)
        b.db.admin.command("manageS3Keys", "delete", id=key)
        a.s3.put_object(Bucket="near", Key="3", Body=b"3")
        s = until("it says why", lambda: (s := state(a, "near")).get("failing") and s)
        assert "doesn't know the key" in s["failing"]["why"], s


def resumed():
    """A large file that breaks off, and what is known of it changes before it goes on: that arrives too."""
    when = lambda year: datetime.datetime(year, 1, 1, tzinfo=datetime.timezone.utc)
    with Server(*OPEN) as a, Server() as b:
        for s, name in ((a, "near"), (b, "far")):
            s.s3.create_bucket(Bucket=name, ObjectLockEnabledForBucket=True)
        w = Wire(b.s3_port)
        manage(a, "create", bucket="near", url=f"http://127.0.0.1:{w.port}", to="far", accessKey=b.key, secretKey=b.secret)
        w.most = 7 << 20   # the first part, and some of the second
        in_parts(a.s3, "near", "k", [os.urandom(5 << 20), os.urandom(5 << 20), b"end"], Tagging="t=old")
        until("it breaks off", lambda: state(a, "near").get("failing"))
        a.s3.put_object_legal_hold(Bucket="near", Key="k", LegalHold={"Status": "ON"})
        a.s3.put_object_retention(Bucket="near", Key="k", Retention={"Mode": "COMPLIANCE", "RetainUntilDate": when(2090)})
        a.s3.put_object_tagging(Bucket="near", Key="k", Tagging={"TagSet": [{"Key": "t", "Value": "new"}]})
        w.cut, w.most = False, None
        settled(a, "near", 90)
        assert about(a.s3, "near", "k") == about(b.s3, "far", "k"), (about(a.s3, "near", "k"), about(b.s3, "far", "k"))
        h = b.s3.head_object(Bucket="far", Key="k")
        assert (h.get("ObjectLockLegalHoldStatus"), h.get("ObjectLockMode"), h.get("ObjectLockRetainUntilDate")) == ("ON", "COMPLIANCE", when(2090)), h


def endless():
    """A server of others that never comes to the end of its list of parts gets no more of ours than a little memory, and no more requests once the copy is deleted."""
    lists, ups = [], []

    class Door(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"
        log_message = lambda *_: None

        def say(self, code, body=b""):
            self.send_response(code)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(b"" if self.command == "HEAD" else body)

        def work(self):
            self.rfile.read(int(self.headers.get("content-length") or 0))
            if self.command == "PUT" and "uploadId" in self.path:
                ups.append(1)
                self.say(500, b"<Error><Code>InternalError</Code></Error>")
            elif self.command == "GET" and "uploadId" in self.path:
                lists.append(1)
                n = len(lists)
                all = "".join(f"<Part><PartNumber>{n * 20000 + i}</PartNumber><Size>1</Size><ETag>{'e' * 100}</ETag></Part>" for i in range(20000))
                self.say(200, f"<ListPartsResult>{all}<IsTruncated>true</IsTruncated><NextPartNumberMarker>{n}</NextPartNumberMarker></ListPartsResult>".encode())
            elif self.command == "POST" and "uploads" in self.path:
                self.say(200, b"<InitiateMultipartUploadResult><UploadId>u</UploadId></InitiateMultipartUploadResult>")
            elif self.command == "GET" and "list-type" in self.path:
                self.say(200, b"<ListBucketResult><IsTruncated>false</IsTruncated></ListBucketResult>")
            else:
                self.say(404 if self.command in ("GET", "HEAD") else 200)
        do_GET = do_PUT = do_POST = do_DELETE = do_HEAD = work
    door = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Door)
    door.daemon_threads, door.handle_error = True, lambda *_: None
    threading.Thread(target=door.serve_forever, daemon=True).start()
    with Server(*OPEN) as a:
        a.s3.create_bucket(Bucket="near")
        id = manage(a, "create", bucket="near", url=f"http://127.0.0.1:{door.server_port}", to="far", accessKey="k", secretKey="s")["id"]
        in_parts(a.s3, "near", "k", [os.urandom(5 << 20), b"end"])
        until("it asks for the parts", lambda: lists, 60)
        before, end = memory(a.process.pid), time.time() + 20
        while time.time() < end:
            assert memory(a.process.pid) < before + 250, f"it takes {memory(a.process.pid)} MB after {len(lists)} lists"
            time.sleep(.5)
        manage(a, "delete", bucket="near", id=id)
        time.sleep(3)
        n = len(lists)
        time.sleep(3)
        assert len(lists) == n, "it still asks for a copy that is no more"
    door.shutdown()


def both_ways():
    """Two servers that copy to each other: nothing goes in circles, and both end up the same. Versions and markers don't pile up."""
    with Server(*OPEN) as a, Server(*OPEN) as b:
        for s in (a, b):
            s.s3.create_bucket(Bucket="same")
            s.s3.put_bucket_versioning(Bucket="same", VersioningConfiguration={"Status": "Enabled"})
        a.s3.put_object(Bucket="same", Key="old a", Body=b"a")
        b.s3.put_object(Bucket="same", Key="old b", Body=b"b")
        copy_to(a, b, "same", "same", deletes=True)
        copy_to(b, a, "same", "same", deletes=True)
        done = lambda: [settled(s, "same") for s in (a, b, a, b)]
        done()
        for i in range(60):
            (a, b)[i % 2].s3.put_object(Bucket="same", Key=f"k{i}", Body=b"%d" % i, Tagging="a=1")
        in_parts(a.s3, "same", "large", [os.urandom(5 << 20), b"x"])
        done()
        a.s3.delete_object(Bucket="same", Key="k1")
        b.s3.delete_object(Bucket="same", Key="k2")
        b.s3.put_object_tagging(Bucket="same", Key="k3", Tagging={"TagSet": [{"Key": "b", "Value": "2"}]})
        done()
        time.sleep(2)
        assert files(a.s3, "same") == files(b.s3, "same") and len(files(a.s3, "same")) == 61
        assert about(a.s3, "same", "k3") == about(b.s3, "same", "k3")
        for s in (a, b):
            all = s.s3.list_object_versions(Bucket="same")
            n = len(all["Versions"]), len(all["DeleteMarkers"])
            assert n == (63, 2), n


def killed(kills=6):
    """Both servers are killed again and again while files change. In the end both have the same."""
    with Server(*OPEN) as a, Server() as b:
        a.s3.create_bucket(Bucket="near")
        a.s3.put_bucket_versioning(Bucket="near", VersioningConfiguration={"Status": "Enabled"})
        b.s3.create_bucket(Bucket="far")
        copy_to(a, b, "near", "far", deletes=True)
        stop, busy = threading.Event(), [0]

        def change(seed):
            r = random.Random(seed)
            while not stop.is_set():
                k = f"{r.randrange(60)}"
                try:
                    match r.randrange(10):
                        case 0 | 1 | 2:
                            a.s3.delete_object(Bucket="near", Key=k)
                        case 3:
                            a.s3.put_object_tagging(Bucket="near", Key=k, Tagging={"TagSet": [{"Key": "a", "Value": str(r.random())}]})
                        case 4:
                            all = a.s3.list_object_versions(Bucket="near", Prefix=k, MaxKeys=5)
                            for v in all.get("Versions", [])[:1] + all.get("DeleteMarkers", [])[:1]:
                                a.s3.delete_object(Bucket="near", Key=v["Key"], VersionId=v["VersionId"])
                        case _:
                            a.s3.put_object(Bucket="near", Key=k, Body=os.urandom(r.randrange(50_000)))
                    busy[0] += 1
                except TROUBLE:
                    time.sleep(0.05)

        a.key, a.s3
        all = [threading.Thread(target=change, args=(i,)) for i in range(4)]
        [t.start() for t in all]
        for i in range(kills):
            time.sleep(1.5)
            s = (a, b)[i % 2]
            s.stop(kill=True)
            time.sleep(0.5)
            s.start()
            s.own = None
        time.sleep(1)
        stop.set()
        [t.join() for t in all]
        settled(a, "near", 90)
        time.sleep(0.5)
        x, y = files(a.s3, "near"), files(b.s3, "far")
        assert x == y, {k: (x.get(k), y.get(k)) for k in x.keys() | y.keys() if x.get(k) != y.get(k)}
        for k in x:
            assert about(a.s3, "near", k) == about(b.s3, "far", k), k
        assert busy[0] > 100, busy


def members():
    """Whichever member is primary copies, and none of the changes is lost."""
    home = tempfile.mkdtemp(prefix="kalkidb-copies-")
    name = os.path.join(home, "key")
    with open(os.open(name, os.O_WRONLY | os.O_CREAT, 0o600), "w") as f:
        f.write(MEMBERS)

    class Member(Server):
        def start(self):
            self.log = open(os.path.join(self.dir, "out.log"), "ab")
            args = [server.EXE, "--dbpath", self.dir, "--port", self.port, "--auth", "--dashboard", "off", "--s3", self.s3_port, *self.options]
            self.process = subprocess.Popen([str(a) for a in args], stdout=self.log, stderr=self.log)
            self.db = pymongo.MongoClient("127.0.0.1", self.port, username="root", password="root", directConnection=True, serverSelectionTimeoutMS=2000, socketTimeoutMS=20000)
            self.own = None

    def first():
        def is_primary(m):
            try:
                return m.process.poll() is None and m.db.admin.command("hello")["isWritablePrimary"]
            except PyMongoError:
                return False
        return until("a primary", lambda: next((m for m in all if is_primary(m)), None))

    all = [Member("--replSet", "rs", "--keyFile", name, *OPEN) for _ in range(3)]
    try:
        bare = pymongo.MongoClient("127.0.0.1", all[0].port, directConnection=True, serverSelectionTimeoutMS=20000)
        # (the others may still be starting)
        until("the set begins", lambda: bare.admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": i, "host": f"127.0.0.1:{m.port}"} for i, m in enumerate(all)], "settings": {"electionTimeoutMillis": 2500}}))
        until("the first user", lambda: bare.admin.command("createUser", "root", pwd="root", roles=["root"]))
        p = first()
        key = p.new_key()
        for m in all:
            m.made = key
        with Server() as b:
            p.s3.create_bucket(Bucket="near")
            b.s3.create_bucket(Bucket="far")
            copy_to(p, b, "near", "far", deletes=True)
            n = 0
            for turn in range(3):
                for i in range(120):
                    n += 1
                    p.s3.put_object(Bucket="near", Key=f"{turn}/{i}", Body=b"%d" % n)
                    if i % 3 == 0:
                        p.s3.delete_object(Bucket="near", Key=f"{turn}/{i}")
                p.stop(kill=True)
                was, p = p, None
                p = first()
                p.s3.put_object(Bucket="near", Key=f"after {turn}", Body=b"x")
                was.start()
            settled(p, "near", 90)
            x, y = files(p.s3, "near"), files(b.s3, "far")
            assert x == y and len(x) == 243, (len(x), len(y))
    finally:
        for m in all:
            m.stop(kill=True)
            shutil.rmtree(m.dir, ignore_errors=True)
        shutil.rmtree(home)


def many():
    """How fast small files go, and that uploads don't wait for the other side."""
    with Server(*OPEN) as a, Server() as b:
        a.s3.create_bucket(Bucket="near")
        a.s3.create_bucket(Bucket="alone")
        b.s3.create_bucket(Bucket="far")
        copy_to(a, b, "near", "far")
        from concurrent.futures import ThreadPoolExecutor
        took = {}
        with ThreadPoolExecutor(8) as pool:
            for bucket in ("alone", "near"):
                start = time.time()
                list(pool.map(lambda i: a.s3.put_object(Bucket=bucket, Key=str(i), Body=b"x" * 1000), range(2000)))
                took[bucket] = time.time() - start
            settled(a, "near")
            took["copied"] = time.time() - start
        assert files(a.s3, "near") == files(b.s3, "far")
        lags = []
        for i in range(20):
            start = time.time()
            a.s3.put_object(Bucket="near", Key=f"one{i}", Body=b"1")
            until("it is there", lambda: there(b.s3, "far", f"one{i}"))
            lags.append(time.time() - start)
        return f"2000 files: stored in {took['alone']:.1f} s without a copy and {took['near']:.1f} s with one, all there after {took['copied']:.1f} s; one file is there after {sorted(lags)[10] * 1000:.0f} ms"


def minio():
    """To a server of others."""
    exe = os.environ.get("MINIO")
    if not exe:
        return "skipped: MINIO names no program"
    home, port, id, secret = tempfile.mkdtemp(prefix="minio-"), free_port(), "someone", "a long password"
    p = subprocess.Popen([exe, "server", home, "--address", f"127.0.0.1:{port}", "--quiet"], env={**os.environ, "MINIO_ROOT_USER": id, "MINIO_ROOT_PASSWORD": secret}, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        far = boto3.client("s3", endpoint_url=f"http://127.0.0.1:{port}", aws_access_key_id=id, aws_secret_access_key=secret, region_name="us-east-1", config=Config(s3={"addressing_style": "path"}, retries={"total_max_attempts": 1}))
        until("MinIO is up", lambda: far.list_buckets(), 60)
        with Server(*OPEN) as a:
            a.s3.create_bucket(Bucket="near")
            for versions in (False, True):
                bucket = f"far-{versions}".lower()
                far.create_bucket(Bucket=bucket)
                if versions:
                    far.put_bucket_versioning(Bucket=bucket, VersioningConfiguration={"Status": "Enabled"})
                r = manage(a, "create", bucket="near", url=f"http://127.0.0.1:{port}", to=bucket, accessKey=id, secretKey=secret)
                what_is_copied(a, None, far, bucket)
                manage(a, "delete", bucket="near", id=r["id"])
    finally:
        p.kill()
        p.wait()
        shutil.rmtree(home)


PARTS = [sending, locked, settings, existing, away, refused, resumed, endless, both_ways, killed, members, many, minio]
if __name__ == "__main__":
    for f in PARTS:
        if len(sys.argv) < 2 or f.__name__ in sys.argv[1:]:
            start = time.time()
            r = f()
            print(f"{f.__name__}: {r or 'ok'} ({time.time() - start:.0f} s)", flush=True)
    print("copies to other servers: all is there")

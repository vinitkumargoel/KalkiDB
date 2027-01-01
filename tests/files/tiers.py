"""Whether old files go to cheaper storage by the rules of their buckets, can be had from there as before, and are never lost on the way.
Run: python3 tests/files/tiers.py [name of a cloud or a test ...]. Needs a debug build: a day of a rule lasts two seconds then.
clouds.py says where the files go. MINIO and AZURITE name those programs, if they are not in the PATH."""
import concurrent.futures, datetime, os, shutil, socket, sys, tempfile, threading, time
import pymongo
from clouds import HERE, LOCAL, Google, Kalki
from lab import code_of, refused, until
from server import MEMBERS, Server, free_port

KEY = os.path.join(tempfile.mkdtemp(prefix="kalkidb-key-"), "key")
with open(os.open(KEY, os.O_WRONLY | os.O_CREAT, 0o600), "w") as f:
    f.write(MEMBERS)

HURRY = {"KALKIDB_FILES_HURRY": "1"}
KB, MB = 1 << 10, 1 << 20


def rule(id="r", prefix="", days=1, to="COLD", **more):
    return {"ID": id, "Filter": {"Prefix": prefix}, "Status": "Enabled", **({"Transitions": [{"Days": days, "StorageClass": to}]} if to else {}), **more}


def give(s, bucket, *rules):
    s.s3.put_bucket_lifecycle_configuration(Bucket=bucket, LifecycleConfiguration={"Rules": list(rules)})


def tier(s, cloud, what="create", name="COLD", **more):
    return s.db.admin.command("manageFileTiers", what, name=name, **{**(cloud.tier if cloud else {}), **more})


def classes(s, bucket):
    return {o["Key"]: o["StorageClass"] for o in s.s3.list_objects_v2(Bucket=bucket).get("Contents", [])}


def content(s, bucket, key, **more):
    r = s.s3.get_object(Bucket=bucket, Key=key, **more)
    return r["Body"].read()


def tiers(s):
    r = s.db.admin.command("manageFileTiers", "list")
    return {t["name"]: t for t in r["tiers"]}


def moved(s, bucket, *keys, to="COLD"):
    until(lambda: all(classes(s, bucket).get(k) == to for k in keys), 40, f"{keys} are in {to}")


def goes_and_comes(s, cloud):
    """The whole way of a file, at each kind of cloud."""
    s3, b = s.s3, "way-" + type(cloud).__name__.lower()
    s3.create_bucket(Bucket=b)
    all = {"one": os.urandom(300 * KB), "large": os.urandom(35 * MB + 7), "ü/ &+%.bin": os.urandom(200 * KB), "small": b"x" * 1000, "empty": b""}
    for k, v in all.items():
        s3.put_object(Bucket=b, Key=k, Body=v, Metadata={"a": "1"}, ContentType="image/x", ChecksumAlgorithm="SHA256")
    up = s3.create_multipart_upload(Bucket=b, Key="parts", ChecksumAlgorithm="CRC32")["UploadId"]
    parts = [os.urandom(5 * MB), os.urandom(6 * MB), os.urandom(9)]
    done = [{"PartNumber": n, **{k: v for k, v in s3.upload_part(Bucket=b, Key="parts", UploadId=up, PartNumber=n, Body=p, ChecksumAlgorithm="CRC32").items() if k in ("ETag", "ChecksumCRC32")}} for n, p in enumerate(parts, 1)]
    s3.complete_multipart_upload(Bucket=b, Key="parts", UploadId=up, MultipartUpload={"Parts": done})
    all["parts"] = b"".join(parts)
    before = {k: s3.head_object(Bucket=b, Key=k, ChecksumMode="ENABLED") for k in all}
    give(s, b, rule())
    big = ["one", "large", "ü/ &+%.bin", "parts"]
    moved(s, b, *big)
    assert classes(s, b) == {**{k: "COLD" for k in big}, "small": "STANDARD", "empty": "STANDARD"}
    inside = s.db.kalkidb_files
    assert all_far(inside, b, big), "the content is still here"
    names = {f["far"]["o"]: f["n"] for f in inside.objects.find({"b": b, "far": {"$exists": True}})}
    p = cloud.tier.get("prefix", "").strip("/")
    assert {(p + "/" if p else "") + n: size for n, size in names.items()} == {n: size for n, size in cloud.names().items() if f"{b}/" in n}
    for k, v in all.items():
        r = s3.get_object(Bucket=b, Key=k, ChecksumMode="ENABLED")   # (boto compares the checksum)
        assert r["Body"].read() == v, k
        h = s3.head_object(Bucket=b, Key=k, ChecksumMode="ENABLED")
        assert h.get("StorageClass", "STANDARD") == classes(s, b)[k]
        for f in ["ETag", "LastModified", "Metadata", "ContentType", "ContentLength", "ChecksumSHA256", "ChecksumCRC32"]:
            assert h.get(f) == before[k].get(f), (k, f)
    assert content(s, b, "large", Range="bytes=16777210-16777230") == all["large"][16777210:16777231]
    assert content(s, b, "large", Range="bytes=-5") == all["large"][-5:]
    assert content(s, b, "parts", PartNumber=2) == parts[1]
    a = s3.get_object_attributes(Bucket=b, Key="parts", ObjectAttributes=["ObjectParts", "StorageClass"])
    assert a["StorageClass"] == "COLD" and [p["Size"] for p in a["ObjectParts"]["Parts"]] == [len(p) for p in parts]
    # what is known of a file changes without its content, which stays where it is
    s3.put_object_tagging(Bucket=b, Key="one", Tagging={"TagSet": [{"Key": "a", "Value": "b"}]})
    s3.copy_object(Bucket=b, Key="one", CopySource={"Bucket": b, "Key": "one"}, MetadataDirective="REPLACE", Metadata={"b": "2"})
    h = s3.head_object(Bucket=b, Key="one")
    assert h["StorageClass"] == "COLD" and h["Metadata"] == {"b": "2"} and content(s, b, "one") == all["one"]
    # a copy is here, and so is what is copied back
    s3.copy_object(Bucket=b, Key="copy", CopySource={"Bucket": b, "Key": "parts"})
    s3.copy_object(Bucket=b, Key="one", CopySource={"Bucket": b, "Key": "one"}, StorageClass="STANDARD")
    assert content(s, b, "one") == all["one"] and content(s, b, "copy") == all["parts"]
    t = tiers(s)["COLD"]
    assert t["files"] >= 3 and "secret" not in t and "failing" not in t, t
    # what no file needs goes there, too
    give(s, b, {"ID": "none", "Filter": {"Prefix": "nothing"}, "Status": "Enabled", "Expiration": {"Days": 1}})
    s3.put_object(Bucket=b, Key="ü/ &+%.bin", Body=b"new")
    s3.delete_objects(Bucket=b, Delete={"Objects": [{"Key": "large"}, {"Key": "parts"}, {"Key": "one"}, {"Key": "copy"}]})
    until(lambda: not [n for n in cloud.names() if f"{b}/" in n], 60, "what no file needs is gone there")
    assert content(s, b, "ü/ &+%.bin") == b"new"
    return f"{type(cloud).__name__} takes files and gives them back"


def all_far(inside, bucket, keys):
    return all(d["c"] == [] and d["far"]["t"] == "COLD" for k in keys for d in [inside.objects.find_one({"b": bucket, "k": k})])


def with_cloud(kind):
    cloud = kind()
    try:
        with Server(*LOCAL, env=HURRY) as s:
            tier(s, cloud)
            return goes_and_comes(s, cloud)
    finally:
        cloud.end()


def settings():
    """What can be set, by whom, and who sees it."""
    cloud = Kalki()
    with Server(env=HURRY) as s:
        assert "--fileEventsTo" in str(refused_command(lambda: tier(s, cloud)))   # this machine is not to be reached
    with Server(*LOCAL, "--dashboard", "off", env=HURRY) as s:
        bad = lambda **more: refused_command(lambda: tier(s, cloud, **more))
        assert "SignatureDoesNotMatch" in str(bad(secret="wrong")) and "NoSuchBucket" in str(bad(bucket="nobody"))
        for more in [dict(name="cold"), dict(name="GLACIER"), dict(kind="tape"), dict(**{"class": "DEEP_ARCHIVE"}), dict(other=1), dict(keepDays=-1), dict(kind="google", secret="{}")]:
            bad(**more)
        s.s3.create_bucket(Bucket="b-1")
        assert code_of(lambda: give(s, "b-1", rule())) == "InvalidStorageClass"
        tier(s, cloud)
        bad()   # there is one
        give(s, "b-1", rule(), rule("old", "x", to=None, NoncurrentVersionTransitions=[{"NoncurrentDays": 3, "NewerNoncurrentVersions": 2, "StorageClass": "COLD"}]))
        got = s.s3.get_bucket_lifecycle_configuration(Bucket="b-1")["Rules"]
        assert got[0]["Transitions"] == [{"Days": 1, "StorageClass": "COLD"}] and got[1]["NoncurrentVersionTransitions"][0]["NewerNoncurrentVersions"] == 2
        assert "b-1" in str(refused_command(lambda: tier(s, None, "delete")))   # a rule needs it
        assert s.db.admin.command("manageFileTiers", "test", name="COLD")["works"]
        # nobody is shown the secret, and only administrators change it
        users = str(s.db.admin.command("usersInfo", {"forAllDBs": True}, showCustomData=True)) + str(list(s.db.admin.system.users.find()))
        secret = cloud.tier["secret"]
        assert secret not in users and secret.encode().hex() not in users and secret not in str(tiers(s))
        assert len(s.db.admin.command("manageS3Keys", "list")["keys"]) == 1, "the keeper of tiers looks like a key"
        s.db.admin.command("createUser", "w", pwd="w", roles=["readWriteAnyDatabase"])
        w = pymongo.MongoClient("127.0.0.1", s.port, username="w", password="w", directConnection=True)
        for what in ["list", "delete", "test", "takeOver"]:
            assert refused_command(lambda: w.admin.command("manageFileTiers", what, **({"name": "COLD"} if what in ("delete", "test") else {}))).code == 13
        s.s3.delete_bucket_lifecycle(Bucket="b-1")
        s.stop()
        s.start()
        assert tiers(s)["COLD"]["bucket"] == "far"
        tier(s, None, "delete")
        assert not tiers(s)
    cloud.end()
    return "settings are checked, and kept to themselves"


def refused_command(f):
    try:
        f()
    except pymongo.errors.OperationFailure as e:
        return e
    raise AssertionError("it was not refused")


def versions():
    """Old versions move, too, and come back when the newest one is deleted."""
    cloud = Kalki()
    with Server(*LOCAL, env=HURRY) as s:
        s3, b = s.s3, "kept"
        tier(s, cloud)
        s3.create_bucket(Bucket=b)
        s3.put_bucket_versioning(Bucket=b, VersioningConfiguration={"Status": "Enabled"})
        all = [os.urandom(200 * KB + n) for n in range(4)]
        ids = [s3.put_object(Bucket=b, Key="k", Body=x)["VersionId"] for x in all]
        give(s, b, rule("old", to=None, NoncurrentVersionTransitions=[{"NoncurrentDays": 1, "NewerNoncurrentVersions": 1, "StorageClass": "COLD"}]))
        where = lambda: [v["StorageClass"] for v in s3.list_object_versions(Bucket=b)["Versions"]]
        until(lambda: where() == ["STANDARD", "STANDARD", "COLD", "COLD"], 40, "the old ones have moved")
        for i, x in zip(ids, all):
            assert content(s, b, "k", VersionId=i) == x
        # the one that is there moves, becomes old, and comes back
        give(s, b, rule())
        moved(s, b, "k")
        mark = s3.delete_object(Bucket=b, Key="k")["VersionId"]
        assert content(s, b, "k", VersionId=ids[3]) == all[3]
        s3.delete_object(Bucket=b, Key="k", VersionId=mark)
        assert content(s, b, "k") == all[3]
        s3.delete_object(Bucket=b, Key="k", VersionId=ids[3])
        assert content(s, b, "k") == all[2]
        moved(s, b, "k")
        s3.delete_object(Bucket=b, Key="k", VersionId=ids[2])
        assert content(s, b, "k") == all[1]
        moved(s, b, "k")
        # its double among the versions says so as well, or the content would go with the sweep
        s3.put_object(Bucket=b, Key="k", Body=b"newer")
        time.sleep(16)
        assert content(s, b, "k", VersionId=ids[1]) == all[1] and content(s, b, "k", VersionId=ids[0]) == all[0]
        assert len([n for n in cloud.names() if "kept/" in n]) == 2, cloud.names()
        for v in s3.list_object_versions(Bucket=b)["Versions"]:
            s3.delete_object(Bucket=b, Key="k", VersionId=v["VersionId"])
        until(lambda: not cloud.names(), 60, "all are gone there")
    cloud.end()
    return "versions move and come back"


def away():
    """A cloud that is not there: files stay, and those that are there already are missed, but not lost."""
    cloud = Kalki()
    with Server(*LOCAL, env=HURRY) as s:
        s3, b = s.s3, "away"
        tier(s, cloud)
        s3.create_bucket(Bucket=b)
        a, z = os.urandom(300 * KB), os.urandom(300 * KB)
        s3.put_object(Bucket=b, Key="a", Body=a)
        give(s, b, rule())
        moved(s, b, "a")
        cloud.off()
        s3.put_object(Bucket=b, Key="z", Body=z)
        assert code_of(lambda: content(s, b, "a")) == "ServiceUnavailable"
        assert code_of(lambda: s3.copy_object(Bucket=b, Key="c", CopySource=f"{b}/a")) == "ServiceUnavailable"
        assert s3.head_object(Bucket=b, Key="a")["ContentLength"] == len(a)
        until(lambda: "failing" in tiers(s)["COLD"], 40, "it is said that it fails")
        assert content(s, b, "z") == z and classes(s, b)["z"] == "STANDARD"
        s3.delete_object(Bucket=b, Key="a")
        assert "files" in str(refused_command(lambda: tier(s, None, "delete")))   # one is still to be deleted there
        cloud.on()
        moved(s, b, "z")
        until(lambda: len(cloud.names()) == 1 and "failing" not in tiers(s)["COLD"], 60, "all is well again")
        # the object goes behind our back: the file is told to be missing, and is no empty one
        cloud.s.s3.delete_object(Bucket="far", Key=next(iter(cloud.names())))
        assert code_of(lambda: content(s, b, "z")) == "InternalError"
    cloud.end()
    return "a cloud that is away costs nothing"


def wrong():
    """A store that gives other bytes than it got: nobody gets them as if they were the file, and a file that is brought back is the right one, or stays there."""
    cloud = Kalki()
    w = Spoils(cloud.s.s3_port)
    cloud.tier["endpoint"] = f"http://127.0.0.1:{w.port}"
    with Server(*LOCAL, env=HURRY) as s:
        s3, b = s.s3, "wrong"
        tier(s, cloud)
        s3.create_bucket(Bucket=b)
        all = {"once": os.urandom(MB), "always": os.urandom(MB)}
        for k, v in all.items():
            s3.put_object(Bucket=b, Key=k, Body=v)
        give(s, b, rule())
        moved(s, b, *all)
        s3.delete_bucket_lifecycle(Bucket=b)
        back = lambda k: s3.copy_object(Bucket=b, Key=k, CopySource=f"{b}/{k}", StorageClass="STANDARD", MetadataDirective="REPLACE")
        w.left = 1
        tried(lambda: back("once"))
        assert w.left == 0, "the store was not asked"
        assert content(s, b, "once") == all["once"]
        w.left = 1 << 30
        assert tried(lambda: content(s, b, "always")) is None, "wrong bytes were given out"
        # some bytes of it are compared too: what comes is right, or it isn't all there
        for first, last in [(0, MB - 1), (1000, MB - 1), (100 * KB, 900 * KB), (MB // 2, MB // 2 + 500 * KB)]:
            got = tried(lambda: content(s, b, "always", Range=f"bytes={first}-{last}"))
            assert got in (None, all["always"][first:last + 1]), f"wrong bytes were given out for {first}-{last}"
        assert tried(lambda: content(s, b, "always", PartNumber=1)) in (None, all["always"]), "wrong bytes were given out for a part"
        tried(lambda: back("always"))
        time.sleep(6)   # (long enough for what no file needs to go there)
        w.left = 0
        assert content(s, b, "always") == all["always"], "a wrong answer was stored"
        back("always")
        assert content(s, b, "always") == all["always"] and classes(s, b)["always"] == "STANDARD"
    cloud.end()
    return "a wrong answer is not taken for the file"


class Spoils:
    """A connection to a store that changes a byte of so many of its long answers."""

    def __init__(self, to):
        self.to, self.port, self.left, self.lock = to, free_port(), 0, threading.Lock()
        self.door = socket.create_server(("127.0.0.1", self.port))
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        while True:
            a, _ = self.door.accept()
            b = socket.create_connection(("127.0.0.1", self.to))
            threading.Thread(target=self.pump, args=(a, b, False), daemon=True).start()
            threading.Thread(target=self.pump, args=(b, a, True), daemon=True).start()

    def pump(self, a, b, answers):
        n = 0   # of this answer: they begin with a line of their own
        try:
            while d := a.recv(65536):
                if answers:
                    n = 0 if d.startswith(b"HTTP/1.1") else n + len(d)
                    if n > 300 * KB:
                        with self.lock:
                            if self.left:
                                self.left, n, d = self.left - 1, -1 << 40, bytes([d[0] ^ 1]) + d[1:]
                b.sendall(d)
        except OSError:
            pass
        for x in (a, b):
            try:
                x.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass


def cut():
    """A server that dies between any two writes loses no file, and leaves nothing behind there."""
    cloud = Kalki()
    s = Server(*LOCAL, env=HURRY)
    try:
        tier(s, cloud)
        all = {f"k{n:02}": os.urandom(130 * KB + n) for n in range(40)}
        for b, on in [("plain", False), ("kept", True)]:
            s.s3.create_bucket(Bucket=b)
            if on:
                s.s3.put_bucket_versioning(Bucket=b, VersioningConfiguration={"Status": "Enabled"})
            for k, v in all.items():
                s.s3.put_object(Bucket=b, Key=k, Body=v)
            give(s, b, rule())
        s.stop()
        s.env["KALKIDB_FILES_CUT"] = "12"
        died = 0
        for _ in range(14):
            s.start()
            for _ in range(40):
                if s.process.poll() is not None:
                    died += 1
                    break
                time.sleep(0.1)
            else:
                s.stop(kill=True)
        del s.env["KALKIDB_FILES_CUT"]
        s.start()
        for b in ["plain", "kept"]:
            moved(s, b, *all)
            for k, v in all.items():
                assert content(s, b, k) == v, (b, k)
        until(lambda: len(cloud.names()) == 80, 60, "nothing is left over there")
        time.sleep(4)
        assert len(cloud.names()) == 80 and s.db.kalkidb_files.moved.count_documents({"there": True}) == 80
        assert died > 3, died
        return f"a server that died {died} times while it moved files lost none"
    finally:
        s.stop()
        cloud.end()


def restored():
    """A server from a backup reads what was moved, and takes nothing from the one that the backup is of. That one keeps what its backups need."""
    cloud, base = Kalki(), tempfile.mkdtemp(prefix="kalkidb-backup-")
    with Server(*LOCAL, "--backupTo", base + "/all", env=HURRY) as s:
        tier(s, cloud)
        s.s3.create_bucket(Bucket="b-1")
        all = {k: os.urandom(150 * KB) for k in "abc"}
        for k, v in all.items():
            s.s3.put_object(Bucket="b-1", Key=k, Body=v)
        give(s, "b-1", rule())
        moved(s, "b-1", *all)
        s.db.admin.command("createBackup", backupDir=base + "/one")
        s.s3.delete_object(Bucket="b-1", Key="a")
        s.s3.put_object(Bucket="b-1", Key="b", Body=b"new")
        time.sleep(18)
        assert len(cloud.names()) == 3, "a backup may still need what was deleted"
        with Server(*LOCAL, dir=base + "/one", env=HURRY) as z:
            for k, v in all.items():
                assert content(z, "b-1", k) == v
            until(lambda: z.db.admin.command("manageFileTiers", "list")["held"], 30, "it is held")
            z.s3.delete_object(Bucket="b-1", Key="c")
            z.s3.put_object(Bucket="b-1", Key="d", Body=all["a"])
            time.sleep(18)
            assert len(cloud.names()) == 3 and classes(z, "b-1")["d"] == "STANDARD" and content(s, "b-1", "c") == all["c"]
            z.db.admin.command("manageFileTiers", "takeOver")
            assert not z.db.admin.command("manageFileTiers", "list")["held"]
            moved(z, "b-1", "a", "b", "d")
            until(lambda: len(cloud.names()) == 3, 40, "the one that nobody needs is gone")   # a, b and d
    cloud.end()
    shutil.rmtree(base)
    return "backups and restores keep what was moved"


def members():
    """All members of a replica set serve what was moved, and another one goes on when the primary is gone."""
    cloud, all = Kalki(), []
    try:
        all = [Server(*LOCAL, "--replSet", "rs", "--keyFile", KEY, env=HURRY) for _ in range(3)]
        bare = lambda m: pymongo.MongoClient("127.0.0.1", m.port, directConnection=True)
        bare(all[0]).admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": i, "host": f"127.0.0.1:{m.port}"} for i, m in enumerate(all)], "settings": {"electionTimeoutMillis": 2000, "heartbeatIntervalMillis": 300}})
        good = lambda f: lambda: tried(f)
        until(good(lambda: bare(all[0]).admin.command("createUser", "root", pwd="root", roles=["root"])), 40, "a user")
        primary = lambda: next((m for m in all if m.process.poll() is None and bare(m).admin.command("hello")["isWritablePrimary"]), None)
        until(primary, 40, "a primary")
        p = primary()
        tier(p, cloud)
        id, secret = p.new_key()
        for m in all:
            m.made = (id, secret)
        until(good(lambda: p.s3.create_bucket(Bucket="b-1")), 40, "a bucket")
        data = {f"k{n}": os.urandom(140 * KB + n) for n in range(6)}
        for k, v in data.items():
            p.s3.put_object(Bucket="b-1", Key=k, Body=v)
        give(p, "b-1", rule())
        moved(p, "b-1", *data)
        for m in all:
            until(lambda: all_far(m.db.kalkidb_files, "b-1", data), 20, "all members know it")
            assert all_same(m, data)
        p.stop(kill=True)
        all.remove(p)
        until(good(lambda: primary() is not None), 40, "another primary")
        q = primary()
        q.own = None
        until(good(lambda: q.s3.put_object(Bucket="b-1", Key="late", Body=data["k0"])), 40, "it takes files")
        moved(q, "b-1", "late")
        q.s3.delete_object(Bucket="b-1", Key="k1")
        until(lambda: len(cloud.names()) == 6, 60, "it deletes there, too")
        assert all_same(q, {k: v for k, v in data.items() if k != "k1"})
        return "members of a set share what was moved"
    finally:
        [m.stop(kill=True) or shutil.rmtree(m.dir) for m in all]
        cloud.end()


def all_same(m, data):
    return all(content(m, "b-1", k) == v for k, v in data.items())


def together():
    """Moved files with a lock, with questions in SQL, and with another name."""
    cloud = Kalki()
    with Server(*LOCAL, env=HURRY) as s:
        s3, b = s.s3, "locked"
        tier(s, cloud)
        s3.create_bucket(Bucket=b, ObjectLockEnabledForBucket=True)
        data, end = os.urandom(200 * KB), datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(seconds=25)
        a = s3.put_object(Bucket=b, Key="k", Body=data, ObjectLockMode="COMPLIANCE", ObjectLockRetainUntilDate=end)["VersionId"]
        h = s3.put_object(Bucket=b, Key="held", Body=data, ObjectLockLegalHoldStatus="ON")["VersionId"]
        give(s, b, rule())
        moved(s, b, "k", "held")
        r = s3.head_object(Bucket=b, Key="k")
        assert r["ObjectLockMode"] == "COMPLIANCE" and abs((r["ObjectLockRetainUntilDate"] - end).total_seconds()) < 1 and s3.head_object(Bucket=b, Key="held")["ObjectLockLegalHoldStatus"] == "ON"
        # a rule, a job and a program that would delete the versions leave them, and what they need there
        id = s.db.admin.command("manageFileJobs", "create", kind="expire", bucket=b)["id"]
        until(lambda: s.db.admin.command("manageFileJobs", "get", id=id)["job"]["state"] == "done", 20, "the job is done")
        give(s, b, rule("old", to=None, NoncurrentVersionExpiration={"NoncurrentDays": 1}))
        for k, v in [("k", a), ("held", h)]:
            assert code_of(lambda: s3.delete_object(Bucket=b, Key=k, VersionId=v, BypassGovernanceRetention=True)) == "AccessDenied"
        time.sleep(6)
        assert datetime.datetime.now(datetime.timezone.utc) < end, "too slow to say anything"
        assert content(s, b, "k", VersionId=a) == content(s, b, "held", VersionId=h) == data and len(cloud.names()) == 2
        # when the lock has ended the rule deletes it, here and there
        until(lambda: len(cloud.names()) == 1, 60, "the one whose lock has ended is gone there")
        assert code_of(lambda: s3.get_object(Bucket=b, Key="k", VersionId=a)) == "NoSuchVersion" and content(s, b, "held", VersionId=h) == data
        s3.create_bucket(Bucket="open")
        s3.put_object(Bucket="open", Key="a.csv", Body=b"n,x\n" + b"".join(b"%d,%s\n" % (n, b"y" * 90) for n in range(3000)))
        give(s, "open", rule())
        moved(s, "open", "a.csv")
        s3.rename_object(Bucket="open", Key="b.csv", RenameSource="/open/a.csv")
        assert classes(s, "open") == {"b.csv": "COLD"}
        r = s3.select_object_content(Bucket="open", Key="b.csv", Expression="SELECT s.n FROM S3Object s WHERE CAST(s.n AS INT) > 2997", ExpressionType="SQL", InputSerialization={"CSV": {"FileHeaderInfo": "USE"}}, OutputSerialization={"CSV": {}})
        assert b"".join(e["Records"]["Payload"] for e in r["Payload"] if "Records" in e) == b"2998\n2999\n"
        time.sleep(4)
        assert len(content(s, "open", "b.csv")) > 270 * KB, "the content went with the old name"
    cloud.end()
    return "locks hold there as here, and a moved file can be asked and get another name"


def elsewhere():
    """Live copies of a bucket, and SFTP: both get what was moved, and that it was moved is no change to be copied."""
    cloud = Kalki()
    sftp = free_port()
    with Server(*LOCAL, "--bucketCopiesTo", "127.0.0.1", "--sftp", str(sftp), env=HURRY) as s, Server() as far:
        s3, b = s.s3, "near"
        tier(s, cloud)
        far.s3.create_bucket(Bucket="far")
        s3.create_bucket(Bucket=b)
        one, parts = os.urandom(300 * KB), [os.urandom(5 * MB), os.urandom(200 * KB)]
        s3.put_object(Bucket=b, Key="d/one", Body=one)
        up = s3.create_multipart_upload(Bucket=b, Key="d/parts")["UploadId"]
        done = [{"PartNumber": n, "ETag": s3.upload_part(Bucket=b, Key="d/parts", UploadId=up, PartNumber=n, Body=p)["ETag"]} for n, p in enumerate(parts, 1)]
        s3.complete_multipart_upload(Bucket=b, Key="d/parts", UploadId=up, MultipartUpload={"Parts": done})
        give(s, b, rule())
        moved(s, b, "d/one", "d/parts")
        copies = lambda what, **more: s.db.admin.command("manageBucketCopies", what, bucket=b, **more)
        copies("create", url=f"http://127.0.0.1:{far.s3_port}", to="far", accessKey=far.key, secretKey=far.secret)
        same = lambda k: tried(lambda: far.s3.head_object(Bucket="far", Key=k)["ETag"]) == s3.head_object(Bucket=b, Key=k)["ETag"]
        until(lambda: same("d/one") and same("d/parts"), 40, "what has moved is copied")
        assert content(far, "far", "d/one") == one and content(far, "far", "d/parts") == b"".join(parts)
        s3.put_object(Bucket=b, Key="d/new", Body=one)
        until(lambda: same("d/new") and copies("list")["copies"][0]["waiting"] == 0, 40, "a new one is copied")
        sent = copies("list")["copies"][0]["sent"]
        moved(s, b, "d/new")
        time.sleep(3)
        assert copies("list")["copies"][0]["sent"] == sent, "the move was sent on"
        try:
            import paramiko
        except ImportError:
            return "live copies get what was moved (SFTP left out: no paramiko)"
        t = paramiko.Transport(("127.0.0.1", sftp))
        t.connect(username=s.key, password=s.secret)
        c = paramiko.SFTPClient.from_transport(t)
        read = lambda path: c.open(path, "rb").read()
        assert read(f"/{b}/d/parts") == b"".join(parts)
        # to a new name in the same bucket, and to another bucket, which takes a copy
        c.posix_rename(f"/{b}/d/new", f"/{b}/d/newer")
        s3.create_bucket(Bucket="other")
        c.rename(f"/{b}/d/one", "/other/one")
        with c.open(f"/{b}/d/newer", "ab") as f:
            f.write(b"more")
        t.close()
        time.sleep(4)   # (long enough for what no file needs to go there)
        assert content(s, "other", "one") == one and content(s, b, "d/newer") == one + b"more" and classes(s, "other") == {"one": "STANDARD"}
    cloud.end()
    return "live copies and SFTP get what was moved"


def tried(f):
    try:
        return f()
    except Exception:
        return None


def main():
    tests = {k.__name__.lower(): lambda k=k: with_cloud(k) for k in HERE} | {f.__name__: f for f in [settings, versions, away, wrong, cut, restored, together, elsewhere, members]}
    chosen = sys.argv[1:] or list(tests)
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        all = {n: pool.submit(tests[n]) for n in chosen}
        for n, f in all.items():
            print(f"{n}: {f.result()}", flush=True)
    print(f"cheaper storage: {len(all)} tests are ok, with {', '.join(k.__name__ for k in HERE)}")


main()

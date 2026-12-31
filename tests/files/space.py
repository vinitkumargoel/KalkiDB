"""Whether the space of deleted files comes back, and nothing else goes. Run: python3 tests/files/space.py [seconds] [seed]
Needs a debug build with --features tiny-segments: volumes of 4 MB, and an hour between two sweeps lasts seconds. The part with a full disk
needs root, for a small disk in memory, and is left out without."""
import glob, hashlib, os, random, shutil, subprocess, sys, tempfile, threading, time, urllib.request
from datetime import datetime, timedelta, timezone
from botocore.exceptions import BotoCoreError, ClientError
from bson import ObjectId
import pymongo
from server import DRIVES, Server

SECONDS, SEED = float(sys.argv[1]) if len(sys.argv) > 1 else 60, int(sys.argv[2]) if len(sys.argv) > 2 else random.randrange(1 << 30)
HURRY = {"KALKIDB_FILES_HURRY": "1"}
PLAIN = {"request_checksum_calculation": "when_required", "response_checksum_validation": "when_required"}
SIZES = [0, 10, 3000, 65536, 200_000, 1_500_000, 9_000_000]


KEY = "a2Fsa2lkYg" * 4


def key_file(d):
    with open(os.path.join(d, "key"), "w") as f:
        f.write(KEY)
    os.chmod(f.name, 0o600)
    return f.name


class Member(Server):
    """One of a replica set, which gets its user when there is a primary."""

    def start(self):
        try:
            super().start()
        except pymongo.errors.NotPrimaryError:
            pass

    def root(self, user=True):
        return pymongo.MongoClient("127.0.0.1", self.port, directConnection=True, **({"username": "root", "password": "root"} if user else {}))


def used(s):
    n = 0
    for f in glob.glob(s.dir + ("/drive*/*.part" if DRIVES else "/files/*")):
        try:
            n += os.path.getsize(f)
        except FileNotFoundError:
            pass   # freed just now
    return n // (2 if DRIVES else 1)   # (of four drives, two are to spare)


def configure(member, version, hosts):
    try:
        member.root().admin.command("replSetReconfig", {"_id": "rs", "version": version, "members": hosts}, force=True)
    except pymongo.errors.AutoReconnect:
        pass  # a change of roles ends connections


def until(f, what, limit=60):
    """Waits for it. `what` may be a function, as the reason may show only in the end."""
    end = time.time() + limit

    def now():
        try:
            return f()
        except (pymongo.errors.AutoReconnect, pymongo.errors.OperationFailure):
            return False

    while not now():
        assert time.time() < end, f"not in {limit} s: {what() if callable(what) else what}"
        time.sleep(0.3)


def md5(b):
    return hashlib.md5(b).hexdigest()


def content(s3, key):
    """The MD5 of a file, or None if there is none."""
    try:
        return md5(s3.get_object(Bucket="box", Key=key)["Body"].read())
    except ClientError as e:
        assert e.response["Error"]["Code"] == "NoSuchKey", (key, e)


def at_random():
    """Stores, replaces, deletes and reads files on several connections, and kills the server again and again."""
    print(f"seed {SEED}, {SECONDS:.0f} s")
    R, over, lock = random.Random(SEED), threading.Event(), threading.Lock()
    bad, count = [], dict.fromkeys(["stored", "deleted", "read", "kills"], 0)
    with Server(env=HURRY) as s:
        s.client(**PLAIN).create_bucket(Bucket="box")
        # what each key may hold: one value, or several after a request without an answer
        may = {}

        def client(n):
            r = random.Random(f"{SEED} {n}")
            s3 = s.client(**PLAIN, connect_timeout=2, read_timeout=20)
            while not over.is_set() and not bad:
                key = f"{n}/{r.randrange(12)}"
                what = r.choice(["store", "store", "delete", "read", "read"])
                try:
                    if what == "store":
                        b = r.randbytes(r.choice(SIZES))
                        may[key] = may.get(key, {None}) | {md5(b)}
                        s3.put_object(Bucket="box", Key=key, Body=b)
                        may[key] = {md5(b)}
                        name = "stored"
                    elif what == "delete":
                        may[key] = may.get(key, {None}) | {None}
                        s3.delete_object(Bucket="box", Key=key)
                        may[key] = {None}
                        name = "deleted"
                    else:
                        got = content(s3, key)
                        if got not in may.get(key, {None}):
                            bad.append(f"{key} has a content that it never had, or none: {got} and not {may.get(key)}")
                        may[key] = {got}
                        name = "read"
                    with lock:
                        count[name] += 1
                except (BotoCoreError, OSError):
                    time.sleep(0.1)  # it was killed
                except Exception as e:
                    # the server is starting, or was killed in the middle of an answer
                    if not down.is_set():
                        bad.append(f"{what} {key}: {e!r}")
                    time.sleep(0.1)

        down = threading.Event()
        # files that nobody touches again, among those that come and go
        rest = {f"rest/{i}": R.randbytes(R.choice(SIZES)) for i in range(20)}
        [s.s3.put_object(Bucket="box", Key=k, Body=b) for k, b in rest.items()]
        clients = [threading.Thread(target=client, args=(n,)) for n in range(6)]
        [c.start() for c in clients]
        end = time.time() + SECONDS
        while time.time() < end and not bad:
            time.sleep(R.uniform(0.5, 9))
            down.set()
            s.stop(kill=True)
            s.start()
            count["kills"] += 1
            time.sleep(0.5)
            down.clear()
        over.set()
        [c.join() for c in clients]
        assert not bad, bad
        s3 = s.client(**PLAIN)

        def check():
            for k, b in rest.items():
                assert content(s3, k) == md5(b), k
            for k, v in may.items():
                got = content(s3, k)
                assert got in v, f"{k}: {got} and not {v}"
                may[k] = {got}

        check()
        live = lambda: sum(o["n"] for o in s.db.kalkidb_files.objects.find({}, {"n": 1}))
        # nothing is left over after the sweep, and volumes are more than half full
        until(lambda: used(s) < 2.1 * live() + 9_000_000, f"the space comes back: {used(s)} bytes are used")
        time.sleep(15)
        check()
        for k in [*rest, *may]:
            s3.delete_object(Bucket="box", Key=k)
        until(lambda: used(s) < 1000, "all is gone")   # (a volume that was only begun when the server was killed takes the next file)
        print("at random:", count)


def in_doubt():
    """Leftovers go, but nothing does when the cards can't be read, and uploads that nobody ends are given up."""
    # (only members of its set may change what the server keeps, and they sign in with the key file)
    d = tempfile.mkdtemp(prefix="kalkidb-key-")
    with Server("--keyFile", key_file(d), env=HURRY) as s:
        db = pymongo.MongoClient("127.0.0.1", s.port, username="__system", password=KEY, authSource="local", directConnection=True)
        files, log = db.kalkidb_files, lambda: open(os.path.join(s.dir, "out.log")).read()
        s3 = s.client(**PLAIN)
        s3.create_bucket(Bucket="box")
        whole = {str(i): os.urandom(400_000) for i in range(30)}
        [s3.put_object(Bucket="box", Key=k, Body=b) for k, b in whole.items()]
        check = lambda: [None for k, b in whole.items() if content(s3, k) != md5(b)] == [] or sys.exit("a file is gone")
        # a card that goes without its content being told: only the sweep finds that
        for k in list(whole)[:20]:
            files.objects.delete_one({"b": "box", "k": k})
            del whole[k]
        full = used(s)
        until(lambda: used(s) < full * 0.6, "what is left over goes")
        check()
        # an upload in parts that began eight days ago, and one from yesterday
        uploads = {}
        for age in (8, 1):
            k, b = f"{age} days", os.urandom(2_000_000)
            u = s3.create_multipart_upload(Bucket="box", Key=k)["UploadId"]
            etag = s3.upload_part(Bucket="box", Key=k, UploadId=u, PartNumber=1, Body=b)["ETag"]
            files.uploads.update_one({"k": k}, {"$set": {"at": datetime.now(timezone.utc) - timedelta(days=age)}})
            uploads[k] = b, {"UploadId": u, "MultipartUpload": {"Parts": [{"PartNumber": 1, "ETag": etag}]}}
        # (a crash can leave this)
        files.parts.insert_one({"u": ObjectId(), "n": 1, "z": 0, "e": "", "at": datetime.now(timezone.utc), "c": []})
        until(lambda: files.uploads.count_documents({}) == 1 and files.parts.count_documents({}) == 1, lambda: "an old upload is given up: " + log()[-600:])
        time.sleep(16)
        whole["1 days"], end = uploads["1 days"]
        s3.complete_multipart_upload(Bucket="box", Key="1 days", **end)
        check()
        # a document of which nobody knows what it needs, and an _id of another type
        files.objects.delete_one({"b": "box", "k": "0"})
        files.objects.insert_one({"_id": "odd", "b": "box", "k": "odd"})
        until(lambda: "can't be read, so no file is deleted" in log(), "it says that a card can't be read")
        files.objects.delete_one({"_id": "odd"})
        for i, k in zip(("a string", 5, {"a": 1}), whole):
            c = files.objects.find_one_and_delete({"b": "box", "k": k})
            files.objects.insert_one({**c, "_id": i})
        time.sleep(16)
        check()
        # without the collections nothing is known
        files.objects.rename("elsewhere")
        until(lambda: "lacks its collections" in log(), "it says that the cards are missing")
        time.sleep(16)
        files.elsewhere.rename("objects")
        check()
        print("in doubt: ok")
    shutil.rmtree(d)


def full_disk():
    """A full disk refuses uploads and nothing else, and takes them again after files were deleted, without a restart."""
    d = tempfile.mkdtemp(prefix="kalkidb-small-")
    if subprocess.run(["mount", "-t", "tmpfs", "-o", "size=120m", "none", d], capture_output=True).returncode:
        return print("full disk: left out, no right to mount one")
    try:
        with Server(dir=d, env=HURRY) as s:
            s3 = s.client(**PLAIN)
            s3.create_bucket(Bucket="box")
            files = {}

            def fill():
                for i in range(10_000):
                    b = os.urandom(random.choice([20_000, 700_000]))
                    try:
                        s3.put_object(Bucket="box", Key=f"{len(files)} {i}", Body=b)
                        files[f"{len(files)} {i}"] = md5(b)
                    except ClientError as e:
                        assert e.response["Error"]["Code"] == "InsufficientStorage", e
                        return
                sys.exit("the disk never got full")

            for turn in range(3):
                fill()
                s.db.t.c.insert_many([{"x": "y" * 1000} for _ in range(500)])
                assert all(content(s3, k) == v for k, v in files.items())
                # (each second one, so that no volume is empty)
                before = len(files)
                for k in list(files)[turn % 2 :: 2] + list(files)[-3:]:
                    s3.delete_object(Bucket="box", Key=k)
                    files.pop(k, None)

                def again():
                    try:
                        s3.put_object(Bucket="box", Key="again", Body=b"x" * 3_000_000)
                        return True
                    except ClientError:
                        return False

                until(again, f"uploads work again: {used(s)} bytes for {sum(o['n'] for o in s.db.kalkidb_files.objects.find())}\n" + subprocess.run(f"df -k {d}; ls -la {d} {d}/files; tail -5 {d}/out.log", shell=True, capture_output=True, text=True).stdout, 25)
                s3.delete_object(Bucket="box", Key="again")
                time.sleep(3)
                n = len(files)
                assert all(content(s3, k) == v for k, v in files.items())
                print(f"full disk: refused with {before} files, {n} after deleting")
            assert s.db.t.c.count_documents({}) == 1500
            s.stop(kill=True)
            s.start()
            assert all(content(s.s3, k) == v for k, v in files.items())
    finally:
        subprocess.run(["umount", "-l", d])
        os.rmdir(d)


def members():
    """A secondary frees what the primary's files no longer need, and no more."""
    d = tempfile.mkdtemp(prefix="kalkidb-key-")
    key = key_file(d)
    one, two = [Member("--replSet", "rs", "--keyFile", key, env=HURRY) for _ in range(2)]
    try:
        hosts = [{"_id": i, "host": f"127.0.0.1:{s.port}", "priority": 2 - i} for i, s in enumerate((one, two))]
        first = one.root(user=False)
        first.admin.command("replSetInitiate", {"_id": "rs", "members": hosts[:1]})
        until(lambda: first.admin.command("hello")["isWritablePrimary"], "there is a primary")
        first.admin.command("createUser", "root", pwd="root", roles=["root"])
        s3 = one.client(**PLAIN)
        s3.create_bucket(Bucket="box")
        files = {str(i): os.urandom(300_000) for i in range(60)}
        [s3.put_object(Bucket="box", Key=k, Body=b) for k, b in files.items()]
        configure(one, 2, hosts)
        state = lambda s: s.root().admin.command("replSetGetStatus")["myState"]
        until(lambda: state(two) == 2 and used(two) > 60 * 300_000, "the second one has all files")
        full = used(two)
        time.sleep(16)
        assert used(two) == full, "a secondary has deleted files that are needed"
        until(lambda: state(one) == 1, "the first one is the primary")
        for k in list(files)[10:]:
            s3.delete_object(Bucket="box", Key=k)
            del files[k]
        until(lambda: max(used(one), used(two)) < full * 0.5, "both have freed the space")
        # without the other one there is no majority: nothing goes on, and nothing is lost
        configure(one, 9, [hosts[0], {**hosts[1], "priority": 5}])
        until(lambda: state(two) == 1, "the second one is the primary")
        assert all(content(two.client(**PLAIN), k) == md5(b) for k, b in files.items()), "a file is gone"
        one.stop(kill=True)
        time.sleep(30)
        one.start()
        until(lambda: state(two) == 1, "it is the primary again")
        assert all(content(two.client(**PLAIN), k) == md5(b) for k, b in files.items()), "a file is gone"
        print("members: ok")
    finally:
        [(s.stop(kill=True), shutil.rmtree(s.dir)) for s in (one, two)]
        shutil.rmtree(d)


if __name__ == "__main__":
    at_random()
    in_doubt()
    full_disk()
    members()
    print("ok")

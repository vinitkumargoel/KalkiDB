"""Who may do what, where the features meet: limited keys, temporary keys, locked files, questions to files (S3 Select), functions that change
files as they are read, events. No feature may be a way around another one. And locks on three members whose primary dies again and again.
Run: python3 tests/files/gates.py [alone] [members]"""
import datetime, json, os, random, shutil, sys, tempfile, threading, time
from concurrent.futures import ThreadPoolExecutor
import pymongo, urllib3
from botocore.exceptions import BotoCoreError, ClientError
from pymongo.errors import PyMongoError
PARTS = sys.argv[1:] or ["alone", "members"]
sys.argv = sys.argv[:1]
from lab import code_of, refused, until
from locks import FAR, bucket, hold, put, retain, there
from server import Server
from temporary import assume, client, policy, status

BYPASS = {"BypassGovernanceRetention": True}
SQL = dict(Expression="SELECT * FROM S3Object", ExpressionType="SQL", InputSerialization={"CSV": {}}, OutputSerialization={"CSV": {}})
WEB = urllib3.PoolManager(retries=False)


def asks(c, b, k, **more):
    """What S3 Select gives of a file."""
    return b"".join(e["Records"]["Payload"] for e in c.select_object_content(Bucket=b, Key=k, **SQL, **more)["Payload"] if "Records" in e)


def changed(c, b, k, **more):
    """The file as a function makes it, by a link."""
    def add(request, **_):
        request.url += ("&" if "?" in request.url else "?") + "lambdaArn=arn%3Aminio%3As3-object-lambda%3A%3Aup%3Awebhook"
    c.meta.events.register("before-sign.s3.GetObject", add)
    try:
        url = c.generate_presigned_url("get_object", Params={"Bucket": b, "Key": k, **more})
    finally:
        c.meta.events.unregister("before-sign.s3.GetObject", add)
    r = WEB.request("GET", url)
    return r.status, r.data


def statement(*actions, on="*", effect="Allow", **more):
    return {"Effect": effect, "Action": list(actions), "Resource": [f"arn:aws:s3:::{o}" for o in ([on] if isinstance(on, str) else on)], **more}


def with_policies(s, **all):
    """A key for each of these policies."""
    o = {}
    for name, said in all.items():
        s.db.admin.command("manageS3Access", "setPolicy", name=name, policy=json.dumps({"Version": "2012-10-17", "Statement": said}))
        r = s.db.admin.command("manageS3Keys", "create", label=name, policies=[name])
        o[name] = (r["id"], r["secret"])
    return o


def locks_and_keys(s):
    """Only who has the right to pass by a lock can, whatever way the key was limited, and nobody passes by a firm one."""
    b = bucket(s.s3, "gate")
    every = s.new_key([{"bucket": b, "level": "manage"}])
    gone = ("s3:GetObject", "s3:DeleteObject", "s3:DeleteObjectVersion")
    who = with_policies(s, ends=[statement(*gone, on=b + "/*")], passes=[statement(*gone, "s3:BypassGovernanceRetention", on=b + "/in/*")],
                        denied=[statement("s3:*"), statement("s3:BypassGovernanceRetention", "s3:PutObjectLegalHold", "s3:PutBucketObjectLockConfiguration", effect="Deny")])
    may_not = {"write": s.client(*s.new_key([{"bucket": b, "level": "write"}])), "ends": s.client(*who["ends"]), "denied": s.client(*who["denied"]), "temporary, for this alone": client(s, assume(s, every, Policy=policy(*gone, on=b + "/*"))),
               "temporary, of a parent that is denied it": client(s, assume(s, who["denied"], Policy=policy("s3:*"))), "temporary, for another folder": client(s, assume(s, every, Policy=policy("s3:*", on=b + "/out/*")))}
    many = lambda c, k, v, **more: [e["Code"] for e in c.delete_objects(Bucket=b, Delete={"Objects": [{"Key": k, "VersionId": v}]}, **more).get("Errors", [])]
    for name, c in may_not.items():
        soft, firm, held = (put(s.s3, b, "in/a", mode) for mode in ("GOVERNANCE", "COMPLIANCE", None))
        hold(s.s3, b, "in/a", held, True)
        for v in (soft, firm, held):
            for more in ({}, BYPASS):
                refused(lambda: c.delete_object(Bucket=b, Key="in/a", VersionId=v, **more), "AccessDenied")
                assert many(c, "in/a", v, **more) == ["AccessDenied"], (name, more)
            there(s.s3, b, "in/a", v)
        refused(lambda: retain(c, b, "in/a", soft, None, None, **BYPASS), "AccessDenied")
        refused(lambda: retain(c, b, "in/a", soft, "GOVERNANCE", FAR - datetime.timedelta(days=9), **BYPASS), "AccessDenied")
        refused(lambda: hold(c, b, "in/a", held, False), "AccessDenied")
        refused(lambda: c.put_object_lock_configuration(Bucket=b, ObjectLockConfiguration={"ObjectLockEnabled": "Enabled"}), "AccessDenied")
        refused(lambda: c.put_bucket_versioning(Bucket=b, VersioningConfiguration={"Status": "Suspended"}), "AccessDenied", "InvalidBucketState")
        refused(lambda: c.delete_bucket(Bucket=b), "AccessDenied", "BucketNotEmpty")
    # the one with the right does it in its folder only, and only if it says so
    for c in (s.client(*who["passes"]), client(s, assume(s, who["passes"]))):
        soft, firm, out = put(s.s3, b, "in/a", "GOVERNANCE"), put(s.s3, b, "in/a", "COMPLIANCE"), put(s.s3, b, "out/a", "GOVERNANCE")
        refused(lambda: c.delete_object(Bucket=b, Key="in/a", VersionId=soft), "AccessDenied")
        refused(lambda: c.delete_object(Bucket=b, Key="out/a", VersionId=out, **BYPASS), "AccessDenied")
        refused(lambda: c.delete_object(Bucket=b, Key="in/a", VersionId=firm, **BYPASS), "AccessDenied")
        c.delete_object(Bucket=b, Key="in/a", VersionId=soft, **BYPASS)
        refused(lambda: s.s3.head_object(Bucket=b, Key="in/a", VersionId=soft), "404", "NoSuchVersion")
    # who only uploads can neither lock nor hold, nor undo it by storing over it
    r = with_policies(s, uploads=[statement("s3:PutObject", on=b + "/*")])["uploads"]
    for c in (s.client(*r), client(s, assume(s, r))):
        c.put_object(Bucket=b, Key="in/a", Body=b"new")
        refused(lambda: put(c, b, "in/a", "GOVERNANCE"), "AccessDenied")
        refused(lambda: put(c, b, "in/a", held=True), "AccessDenied")
        refused(lambda: c.create_multipart_upload(Bucket=b, Key="in/a", ObjectLockMode="GOVERNANCE", ObjectLockRetainUntilDate=FAR), "AccessDenied")
        refused(lambda: c.copy_object(Bucket=b, Key="in/b", CopySource=f"{b}/in/a"), "AccessDenied")
        form = c.generate_presigned_post(b, "in/form", Fields={"x-amz-object-lock-legal-hold": "ON"}, Conditions=[{"x-amz-object-lock-legal-hold": "ON"}])
        assert WEB.request("POST", form["url"], fields={**form["fields"], "file": ("a", b"x")}).status == 403
        there(s.s3, b, "in/a", firm)
    # a new name would take a locked file away
    s.s3.put_object(Bucket=b, Key="in/name", Body=b"abc")
    v = put(s.s3, b, "in/name", "GOVERNANCE")
    code_of(lambda: s.s3.rename_object(Bucket=b, Key="in/other", RenameSource="in/name"))
    there(s.s3, b, "in/name", v)


def ways_to_read(s, f):
    """Whoever may not read a file gets it neither by a question, nor by a function, nor by a copy or a new name."""
    b = "read"
    s.s3.create_bucket(Bucket=b)
    s.s3.put_bucket_versioning(Bucket=b, VersioningConfiguration={"Status": "Enabled"})
    old = s.s3.put_object(Bucket=b, Key="secret/a", Body=b"old,1\n")["VersionId"]
    s.s3.put_object(Bucket=b, Key="secret/a", Body=b"new,2\n")
    mine = s.s3.put_object(Bucket=b, Key="in/a", Body=b"mine,3\n")["VersionId"]
    s.s3.put_object(Bucket=b, Key="in/a", Body=b"mine,4\n")
    folder = s.new_key([{"bucket": b, "folder": "in/", "level": "write"}])
    keys = with_policies(s, now=[statement("s3:GetObject", "s3:PutObject", on=b + "/in/*")], all_but=[statement("s3:*"), statement("s3:Get*", on=b + "/secret/*", effect="Deny")], stores=[statement("s3:PutObject", "s3:ListBucket", on=[b, b + "/*"])])
    full = s.new_key([{"bucket": b, "level": "manage"}])
    limited = {"a folder": s.client(*folder), "a policy": s.client(*keys["now"]), "all but this": s.client(*keys["all_but"]), "only stores": s.client(*keys["stores"]), "temporary": client(s, assume(s, full, Policy=policy("s3:*", on=b + "/in/*"))),
               "temporary, of a folder": client(s, assume(s, folder, Policy=policy("s3:*")))}
    n = len(f.asked)
    for name, c in limited.items():
        for more in ({}, {"VersionId": old}):
            refused(lambda: c.get_object(Bucket=b, Key="secret/a", **more), "AccessDenied")
            assert changed(c, b, "secret/a", **more)[0] == 403, name
            refused(lambda: c.copy_object(Bucket=b, Key="in/copy", CopySource={"Bucket": b, "Key": "secret/a", **more}), "AccessDenied")
        refused(lambda: asks(c, b, "secret/a"), "AccessDenied")
        refused(lambda: c.head_object(Bucket=b, Key="secret/a"), "403", "AccessDenied")
        refused(lambda: c.get_object_attributes(Bucket=b, Key="secret/a", ObjectAttributes=["ETag"]), "AccessDenied")
        up = code_of(lambda: c.upload_part_copy(Bucket=b, Key="in/parts", UploadId=c.create_multipart_upload(Bucket=b, Key="in/parts")["UploadId"], PartNumber=1, CopySource=f"{b}/secret/a"))
        assert up == "AccessDenied", (name, up)
    assert len(f.asked) == n, "a function was asked for a file that the reader may not have"
    # (only a bucket without versions gives new names)
    s.s3.create_bucket(Bucket="names")
    s.s3.put_object(Bucket="names", Key="secret/a", Body=b"x")
    for who in (s.new_key([{"bucket": "names", "folder": "in/", "level": "write"}]), with_policies(s, names=[statement("s3:PutObject", "s3:DeleteObject", on="names/*")])["names"]):
        for c in (s.client(*who), client(s, assume(s, who))):
            refused(lambda: c.rename_object(Bucket="names", Key="in/a", RenameSource="secret/a"), "AccessDenied")
    # what each may read it reads in all ways, also with a key that ends by itself
    for name in ("a folder", "a policy", "temporary", "temporary, of a folder"):
        c = limited[name]
        assert asks(c, b, "in/a") == b"mine,4\n" and changed(c, b, "in/a") == (200, b"MINE,4\n"), (name, changed(c, b, "in/a"))
    # GetObject is not GetObjectVersion
    c = limited["a policy"]
    refused(lambda: c.get_object(Bucket=b, Key="in/a", VersionId=mine), "AccessDenied")
    assert changed(c, b, "in/a", VersionId=mine)[0] == 403
    assert changed(limited["a folder"], b, "in/a", VersionId=mine) == (200, b"MINE,3\n")
    # a list, and where the bucket sends its events, are for others
    for name in ("a folder", "temporary", "temporary, of a folder"):
        for list in ("list_objects_v2", "list_object_versions", "list_multipart_uploads"):
            refused(lambda: getattr(limited[name], list)(Bucket=b), "AccessDenied")
        refused(lambda: limited[name].put_bucket_notification_configuration(Bucket=b, NotificationConfiguration={}), "AccessDenied")
        refused(lambda: limited[name].put_bucket_policy(Bucket=b, Policy=json.dumps({"Statement": [{"Effect": "Allow", "Principal": "*", "Action": "s3:GetObject", "Resource": f"arn:aws:s3:::{b}/*"}]})), "AccessDenied")


def keys_that_end(s, f):
    """The moment a key is stopped or gets less, all that came from it has less too."""
    b = "ends"
    s.s3.create_bucket(Bucket=b)
    s.s3.put_object(Bucket=b, Key="a", Body=b"x\n")
    who = s.new_key([{"bucket": b, "level": "read"}])
    c = client(s, assume(s, who))
    link = c.generate_presigned_url("get_object", Params={"Bucket": b, "Key": "a"})
    ways = [lambda: status(link)[0] == 200, lambda: changed(c, b, "a")[0] == 200, lambda: code_of(lambda: asks(c, b, "a")) is None, lambda: code_of(lambda: c.get_object(Bucket=b, Key="a")) is None]
    change = lambda **more: s.db.admin.command("manageS3Keys", "update", id=who[0], **more)
    for more, back in (({"stopped": True}, {"stopped": False}), ({"access": [{"bucket": "read", "level": "read"}]}, {"access": [{"bucket": b, "level": "read"}]}), ({"from": ["10.9.8.7"]}, {"from": []})):
        assert [w() for w in ways] == [True] * 4, more
        change(**more)
        assert [w() for w in ways] == [False] * 4, more
        change(**back)
    s.db.admin.command("manageS3Keys", "delete", id=who[0])
    assert [w() for w in ways] == [False] * 4


def alone():
    from functions import Program
    f = Program()
    with Server("--fileEventsTo", "127.0.0.1") as s:
        f.secret = s.db.admin.command("manageFileFunctions", "create", name="up", url=f.url)["secret"]
        for part in (locks_and_keys, lambda s: ways_to_read(s, f), lambda s: keys_that_end(s, f)):
            part(s)
    print("ok  one server")


def members():
    """A lock that was confirmed holds on each member, whoever is primary, and a key without the right never ends one."""
    home = tempfile.mkdtemp(prefix="kalkidb-gates-")
    all, stop = [], threading.Event()
    env = {"KALKIDB_FILES_HURRY": "1"}
    try:
        for i in range(3):
            os.mkdir(f"{home}/{i}")
            all.append(Server("--replSet", "rs", dir=f"{home}/{i}", inside=True, env=env))
        hosts = [{"_id": i, "host": f"127.0.0.1:{s.port}"} for i, s in enumerate(all)]
        all[0].inside.admin.command("replSetInitiate", {"_id": "rs", "members": hosts, "settings": {"electionTimeoutMillis": 1500, "heartbeatIntervalMillis": 200}})

        def primary():
            def look():
                for s in all:
                    try:
                        if s.process.poll() is None and s.inside.admin.command("hello")["isWritablePrimary"]:
                            return s
                    except PyMongoError:
                        pass
            return until(look, 60, "a primary")

        def sure(f, *errors):
            """Until it is done: a new primary refuses for a moment."""
            def once():
                try:
                    return [f()]
                except (BotoCoreError, ClientError, PyMongoError, *errors):
                    return None
            return until(once, 60, "it is done")[0]
        sure(lambda: primary().inside.admin.command("createUser", "root", pwd="root", roles=["root"]))
        every, writes = sure(lambda: primary().new_key()), sure(lambda: primary().new_key([{"bucket": "locks", "level": "write"}]))
        sure(lambda: primary().client(*every).create_bucket(Bucket="locks", ObjectLockEnabledForBucket=True))
        kept, seen, wrong, lock = {}, [0, 0], [], threading.Lock()

        def works(n):
            r = random.Random(n)
            while not stop.is_set():
                try:
                    p = primary()
                    if stop.is_set():
                        return
                    c, w = p.client(*every, connect_timeout=2, read_timeout=20), p.client(*writes, connect_timeout=2, read_timeout=20)
                    for _ in range(20):
                        k, mode = f"{n}/{r.randrange(5)}", r.choice(["GOVERNANCE", "COMPLIANCE", None, "later"])
                        body = str(r.random()).encode()
                        v = put(w if mode in ("GOVERNANCE", "COMPLIANCE") else c, "locks", k, mode if mode != "later" else None, held=mode is None, body=body)
                        if mode == "later":
                            retain(w, "locks", k, v, "COMPLIANCE", FAR)
                        with lock:
                            kept[k, v] = (body, mode)
                            (k, v), (_, mode) = r.choice(list(kept.items()))
                        # who tries to end one: without the right, without the word, or a firm one with both
                        for who, more in ((w, BYPASS), (w, {}), (c, {}), (c, BYPASS)):
                            if who is c and more and mode == "GOVERNANCE":
                                continue
                            got = code_of(lambda: who.delete_object(Bucket="locks", Key=k, VersionId=v, **more))
                            seen[0] += got == "AccessDenied"
                            if got is None:
                                wrong.append((k, v, mode))
                        code_of(lambda: w.delete_object(Bucket="locks", Key=k))
                except (BotoCoreError, ClientError, PyMongoError, AssertionError, OSError):
                    time.sleep(.1)
        with ThreadPoolExecutor(3) as pool:
            jobs = [pool.submit(works, n) for n in range(3)]
            try:
                for i in range(4):
                    time.sleep(3)
                    p = primary()
                    if i == 1:
                        # (a change without a crash)
                        try:
                            p.inside.admin.command("replSetStepDown", 5, force=True)
                        except PyMongoError:
                            pass
                        until(lambda: primary() is not p, 60, "another primary")
                    else:
                        p.stop(kill=True)
                        until(lambda: primary() is not p, 60, "another primary")
                        time.sleep(1)
                        p.start()
                    seen[1] += 1
                time.sleep(2)
            finally:
                stop.set()
            [j.result(90) for j in jobs]
        assert not wrong, wrong[:5]
        assert len(kept) > 50 and seen[0] > 100, (len(kept), seen)
        # each is there with its lock, on every member
        for i, s in enumerate(all):
            c = s.client(*every)
            until(lambda: code_of(lambda: c.head_bucket(Bucket="locks")) is None, 60, "the member has the newest files")
            for (k, v), (body, mode) in kept.items():
                until(lambda: code_of(lambda: c.head_object(Bucket="locks", Key=k, VersionId=v)) is None, 30, f"{k} {v} on member {i}")
                r = c.get_object(Bucket="locks", Key=k, VersionId=v)
                want = (None, "ON") if mode is None else ("COMPLIANCE" if mode == "later" else mode, None)
                assert r["Body"].read() == body and (r.get("ObjectLockMode"), r.get("ObjectLockLegalHoldStatus")) == want, (i, k, v, mode, r)
        # and each member as the primary refuses
        for s in all:
            p = primary()
            if p is not s:
                until(lambda: code_of_command(s, "replSetStepUp") is None and primary() is s, 60, "this one is primary")
            for (k, v), (_, mode) in random.sample(list(kept.items()), 20):
                more = {} if mode == "GOVERNANCE" else BYPASS
                until(lambda: code_of(lambda: s.client(*every).delete_object(Bucket="locks", Key=k, VersionId=v, **more)) == "AccessDenied", 30, "it is refused")
                there(s.client(*every), "locks", k, v, kept[k, v][0])
        print(f"ok  three members: {len(kept)} locked versions are whole on each after {seen[1]} changes of the primary, {seen[0]} tries to end one refused")
    finally:
        stop.set()
        for s in all:
            s.stop(kill=True)
        shutil.rmtree(home, ignore_errors=True)


def code_of_command(s, name):
    try:
        s.inside.admin.command(name, 1)
    except PyMongoError as e:
        time.sleep(.5)
        return e
    return None


if __name__ == "__main__":
    [globals()[p]() for p in PARTS]
    print("ok")

"""Who may do what, where the features meet: limited keys, temporary keys, locked files, questions to files (S3 Select), functions that change
files as they are read, events, live copies on another server, SFTP, files moved to cheaper storage, jobs. No feature may be a way around another one. And locks on three members whose primary dies again and again.
Run: python3 tests/files/gates.py [alone] [copied] [sftp] [moved] [members]
The part sftp needs paramiko, and is left out without it."""
import datetime, json, os, random, shutil, sys, tempfile, threading, time
from concurrent.futures import ThreadPoolExecutor
import pymongo, urllib3
from botocore.exceptions import BotoCoreError, ClientError
from pymongo.errors import PyMongoError
PARTS = sys.argv[1:] or ["alone", "copied", "sftp", "moved", "members"]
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


def copied():
    """Only a key with that right says that a change is a copy itself, which is then not copied on. And a limited key reaches no settings."""
    from copies import OPEN, copy_to, settled
    from copies import there as reads
    head = {"x-kalkidb-replica": "1"}

    def says(c, *actions):
        for a in actions:
            c.meta.events.register(f"before-sign.s3.{a}", lambda request, **_: [request.headers.add_header(k, v) for k, v in head.items()])
        return c
    with Server(*OPEN) as a, Server() as b:
        a.s3.create_bucket(Bucket="near")
        b.s3.create_bucket(Bucket="far")
        copy_to(a, b, "near", "far", deletes=True)
        a.s3.put_object(Bucket="near", Key="in/a", Body=b"1")
        limited = with_policies(a, some=[statement("s3:PutObject", "s3:DeleteObject", "s3:GetObject", on="near/*")])["some"]
        acts = ("PutObject", "DeleteObject", "DeleteObjects", "CreateMultipartUpload")
        for who in (limited, a.new_key([{"bucket": "near", "can": ["upload"]}])):
            for c in (a.client(*who), client(a, assume(a, who))):
                c.put_object(Bucket="near", Key="in/b", Body=b"2")
                c = says(c, *acts)
                refused(lambda: c.put_object(Bucket="near", Key="in/a", Body=b"9"), "AccessDenied")
                refused(lambda: c.delete_object(Bucket="near", Key="in/a"), "AccessDenied")
                refused(lambda: c.create_multipart_upload(Bucket="near", Key="in/a"), "AccessDenied")
                assert code_of(lambda: c.delete_objects(Bucket="near", Delete={"Objects": [{"Key": "in/a"}]})) == "AccessDenied"
                refused(lambda: c.get_bucket_replication(Bucket="near"), "AccessDenied")
                refused(lambda: c.delete_bucket_replication(Bucket="near"), "AccessDenied")
        # a link and a form are used by someone else, who can't say it either
        link = a.s3.generate_presigned_url("put_object", Params={"Bucket": "near", "Key": "in/link"})
        assert WEB.request("PUT", link, body=b"3", headers=head).status == 403
        assert WEB.request("PUT", link, body=b"3").status == 200
        form = a.s3.generate_presigned_post("near", "in/form")
        assert WEB.request("POST", form["url"], fields={**form["fields"], "file": ("a", b"4")}, headers=head).status == 204
        settled(a, "near")
        assert [reads(b.s3, "far", f"in/{k}") for k in ("a", "b", "link", "form")] == [b"1", b"2", b"3", b"4"]
        # the key that copies has it
        c = says(a.client(*a.new_key([{"bucket": "near", "level": "write"}])), "PutObject")
        c.put_object(Bucket="near", Key="in/replica", Body=b"5")
        a.s3.put_object(Bucket="near", Key="in/last", Body=b"6")
        settled(a, "near")
        assert reads(b.s3, "far", "in/replica") is None and reads(b.s3, "far", "in/last") == b"6"
    print("ok  copies on another server")


def sftp():
    """The same policies and locks hold there, what comes that way is copied and locked as over S3."""
    try:
        import paramiko  # noqa: F401
    except ImportError:
        return print("left out: sftp needs paramiko")
    from copies import OPEN, copy_to, settled
    from copies import there as reads
    import sftp as door
    no = door.refused
    a = door.Lab(*OPEN)
    try:
        with Server() as b:
            for s, n in ((a, "near"), (b, "far")):
                s.s3.create_bucket(Bucket=n, ObjectLockEnabledForBucket=True)
            copy_to(a, b, "near", "far")
            full = a.sftp()
            for k in ("in/a", "secret/a", "in/secret"):
                door.put(full, f"/near/{k}", b"1")
            put(a.s3, "near", "in/firm", "COMPLIANCE", body=b"firm")
            r = with_policies(a, some=[statement("s3:*", on=["near", "near/in/*"]), statement("s3:GetObject", on="near/in/secret", effect="Deny")], far_away=[statement("s3:*", Condition={"IpAddress": {"aws:SourceIp": "10.9.8.7"}})],
                              adds=[statement("s3:PutObject", on="near/in/*")])
            some = a.sftp(*r["some"])
            assert door.get(some, "/near/in/a") == b"1"
            no(door.get, some, "/near/in/secret")
            # (what one may not read may also look as if it were not there)
            for f in (lambda: door.get(some, "/near/secret/a"), lambda: door.put(some, "/near/secret/b", b"2"), lambda: some.remove("/near/secret/a"), lambda: some.posix_rename("/near/secret/a", "/near/in/b"), lambda: some.posix_rename("/near/in/a", "/near/secret/b"),
                      # (a copy or a new name would show it)
                      lambda: some.posix_rename("/near/in/secret", "/near/in/b")):
                try:
                    f()
                except (PermissionError, FileNotFoundError):
                    continue
                raise AssertionError("it was done")
            assert [door.get(full, f"/near/{k}") for k in ("in/a", "secret/a", "in/secret")] == [b"1"] * 3
            far = a.sftp(*r["far_away"])
            no(door.get, far, "/near/in/a")
            adds = a.sftp(*r["adds"])
            door.put(adds, "/near/in/new", b"3")
            no(door.get, adds, "/near/in/new")
            no(adds.remove, "/near/in/new")
            # a policy of the bucket holds for keys that may do everything
            a.s3.put_bucket_policy(Bucket="near", Policy=json.dumps({"Version": "2012-10-17", "Statement": [{**statement("s3:GetObject", on="near/in/a", effect="Deny"), "Principal": "*"}]}))
            no(door.get, full, "/near/in/a")
            a.s3.delete_bucket_policy(Bucket="near")
            assert door.get(full, "/near/in/a") == b"1"
            # a locked file is hidden at most, here and at the other server
            v = next(x["VersionId"] for x in a.s3.list_object_versions(Bucket="near", Prefix="in/firm")["Versions"])
            door.put(full, "/near/in/firm", b"over")
            full.remove("/near/in/firm")
            there(a.s3, "near", "in/firm", v, b"firm")
            settled(a, "near")
            assert reads(b.s3, "far", "in/new") == b"3" and reads(b.s3, "far", "in/a") == b"1"
    finally:
        a.stop()
    print("ok  SFTP")


def moved():
    """A file that was moved to cheaper storage is had in all ways by who may have it, and by nobody else. Jobs do no more than who made them."""
    from clouds import LOCAL, Kalki
    from functions import Program
    f, cloud = Program(), Kalki()
    try:
        with Server(*LOCAL, env={"KALKIDB_FILES_HURRY": "1"}) as s:
            admin = s.db.admin
            f.secret = admin.command("manageFileFunctions", "create", name="up", url=f.url)["secret"]
            admin.command("manageFileTiers", "create", name="COLD", **cloud.tier)
            s.s3.create_bucket(Bucket="cold", ObjectLockEnabledForBucket=True)
            body = b"abc,1\n" * 60_000
            firm, held = put(s.s3, "cold", "in/firm", "COMPLIANCE", body=body), put(s.s3, "cold", "in/held", held=True, body=body)
            s.s3.put_object(Bucket="cold", Key="in/free", Body=body)
            days = {"Rules": [{"ID": "r", "Filter": {"Prefix": ""}, "Status": "Enabled", "Transitions": [{"Days": 1, "StorageClass": "COLD"}]}]}
            full = s.new_key([{"bucket": "cold", "level": "manage"}])
            writes, out = s.new_key([{"bucket": "cold", "level": "write"}]), s.new_key([{"bucket": "cold", "folder": "out/", "level": "write"}])
            short = client(s, assume(s, full, Policy=policy("s3:GetObject", "s3:PutObject", on="cold/*")))
            for c in (s.client(*writes), short):
                refused(lambda: c.put_bucket_lifecycle_configuration(Bucket="cold", LifecycleConfiguration=days), "AccessDenied")
            s.s3.put_bucket_lifecycle_configuration(Bucket="cold", LifecycleConfiguration=days)
            until(lambda: all(o["StorageClass"] == "COLD" for o in s.s3.list_objects_v2(Bucket="cold")["Contents"]), 40, "all are moved")
            s.s3.delete_bucket_lifecycle(Bucket="cold")
            for c in (short, s.client(*full)):
                assert c.get_object(Bucket="cold", Key="in/free")["Body"].read() == body == asks(c, "cold", "in/free")
                assert changed(c, "cold", "in/free") == (200, body.upper())
            for c in (s.client(*out), client(s, assume(s, out))):
                refused(lambda: c.get_object(Bucket="cold", Key="in/free"), "AccessDenied")
                refused(lambda: asks(c, "cold", "in/free"), "AccessDenied")
                refused(lambda: c.copy_object(Bucket="cold", Key="out/a", CopySource="cold/in/free"), "AccessDenied")
                assert changed(c, "cold", "in/free")[0] == 403

            # jobs of a user who may only write: what is locked is hidden or gets a newer version, and stays
            admin.command("createUser", "u", pwd="u", roles=[])
            u = pymongo.MongoClient("127.0.0.1", s.port, username="u", password="u", directConnection=True).admin

            def job(**more):
                id = u.command("manageFileJobs", "create", bucket="cold", **more)["id"]
                look = lambda: admin.command("manageFileJobs", "get", id=id)
                until(lambda: look()["job"]["state"] in ("done", "failed"), 30, "the job ends")
                return look()
            for access in ([{"bucket": "cold", "folder": "out/", "level": "write"}], [{"bucket": "cold", "level": "read"}]):
                admin.command("manageS3Access", "setUser", user="u", access=access)
                for more in ({"kind": "expire", "prefix": "in/"}, {"kind": "copy", "prefix": "in/", "toPrefix": "out/"}):
                    try:
                        r = job(**more)
                    except PyMongoError as e:
                        assert e.code == 13, e
                        continue
                    assert r["job"]["done"] == 0, r
            assert [o["Key"] for o in s.s3.list_objects_v2(Bucket="cold")["Contents"]] == ["in/firm", "in/free", "in/held"]
            for name in ("manageFileTiers", "manageFileFunctions", "manageBucketCopies"):
                assert denied(lambda: u.command(name, "list")), name
            admin.command("manageS3Access", "setUser", user="u", access=[{"bucket": "cold", "level": "write"}])
            assert job(kind="copy", prefix="in/", toPrefix="out/")["job"]["done"] == 3
            assert job(kind="copy", prefix="out/", toPrefix="in/", replace=True)["job"]["done"] == 3
            assert job(kind="expire", prefix="")["job"]["done"] == 6 and "Contents" not in s.s3.list_objects_v2(Bucket="cold")
            for k, v in (("in/firm", firm), ("in/held", held)):
                refused(lambda: s.s3.delete_object(Bucket="cold", Key=k, VersionId=v, **BYPASS), "AccessDenied")
                there(s.s3, "cold", k, v, body)
    finally:
        cloud.end()
    print("ok  cheaper storage and jobs")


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


def denied(f):
    try:
        f()
    except PyMongoError as e:
        return e.code == 13
    return False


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

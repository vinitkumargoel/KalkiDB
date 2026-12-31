"""Locked files: what S3 says of them, and every way that could end a locked version before its time. Run: python3 tests/files/locks.py
The rules and the clock need a debug build, where the sweep comes every few seconds."""
import datetime, http.client, sys, threading, time
import pymongo
from lab import clock_of, code_of, refused, secret, sign, until
from server import Server

HURRY = {"KALKIDB_FILES_HURRY": "1"}
UTC = datetime.timezone.utc
now = lambda: datetime.datetime.now(UTC).replace(microsecond=0)
DAY = datetime.timedelta(days=1)
FAR = now() + 300 * DAY


def bucket(s3, name, mode=None, **span):
    s3.create_bucket(Bucket=name, ObjectLockEnabledForBucket=True)
    if mode:
        usual(s3, name, mode, **span)
    return name


def usual(s3, name, mode=None, **span):
    rule = {"Rule": {"DefaultRetention": {"Mode": mode, **span}}} if mode else {}
    s3.put_object_lock_configuration(Bucket=name, ObjectLockConfiguration={"ObjectLockEnabled": "Enabled", **rule})


def put(s3, b, k="a", mode=None, till=FAR, held=False, body=b"abc", **more):
    lock = {"ObjectLockMode": mode, "ObjectLockRetainUntilDate": till} if mode else {}
    return s3.put_object(Bucket=b, Key=k, Body=body, **lock, **({"ObjectLockLegalHoldStatus": "ON"} if held else {}), **more)["VersionId"]


def retain(s3, b, k, v, mode, till, **more):
    s3.put_object_retention(Bucket=b, Key=k, VersionId=v, Retention={"Mode": mode, "RetainUntilDate": till} if mode else {}, **more)


def hold(s3, b, k, v, on):
    s3.put_object_legal_hold(Bucket=b, Key=k, VersionId=v, LegalHold={"Status": "ON" if on else "OFF"})


def there(s3, b, k, v, body=b"abc"):
    assert s3.get_object(Bucket=b, Key=k, VersionId=v)["Body"].read() == body


def settings(s):
    s3 = s.s3
    b = bucket(s3, "fresh")
    assert s3.get_bucket_versioning(Bucket=b)["Status"] == "Enabled"
    get = lambda: s3.get_object_lock_configuration(Bucket=b)["ObjectLockConfiguration"]
    assert get() == {"ObjectLockEnabled": "Enabled"}
    usual(s3, b, "GOVERNANCE", Days=30)
    assert get()["Rule"]["DefaultRetention"] == {"Mode": "GOVERNANCE", "Days": 30}
    usual(s3, b, "COMPLIANCE", Years=7)
    assert get()["Rule"]["DefaultRetention"] == {"Mode": "COMPLIANCE", "Years": 7}
    for span in [{"Days": 0}, {"Days": 36501}, {"Years": 101}, {"Days": -1}]:
        refused(lambda: usual(s3, b, "GOVERNANCE", **span), "InvalidArgument")
    refused(lambda: usual(s3, b, "GOVERNANCE", Days=1, Years=1), "MalformedXML")
    refused(lambda: s3.put_object_lock_configuration(Bucket=b, ObjectLockConfiguration={}), "MalformedXML")
    assert get()["Rule"]["DefaultRetention"]["Years"] == 7
    # versions can't be paused any more
    refused(lambda: s3.put_bucket_versioning(Bucket=b, VersioningConfiguration={"Status": "Suspended"}), "InvalidBucketState")
    assert s3.get_bucket_versioning(Bucket=b)["Status"] == "Enabled"
    # a bucket that is there gets locks once it keeps versions, and what is in it isn't locked by that
    s3.create_bucket(Bucket="older")
    s3.put_object(Bucket="older", Key="a", Body=b"abc")
    refused(lambda: usual(s3, "older", "GOVERNANCE", Days=1), "InvalidBucketState")
    refused(lambda: put(s3, "older", mode="GOVERNANCE"), "InvalidRequest")
    refused(lambda: put(s3, "older", held=True), "InvalidRequest")
    refused(lambda: hold(s3, "older", "a", "null", True), "InvalidRequest")
    refused(lambda: s3.get_object_retention(Bucket="older", Key="a"), "InvalidRequest")
    refused(lambda: s3.create_multipart_upload(Bucket="older", Key="b", ObjectLockLegalHoldStatus="ON"), "InvalidRequest")
    s3.put_bucket_versioning(Bucket="older", VersioningConfiguration={"Status": "Suspended"})
    refused(lambda: usual(s3, "older", "GOVERNANCE", Days=1), "InvalidBucketState")
    s3.put_bucket_versioning(Bucket="older", VersioningConfiguration={"Status": "Enabled"})
    usual(s3, "older", "GOVERNANCE", Days=1)
    refused(lambda: s3.get_object_retention(Bucket="older", Key="a"), "NoSuchObjectLockConfiguration")
    hold(s3, "older", "a", "null", True)
    refused(lambda: s3.delete_object(Bucket="older", Key="a", VersionId="null"), "AccessDenied")
    refused(lambda: usual(s3, "none", "GOVERNANCE", Days=1), "NoSuchBucket")
    print("ok  settings of a bucket")


def requests(s):
    s3 = s.s3
    b = bucket(s3, "requests")
    v = put(s3, b, mode="COMPLIANCE", held=True)
    for f in (s3.head_object, s3.get_object):
        r = f(Bucket=b, Key="a")
        assert (r["ObjectLockMode"], r["ObjectLockRetainUntilDate"], r["ObjectLockLegalHoldStatus"]) == ("COMPLIANCE", FAR, "ON"), r
    r = s3.get_object_retention(Bucket=b, Key="a")["Retention"]
    assert (r["Mode"], r["RetainUntilDate"]) == ("COMPLIANCE", FAR)
    assert s3.get_object_legal_hold(Bucket=b, Key="a")["LegalHold"]["Status"] == "ON"
    plain = put(s3, b, "plain")
    assert "ObjectLockMode" not in s3.head_object(Bucket=b, Key="plain")
    for f in (s3.get_object_retention, s3.get_object_legal_hold):
        refused(lambda: f(Bucket=b, Key="plain"), "NoSuchObjectLockConfiguration")
        refused(lambda: f(Bucket=b, Key="none"), "NoSuchKey")
        refused(lambda: f(Bucket=b, Key="plain", VersionId="0" * 32), "NoSuchVersion")
    # what can't be read or has passed is stored nowhere
    for more in [{"ObjectLockMode": "GOVERNANCE"}, {"ObjectLockRetainUntilDate": FAR}, {"ObjectLockMode": "GOVERNANCE", "ObjectLockRetainUntilDate": now() - DAY},
                 {"ObjectLockMode": "governance", "ObjectLockRetainUntilDate": FAR}, {"ObjectLockLegalHoldStatus": "yes"}]:
        refused(lambda: s3.put_object(Bucket=b, Key="bad", Body=b"", **more), "InvalidArgument")
        refused(lambda: s3.create_multipart_upload(Bucket=b, Key="bad", **more), "InvalidArgument")
        refused(lambda: s3.copy_object(Bucket=b, Key="bad", CopySource=f"{b}/a", **more), "InvalidArgument")
    refused(lambda: s3.head_object(Bucket=b, Key="bad"), "404")
    refused(lambda: retain(s3, b, "plain", plain, "GOVERNANCE", now() - DAY), "InvalidArgument")
    refused(lambda: s3.put_object_retention(Bucket=b, Key="plain", Retention={"Mode": "GOVERNANCE"}), "MalformedXML")
    refused(lambda: s3.put_object_legal_hold(Bucket=b, Key="plain", LegalHold={}), "MalformedXML")
    # copies, uploads in parts and forms are locked as they say, and a copy has no lock of its source
    s3.copy_object(Bucket=b, Key="copy", CopySource=f"{b}/a")
    assert "ObjectLockMode" not in s3.head_object(Bucket=b, Key="copy")
    s3.copy_object(Bucket=b, Key="copy", CopySource=f"{b}/a", ObjectLockMode="GOVERNANCE", ObjectLockRetainUntilDate=FAR)
    assert s3.head_object(Bucket=b, Key="copy")["ObjectLockMode"] == "GOVERNANCE"

    def parts(**more):
        up = {"Bucket": b, "Key": "parts", "UploadId": s3.create_multipart_upload(Bucket=b, Key="parts", **more)["UploadId"]}
        tag = s3.upload_part(**up, PartNumber=1, Body=b"abc")["ETag"]
        return s3.complete_multipart_upload(**up, MultipartUpload={"Parts": [{"PartNumber": 1, "ETag": tag}]})["VersionId"]

    parts(ObjectLockMode="COMPLIANCE", ObjectLockRetainUntilDate=FAR, ObjectLockLegalHoldStatus="ON")
    r = s3.head_object(Bucket=b, Key="parts")
    assert (r["ObjectLockMode"], r["ObjectLockLegalHoldStatus"]) == ("COMPLIANCE", "ON")
    usual(s3, b, "GOVERNANCE", Days=10)
    near = lambda r, days: r["ObjectLockMode"] == "GOVERNANCE" and abs(r["ObjectLockRetainUntilDate"] - now() - days * DAY) < datetime.timedelta(minutes=2)
    put(s3, b, "usual")
    s3.copy_object(Bucket=b, Key="usual copy", CopySource=f"{b}/plain")
    parts()
    for k in ("usual", "usual copy", "parts"):
        assert near(s3.head_object(Bucket=b, Key=k), 10), k
    put(s3, b, "own", mode="COMPLIANCE")
    r = s3.head_object(Bucket=b, Key="own")
    assert (r["ObjectLockMode"], r["ObjectLockRetainUntilDate"]) == ("COMPLIANCE", FAR)
    put(s3, b, "held", held=True)
    r = s3.head_object(Bucket=b, Key="held")
    assert near(r, 10) and r["ObjectLockLegalHoldStatus"] == "ON"
    # times with a zone, as other programs write them; and headers in a link
    who, host = secret(s), f"127.0.0.1:{s.s3_port}"

    def ask(method, path, query, body=b"", headers=None):
        h, address = sign(who, method, host, path, query, headers)
        c = http.client.HTTPConnection(host, timeout=20)
        c.request(method, address, body, h)
        r = c.getresponse()
        return r.status, r.read()

    v = put(s3, b, "zone")
    text = f"<Retention><Mode>GOVERNANCE</Mode><RetainUntilDate>{(FAR + datetime.timedelta(hours=2)).strftime('%Y-%m-%dT%H:%M:%S.000')}+02:00</RetainUntilDate></Retention>"
    assert ask("PUT", f"/{b}/zone", {"retention": "", "versionId": v}, text.encode())[0] == 200
    assert s3.head_object(Bucket=b, Key="zone")["ObjectLockRetainUntilDate"] == FAR
    assert ask("PUT", f"/{b}/link", {"x-amz-object-lock-mode": "COMPLIANCE", "x-amz-object-lock-retain-until-date": FAR.strftime("%Y-%m-%dT%H:%M:%SZ")}, b"x")[0] == 200
    assert s3.head_object(Bucket=b, Key="link")["ObjectLockMode"] == "COMPLIANCE"
    assert ask("DELETE", f"/{b}/zone", {"retention": ""})[0] == 501 and ask("DELETE", f"/{b}", {"object-lock": ""})[0] == 501
    print("ok  requests for locks, and headers")


def ways(s):
    """Everything with which S3 can end a version."""
    s3, b = s.s3, bucket(s.s3, "ways")
    end = lambda k, v, **more: s3.delete_object(Bucket=b, Key=k, VersionId=v, **more)
    PAST = {"BypassGovernanceRetention": True}
    g, c, h = put(s3, b, "g", "GOVERNANCE"), put(s3, b, "c", "COMPLIANCE"), put(s3, b, "h", held=True)
    for k, v in (("g", g), ("c", c), ("h", h)):
        refused(lambda: end(k, v), "AccessDenied")
        r = s3.delete_objects(Bucket=b, Delete={"Objects": [{"Key": k, "VersionId": v}]})
        assert [e["Code"] for e in r["Errors"]] == ["AccessDenied"] and not r.get("Deleted"), r
        # deleting and replacing it without the version only makes it an old one
        s3.delete_object(Bucket=b, Key=k)
        refused(lambda: end(k, v), "AccessDenied")
        s3.put_object(Bucket=b, Key=k, Body=b"new")
        refused(lambda: end(k, v), "AccessDenied")
        s3.delete_objects(Bucket=b, Delete={"Objects": [{"Key": k}]})
        there(s3, b, k, v)
    for k, v in (("c", c), ("h", h)):
        refused(lambda: end(k, v, **PAST), "AccessDenied")
        assert s3.delete_objects(Bucket=b, Delete={"Objects": [{"Key": k, "VersionId": v}]}, **PAST)["Errors"][0]["Code"] == "AccessDenied"
        there(s3, b, k, v)
    # both a hold and a date: the hold counts even for who may pass
    both = put(s3, b, "both", "GOVERNANCE", held=True)
    refused(lambda: end("both", both, **PAST), "AccessDenied")
    hold(s3, b, "both", both, False)
    refused(lambda: end("both", both), "AccessDenied")
    end("both", both, **PAST)
    end("g", g, **PAST)
    refused(lambda: s3.head_object(Bucket=b, Key="g", VersionId=g), "404")
    # shorter, weaker or none
    for mode, till in [("COMPLIANCE", FAR - DAY), ("GOVERNANCE", FAR), ("GOVERNANCE", FAR + DAY), (None, None)]:
        for more in ({}, PAST):
            refused(lambda: retain(s3, b, "c", c, mode, till, **more), "AccessDenied")
    retain(s3, b, "c", c, "COMPLIANCE", FAR + DAY)
    g = put(s3, b, "g", "GOVERNANCE")
    for mode, till in [("GOVERNANCE", FAR - DAY), ("COMPLIANCE", FAR - DAY), (None, None)]:
        refused(lambda: retain(s3, b, "g", g, mode, till), "AccessDenied")
    retain(s3, b, "g", g, "GOVERNANCE", FAR + DAY)
    retain(s3, b, "g", g, "GOVERNANCE", FAR - DAY, **PAST)
    retain(s3, b, "g", g, None, None, **PAST)
    end("g", g)
    v = put(s3, b, "tight", "GOVERNANCE")
    retain(s3, b, "tight", v, "COMPLIANCE", FAR)
    refused(lambda: end("tight", v, **PAST), "AccessDenied")
    # another default changes nothing that is there
    usual(s3, b, "GOVERNANCE", Days=1)
    usual(s3, b)
    refused(lambda: end("c", c, **PAST), "AccessDenied")
    # tags may be others, the content stays
    s3.put_object_tagging(Bucket=b, Key="c", VersionId=c, Tagging={"TagSet": [{"Key": "a", "Value": "b"}]})
    there(s3, b, "c", c)
    # the bucket, and the rename of S3
    refused(lambda: s3.delete_bucket(Bucket=b), "BucketNotEmpty")
    assert code_of(lambda: s3.rename_object(Bucket=b, Key="elsewhere", RenameSource=f"/{b}/tight"))
    there(s3, b, "tight", v)
    # a lock of a few seconds ends by itself
    v = put(s3, b, "short", "COMPLIANCE", now() + datetime.timedelta(seconds=3))
    refused(lambda: end("short", v), "AccessDenied")
    until(lambda: not code_of(lambda: end("short", v)), 6, "the lock ends")
    # a version "null" from before, which a pause of versions would replace
    s3.create_bucket(Bucket="null")
    s3.put_object(Bucket="null", Key="a", Body=b"abc")
    s3.put_bucket_versioning(Bucket="null", VersioningConfiguration={"Status": "Enabled"})
    usual(s3, "null")
    retain(s3, "null", "a", "null", "COMPLIANCE", FAR)
    refused(lambda: s3.put_bucket_versioning(Bucket="null", VersioningConfiguration={"Status": "Suspended"}), "InvalidBucketState")
    s3.put_object(Bucket="null", Key="a", Body=b"new")
    there(s3, "null", "a", "null")
    # who may do what
    level = lambda l: s.client(*s.new_key([{"bucket": b, "level": l}]))
    r, w, k = level("read"), level("write"), put(s3, b, "rights", "GOVERNANCE")
    refused(lambda: retain(r, b, "rights", k, "GOVERNANCE", FAR + DAY), "AccessDenied")
    refused(lambda: hold(r, b, "rights", k, True), "AccessDenied")
    refused(lambda: usual(w, b, "GOVERNANCE", Days=1), "AccessDenied")
    refused(lambda: w.delete_object(Bucket=b, Key="rights", VersionId=k, **PAST), "AccessDenied")
    refused(lambda: retain(w, b, "rights", k, "GOVERNANCE", FAR - DAY, **PAST), "AccessDenied")
    retain(w, b, "rights", k, "GOVERNANCE", FAR + DAY)
    for on in (True, False):
        refused(lambda: hold(w, b, "rights", k, on), "AccessDenied")
    put(w, b, "mine", "GOVERNANCE")
    refused(lambda: put(w, b, "mine", held=True), "AccessDenied")
    refused(lambda: w.create_bucket(Bucket="written", ObjectLockEnabledForBucket=True), "AccessDenied")
    there(s3, b, "rights", k)
    print("ok  no request ends a locked version")


def database(s):
    """The documents of the files are out of reach, also from a database whose name ends so that both names together are the same."""
    s3, b = s.s3, bucket(s.s3, "documents")
    v = put(s3, b, mode="COMPLIANCE")
    q = {"b": b, "k": "a"}
    for f in [lambda c: c.delete_many(q), lambda c: c.update_many(q, {"$unset": {"lock": 1}}), lambda c: c.drop(), lambda c: c.rename("x"), lambda c: c.insert_one({"b": b}), lambda c: c.find_one_and_delete(q)]:
        for name in ("objects", "versions", "buckets"):
            try:
                f(s.db.kalkidb_files[name])
            except pymongo.errors.PyMongoError:
                continue
            raise AssertionError(f"kalkidb_files.{name} can be changed")
    for f in [lambda: s.db.drop_database("kalkidb_files"), lambda: s.db.other.x.insert_one({"a": 1}) and list(s.db.other.x.aggregate([{"$out": {"db": "kalkidb_files", "coll": "objects"}}])),
              lambda: list(s.db.other.x.aggregate([{"$merge": {"into": {"db": "kalkidb_files", "coll": "objects"}}}])),
              lambda: s.db.admin.command("renameCollection", "other.x", to="kalkidb_files.objects", dropTarget=True)]:
        try:
            f()
        except pymongo.errors.PyMongoError:
            continue
        raise AssertionError("kalkidb_files can be changed from outside")
    refused(lambda: s3.delete_object(Bucket=b, Key="a", VersionId=v, BypassGovernanceRetention=True), "AccessDenied")
    there(s3, b, "a", v)
    # what can't be read never passes for unlocked
    s.inside.kalkidb_files.objects.update_one(q, {"$set": {"lock": {"mode": "whatever", "until": FAR}}})
    assert code_of(lambda: s3.delete_object(Bucket=b, Key="a", VersionId=v))
    assert s.db.kalkidb_files.objects.count_documents(q) + s.db.kalkidb_files.versions.count_documents(q) == 1
    print("ok  the database side ends no locked version")


def rules(s):
    s3, b = s.s3, bucket(s.s3, "rules")
    kept = {k: put(s3, b, k, **m) for k, m in {"g": {"mode": "GOVERNANCE"}, "c": {"mode": "COMPLIANCE"}, "h": {"held": True}}.items()}
    now_there = put(s3, b, "now", "COMPLIANCE")
    free = put(s3, b, "free")
    for k in (*kept, "free"):
        s3.put_object(Bucket=b, Key=k, Body=b"new")
    # (as if all were a year old, which no client could write)
    ago = now() - 400 * DAY
    f = s.inside.kalkidb_files
    for c in (f.objects, f.versions):
        c.update_many({"b": b}, {"$set": {"at": ago}})
    s3.put_bucket_lifecycle_configuration(Bucket=b, LifecycleConfiguration={"Rules": [{"ID": "all", "Status": "Enabled", "Filter": {}, "Expiration": {"Days": 1}, "NoncurrentVersionExpiration": {"NoncurrentDays": 1}}]})
    gone = lambda k, v: code_of(lambda: s3.head_object(Bucket=b, Key=k, VersionId=v)) == "404"
    until(lambda: code_of(lambda: s3.head_object(Bucket=b, Key="now")) == "404" and code_of(lambda: s3.head_object(Bucket=b, Key="g")) == "404", 30, "the rule deletes")
    for c in (f.objects, f.versions):
        c.update_many({"b": b}, {"$set": {"at": ago}})
    until(lambda: gone("free", free), 40, "the rule deletes old versions")
    time.sleep(8)
    for k, v in {**kept, "now": now_there}.items():
        there(s3, b, k, v)
    # once it is let go, the rule may
    hold(s3, b, "h", kept["h"], False)
    until(lambda: gone("h", kept["h"]), 40, "the rule deletes what isn't held any more")
    there(s3, b, "c", kept["c"])
    print("ok  rules pass by locked versions")


def race(s):
    """Locking and deleting at the same time: a lock that was said to be set holds."""
    s3, b, wrong = s.s3, bucket(s.s3, "race"), []
    who = [s.client() for _ in range(2)]
    for i in range(60):
        v, got = put(s3, b, f"k{i}"), [None, None]
        go = threading.Barrier(2)

        def do(n, f):
            go.wait()
            got[n] = code_of(f)

        t = [threading.Thread(target=do, args=(0, lambda: hold(who[0], b, f"k{i}", v, True))), threading.Thread(target=do, args=(1, lambda: who[1].delete_object(Bucket=b, Key=f"k{i}", VersionId=v)))]
        [x.start() for x in t], [x.join() for x in t]
        is_there = code_of(lambda: s3.head_object(Bucket=b, Key=f"k{i}", VersionId=v)) is None
        if (got[0] is None) != is_there or (got[1] is None) == is_there:
            wrong.append((got, is_there))
    assert not wrong, wrong
    print("ok  a lock and a delete at the same time")


def clocks():
    set, env = clock_of()
    if not set:
        return print("no clock was set (no C compiler)")
    with Server(env={**HURRY, **env}) as s:
        s3, b = s.s3, bucket(s.s3, "clock")
        v = put(s3, b, "a", "COMPLIANCE", now() + DAY)
        time.sleep(1.5)
        # (a request has to be signed with nearly the same time, so what is asked comes with a time of its own)
        who, host = secret(s), f"127.0.0.1:{s.s3_port}"

        def end(by):
            h, address = sign(who, "DELETE", host, f"/{b}/a", {"versionId": v}, at=datetime.datetime.now(UTC) + datetime.timedelta(seconds=by))
            c = http.client.HTTPConnection(host, timeout=20)
            c.request("DELETE", address, headers=h)
            r = c.getresponse()
            return r.status, r.read().decode().partition("<Code>")[2].partition("<")[0]

        for by in (2 * 86400, -30 * 86400):
            set(by)
            for _ in range(3):
                assert end(by) == (403, "AccessDenied"), by
                time.sleep(1)
        set(0)
        time.sleep(1.5)
        # one that stays ahead is right in the end (after a day; here after 8 seconds)
        set(2 * 86400)
        assert end(2 * 86400) == (403, "AccessDenied")
        until(lambda: end(2 * 86400)[0] == 204, 20, "a clock that stays ahead is believed")
    print("ok  a clock that is set ends no lock")


PARTS = [settings, requests, ways, database, race]
if __name__ == "__main__":
    if len(sys.argv) > 1:
        PARTS = [f for f in PARTS if f.__name__ in sys.argv[1:]]
    with Server(inside=True) as s:
        for f in PARTS:
            f(s)
        # all of it is still so after a kill
        if ways in PARTS:
            s.stop(kill=True)
            s.start()
            held = next(v for v in s.s3.list_object_versions(Bucket="ways", Prefix="h")["Versions"] if v["Size"] == 3 and s.s3.head_object(Bucket="ways", Key="h", VersionId=v["VersionId"]).get("ObjectLockLegalHoldStatus"))
            refused(lambda: s.s3.delete_object(Bucket="ways", Key="h", VersionId=held["VersionId"]), "AccessDenied")
    if len(sys.argv) == 1 or "rules" in sys.argv:
        with Server(inside=True, env=HURRY) as s:
            rules(s)
    if len(sys.argv) == 1 or "clocks" in sys.argv:
        clocks()
    print("ok")

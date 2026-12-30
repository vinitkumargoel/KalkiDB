"""Lists of files, buckets with their settings, and CORS. Run: python3 tests/files/lists.py [--many files]"""
import concurrent.futures as cf, datetime, http.client, random, sys, threading, time, urllib.request
import bson, pymongo
from botocore.exceptions import ClientError
from server import Server

random.seed(11)


def refused(f, code):
    try:
        f()
    except ClientError as e:
        assert e.response["Error"]["Code"] == code or str(e.response["ResponseMetadata"]["HTTPStatusCode"]) == code, e
    else:
        raise AssertionError(f"not refused: {code}")


def expected(keys, prefix="", delimiter="", after=""):
    """What S3 gives for these keys, the slow and simple way."""
    o = []
    for k in sorted(keys, key=str.encode):
        if not k.startswith(prefix):
            continue
        at = k.find(delimiter, len(prefix)) if delimiter else -1
        entry = (k[: at + len(delimiter)], "group") if at >= 0 else (k, "file")
        if entry[0].encode() > after.encode() and entry not in o[-1:]:
            o.append(entry)
    return o


def pages(s3, bucket, size, version=2, **q):
    """All pages after one another, and whether each is as large as it should be."""
    o, more, first = [], {}, True
    while True:
        r = (s3.list_objects_v2 if version == 2 else s3.list_objects)(Bucket=bucket, MaxKeys=size, **{**q, **more})
        page = [(c["Key"], "file") for c in r.get("Contents", [])] + [(g["Prefix"], "group") for g in r.get("CommonPrefixes", [])]
        page.sort(key=lambda e: e[0].encode())
        assert version == 1 or r["KeyCount"] == len(page)
        o += page
        if not r["IsTruncated"]:
            assert len(page) <= size
            return o
        assert len(page) == size, (len(page), size)
        more = {"ContinuationToken": r["NextContinuationToken"]} if version == 2 else {"Marker": r["NextMarker"]}


def lists(s, s3):
    s3.create_bucket(Bucket="lists")
    s3.create_bucket(Bucket="other")
    parts = ["a", "b", "ab", "/", "//", "ü", "€", "\U0001f600", "\ud7ff", "\ue000", "\U0010ffff", " ", "+", "%41", "&<>\"'", "\x01", "\n", "-", "0"]
    keys = {"".join(random.choices(parts, k=random.randint(1, 5))) for _ in range(500)} | {f"big/{i:04}" for i in range(300)} | {"big", "big0"}
    with cf.ThreadPoolExecutor(16) as pool:
        list(pool.map(lambda k: s3.put_object(Bucket="lists", Key=k, Body=b"x"), keys))
    s3.put_object(Bucket="other", Key="a", Body=b"another")
    assert pages(s3, "lists", 1000) == expected(keys) and len(keys) > 600
    jobs = []
    for i in range(150):
        some = random.choice(sorted(keys))
        prefix = random.choice(["", "", "big", "big/", "a", "\U0010ffff", some[: random.randint(0, len(some))]])
        delimiter = random.choice(["", "/", "/", "a", "ab", "//"])
        after = random.choice(["", "", some, "big/", "big/0100", prefix, "\U0010ffff" * 3])
        jobs.append((prefix, delimiter, after, random.choice([1, 7, 100, 1000]) if i % 10 else 1, 1 + i % 2))

    def one(job):
        prefix, delimiter, after, size, version = job
        size = max(size, 7) if not prefix and not delimiter else size
        want = expected(keys, prefix, delimiter, after)
        got = pages(s3, "lists", size, version, Prefix=prefix, Delimiter=delimiter, **{"StartAfter" if version == 2 else "Marker": after})
        assert got == want, (job, got[:5], want[:5], len(got), len(want))

    with cf.ThreadPoolExecutor(8) as pool:
        list(pool.map(one, jobs))

    r = s3.list_objects_v2(Bucket="other", FetchOwner=True)["Contents"][0]
    assert r["Size"] == 7 and r["ETag"] == s3.head_object(Bucket="other", Key="a")["ETag"] and r["Owner"]["ID"] and r["StorageClass"] == "STANDARD"
    assert abs(r["LastModified"].timestamp() - time.time()) < 100 and "Owner" not in s3.list_objects_v2(Bucket="other")["Contents"][0]
    r = s3.list_objects_v2(Bucket="lists", MaxKeys=0)
    assert r["KeyCount"] == 0 and not r["IsTruncated"] and "Contents" not in r
    assert s3.list_objects_v2(Bucket="lists", MaxKeys=5000)["MaxKeys"] == 1000
    token = s3.list_objects_v2(Bucket="lists", MaxKeys=1)["NextContinuationToken"]
    for bucket, t in [("lists", "wrong"), ("lists", token[:-2]), ("other", token)]:
        refused(lambda: s3.list_objects_v2(Bucket=bucket, ContinuationToken=t), "InvalidArgument")
    refused(lambda: s3.list_objects_v2(Bucket="lists", MaxKeys=-1), "InvalidArgument")
    refused(lambda: s3.list_objects_v2(Bucket="none"), "NoSuchBucket")
    r = s3.get_paginator("list_object_versions").paginate(Bucket="lists", PaginationConfig={"PageSize": 100})
    assert [v["Key"] for p in r for v in p["Versions"]] == [k for k, _ in expected(keys)]


def buckets(s, s3):
    for bad in ["ab", "Abc", "a..b", "10.0.0.1", "abc-"]:
        try:
            s3.create_bucket(Bucket=bad)
        except Exception as e:
            assert "InvalidBucketName" in str(e) or "Invalid bucket name" in str(e), e
        else:
            raise AssertionError(bad)
    s3.create_bucket(Bucket="far", CreateBucketConfiguration={"LocationConstraint": "eu-central-1"})
    refused(lambda: s3.create_bucket(Bucket="far"), "BucketAlreadyOwnedByYou")
    refused(lambda: s3.create_bucket(Bucket="open", ACL="public-read"), "NotImplemented")
    all = s3.list_buckets()
    assert [b["Name"] for b in all["Buckets"]] == ["far", "lists", "other"] and all["Owner"]["ID"]
    assert abs(all["Buckets"][0]["CreationDate"].timestamp() - time.time()) < 100
    paged = [b["Name"] for p in s3.get_paginator("list_buckets").paginate(PaginationConfig={"PageSize": 2}) for b in p["Buckets"]]
    assert paged == ["far", "lists", "other"] and [b["Name"] for b in s3.list_buckets(Prefix="li")["Buckets"]] == ["lists"]
    refused(lambda: s3.delete_bucket(Bucket="other"), "BucketNotEmpty")
    refused(lambda: s3.delete_bucket(Bucket="none"), "NoSuchBucket")
    # what was begun to be uploaded goes with the bucket
    up = bson.ObjectId()
    root = s.db.kalkidb_files
    try:
        root.uploads.insert_one({"_id": up, "b": "far", "k": "x", "t": "", "at": datetime.datetime.now()})
        root.parts.insert_many([{"u": up, "n": n, "z": 1, "e": "", "at": datetime.datetime.now(), "c": []} for n in range(3)])
    except pymongo.errors.PyMongoError as e:
        print("(uploads of a deleted bucket not tested: nobody may write them:", e, ")")
    s3.delete_bucket(Bucket="far")
    assert root.uploads.count_documents({"b": "far"}) == root.parts.count_documents({"u": up}) == 0
    refused(lambda: s3.head_bucket(Bucket="far"), "404")


def race(s, s3):
    """Deletes a bucket while files are put into it: there is the bucket, or no file."""
    kept = gone = 0
    with cf.ThreadPoolExecutor(8) as pool:
        for i in range(400):
            b, begin = f"race-{i}", threading.Barrier(7)
            s3.create_bucket(Bucket=b)

            # (signed before, so that all come at almost the same time)
            def send(method, key, late):
                link = s3.generate_presigned_url("put_object" if key else "delete_bucket", Params={"Bucket": b, **({"Key": key} if key else {})})
                c = http.client.HTTPConnection("127.0.0.1", s.s3_port)
                c.connect()
                begin.wait()
                until = time.perf_counter() + late
                while time.perf_counter() < until:
                    pass
                c.request(method, link.split(str(s.s3_port), 1)[1], b"x" if key else None)
                r = c.getresponse()
                body = r.read()
                c.close()
                assert r.status in (200, 204) or b"NoSuchBucket" in body or b"BucketNotEmpty" in body, body
                return r.status < 300

            puts = [pool.submit(send, "PUT", str(n), 0) for n in range(6)]
            deleted = pool.submit(send, "DELETE", "", random.random() * 0.002).result()
            stored = sum(p.result() for p in puts)
            files = s.db.kalkidb_files.objects.count_documents({"b": b})
            assert files == stored and not (deleted and stored), (i, stored, deleted, files)
            assert s.db.kalkidb_files.buckets.count_documents({"_id": b}) == (0 if deleted else 1)
            gone, kept = gone + deleted, kept + (not deleted)
    assert gone and kept, (gone, kept)
    return gone, kept


def settings(s3):
    b = {"Bucket": "other"}
    assert s3.get_bucket_location(**b)["LocationConstraint"] is None
    assert "Status" not in s3.get_bucket_versioning(**b)
    assert s3.get_bucket_acl(**b)["Grants"][0]["Permission"] == "FULL_CONTROL" and s3.get_object_acl(**b, Key="a")["Grants"][0]["Permission"] == "FULL_CONTROL"
    assert s3.get_object_tagging(**b, Key="a")["TagSet"] == [] and s3.get_bucket_request_payment(**b)["Payer"] == "BucketOwner"
    for f in [s3.get_bucket_logging, s3.get_bucket_notification_configuration, s3.get_bucket_accelerate_configuration]:
        f(**b)
    for f, code in [
        (s3.get_bucket_policy, "NoSuchBucketPolicy"),
        (s3.get_bucket_policy_status, "NoSuchBucketPolicy"),
        (s3.get_bucket_lifecycle_configuration, "NoSuchLifecycleConfiguration"),
        (s3.get_bucket_website, "NoSuchWebsiteConfiguration"),
        (s3.get_bucket_encryption, "ServerSideEncryptionConfigurationNotFoundError"),
        (s3.get_bucket_replication, "ReplicationConfigurationNotFoundError"),
        (s3.get_bucket_ownership_controls, "OwnershipControlsNotFoundError"),
        (s3.get_public_access_block, "NoSuchPublicAccessBlockConfiguration"),
        (s3.get_object_lock_configuration, "ObjectLockConfigurationNotFoundError"),
        (s3.get_bucket_tagging, "NoSuchTagSet"),
        (s3.get_bucket_cors, "NoSuchCORSConfiguration"),
    ]:
        refused(lambda: f(**b), code)
        refused(lambda: f(Bucket="none"), "NoSuchBucket")
    refused(lambda: s3.get_object_tagging(**b, Key="none"), "NoSuchKey")
    s3.put_bucket_acl(**b, ACL="private")
    s3.delete_bucket_policy(**b)
    s3.put_bucket_versioning(**b, VersioningConfiguration={"Status": "Suspended"})
    for f in [
        lambda: s3.put_bucket_acl(**b, ACL="public-read"),
        lambda: s3.put_object_acl(**b, Key="a", ACL="public-read"),
        lambda: s3.put_bucket_versioning(**b, VersioningConfiguration={"Status": "Enabled"}),
        lambda: s3.put_bucket_tagging(**b, Tagging={"TagSet": [{"Key": "a", "Value": "b"}]}),
        lambda: s3.put_object_tagging(**b, Key="a", Tagging={"TagSet": [{"Key": "a", "Value": "b"}]}),
    ]:
        refused(f, "NotImplemented")
    refused(lambda: s3.put_bucket_policy(**b, Policy="{}"), "MalformedPolicy")
    r = s3.get_object_attributes(**b, Key="a", ObjectAttributes=["ETag", "ObjectSize"])
    assert r["ObjectSize"] == 7 and f'"{r["ETag"]}"' == s3.head_object(**b, Key="a")["ETag"]


def ask(s, method, path, **headers):
    c = http.client.HTTPConnection("127.0.0.1", s.s3_port)
    c.request(method, path, headers={k.replace("_", "-"): v for k, v in headers.items()})
    r = c.getresponse()
    return r.status, {k.lower(): v for k, v in r.getheaders() if k.lower() != "vary"}, r.read(), r.headers.get_all("Vary")


def cors(s, s3):
    page, b = "http://app.example.com", {"Bucket": "other"}
    link = s3.generate_presigned_url("get_object", Params={**b, "Key": "a"}).split(str(s.s3_port), 1)[1]
    before = dict(Origin=page, Access_Control_Request_Method="PUT", Access_Control_Request_Headers="content-type")
    assert ask(s, "OPTIONS", "/other/a", **before)[0] == 403 and "access-control-allow-origin" not in ask(s, "GET", link, Origin=page)[1]
    rules = [
        {"ID": "mine", "AllowedOrigins": ["http://*.example.com"], "AllowedMethods": ["GET", "PUT"], "AllowedHeaders": ["Content-*", "x&y"], "ExposeHeaders": ["ETag"], "MaxAgeSeconds": 60},
        {"AllowedOrigins": ["*"], "AllowedMethods": ["HEAD"]},
    ]
    s3.put_bucket_cors(**b, CORSConfiguration={"CORSRules": rules})
    assert s3.get_bucket_cors(**b)["CORSRules"] == rules
    code, h, _, vary = ask(s, "OPTIONS", "/other/a", **before)
    assert code == 200 and h["access-control-allow-origin"] == page and "PUT" in h["access-control-allow-methods"] and h["access-control-allow-headers"] == "content-type" and h["access-control-max-age"] == "60" and "Origin" in vary
    for wrong in [{"Origin": "http://evil.com"}, {"Access_Control_Request_Method": "DELETE"}, {"Access_Control_Request_Headers": "content-type, x-other"}]:
        code, h, _, _ = ask(s, "OPTIONS", "/other/a", **{**before, **wrong})
        assert code == 403 and "access-control-allow-origin" not in h
    assert ask(s, "OPTIONS", "/none/a", **before)[2].replace(b"/none", b"/lists") == ask(s, "OPTIONS", "/lists/a", **before)[2]
    assert ask(s, "OPTIONS", "/other/a")[0] == 400
    code, h, body, vary = ask(s, "GET", link, Origin=page)
    assert code == 200 and body == b"another" and h["access-control-allow-origin"] == page and h["access-control-expose-headers"] == "ETag" and vary == ["Origin"]
    # refusals can be read too, whatever is wrong
    for path, want in [(link + "0", 403), ("/other/a", 403)]:
        code, h, _, _ = ask(s, "GET", path, Origin=page)
        assert code == want and h["access-control-allow-origin"] == page
    assert "access-control-allow-origin" not in ask(s, "GET", link, Origin="http://evil.com")[1]
    assert ask(s, "GET", link)[3] == ["Origin"]
    for bad in [{"AllowedMethods": ["PATCH"]}, {"AllowedOrigins": ["http://*.*"]}, {"ExposeHeaders": ["a b"]}]:
        refused(lambda: s3.put_bucket_cors(**b, CORSConfiguration={"CORSRules": [{**rules[0], **bad}]}), "InvalidRequest")
    s3.delete_bucket_cors(**b)
    refused(lambda: s3.get_bucket_cors(**b), "NoSuchCORSConfiguration")
    assert "access-control-allow-origin" not in ask(s, "GET", link, Origin=page)[1]


def many(s, s3, n):
    """How long lists take among so many files. The cards are written straight into the database."""
    s3.create_bucket(Bucket="many")
    objects, now = s.db.kalkidb_files.objects, datetime.datetime.now()
    start = time.time()

    def write(at):
        objects.insert_many([{"b": "many", "k": f"{i % 10}/{i:09}.jpg", "n": 1, "e": "0" * 32, "t": "image/jpeg", "at": now, "c": []} for i in range(at, min(n, at + 10_000))], ordered=False)

    with cf.ThreadPoolExecutor(4) as pool:
        list(pool.map(write, range(0, n, 10_000)))
    print(f"{n} cards in {time.time() - start:.0f} s")

    def took(what, count, **q):
        t = []
        link = s3.generate_presigned_url("list_objects_v2", Params={"Bucket": "many", **q})
        for _ in range(10):
            start = time.perf_counter()
            r = urllib.request.urlopen(link).read()
            t.append(time.perf_counter() - start)
            assert f"<KeyCount>{count}</KeyCount>".encode() in r, r[:500]
        print(f"{what}: {sorted(t)[5] * 1000:.1f} ms")
        return sorted(t)[5]

    a = took("a page of 1000", 1000, StartAfter="5/")
    b = took("10 groups", 10, Delimiter="/")
    # (far more than it takes, for slow machines)
    assert a < 0.5 and b < 0.1


if __name__ == "__main__":
    with Server() as s:
        # (a listing of odd names needs clients that take them as they are)
        s3 = s.client(request_checksum_calculation="when_required", response_checksum_validation="when_required", max_pool_connections=32)
        n = int(sys.argv[sys.argv.index("--many") + 1]) if "--many" in sys.argv else 0
        if n:
            many(s, s3, n)
        else:
            lists(s, s3)
            buckets(s, s3)
            settings(s3)
            cors(s, s3)
            race(s, s3)
    print("ok")

"""Parts of files, conditions, headers, copies, and deleting many at once. Run: python3 tests/files/objects.py"""
import base64, hashlib, http.client, os, threading, time, urllib.parse, zlib
from datetime import datetime, timedelta, timezone
from botocore.exceptions import ClientError
from server import Server

B = "docs"


def refused(f, code):
    try:
        f()
    except ClientError as e:
        assert e.response["Error"]["Code"] == code or str(e.response["ResponseMetadata"]["HTTPStatusCode"]) == code, e
    else:
        raise AssertionError(f"not refused: {code}")


def blobs_named(s):
    return [p["i"] for d in s.db.kalkidb_files.objects.find() for p in d["c"]]


def raw(s, s3, op, params, method="GET", headers={}):
    """Sends a signed link as it is, so that nothing between here and the server changes the answer."""
    u = urllib.parse.urlsplit(s3.generate_presigned_url(op, Params=params, ExpiresIn=60))
    c = http.client.HTTPConnection("127.0.0.1", s.s3_port, timeout=20)
    c.request(method, f"{u.path}?{u.query}", headers=headers)
    r = c.getresponse()
    body = r.read()
    c.close()
    return r, body


def ranges(s, s3):
    body = os.urandom(3_000_000)
    s3.put_object(Bucket=B, Key="r", Body=body)
    s3.put_object(Bucket=B, Key="none", Body=b"")
    n = len(body)
    for want, a, b in [("0-0", 0, 1), ("0-1048575", 0, 1 << 20), ("1048575-1048576", (1 << 20) - 1, (1 << 20) + 1), ("2999999-", n - 1, n), ("-5", n - 5, n), ("-9999999", 0, n), ("5-99999999999999999999999", 5, n)]:
        r = s3.get_object(Bucket=B, Key="r", Range=f"bytes={want}")
        assert r["Body"].read() == body[a:b], want
        assert r["ResponseMetadata"]["HTTPStatusCode"] == 206 and r["ContentRange"] == f"bytes {a}-{b - 1}/{n}", r
        assert s3.head_object(Bucket=B, Key="r", Range=f"bytes={want}")["ContentLength"] == b - a
    for want in ["bytes=0-1,5-6", "bytes=5-2", "bytes=x-", "apples=1-2"]:
        r = s3.get_object(Bucket=B, Key="r", Range=want)
        assert r["Body"].read() == body and r["ResponseMetadata"]["HTTPStatusCode"] == 200, want
    for key, want in [("r", f"bytes={n}-"), ("r", "bytes=-0"), ("none", "bytes=0-"), ("none", "bytes=-1")]:
        refused(lambda: s3.get_object(Bucket=B, Key=key, Range=want), "InvalidRange")
    r, _ = raw(s, s3, "get_object", {"Bucket": B, "Key": "r"}, headers={"Range": f"bytes={n}-"})
    assert r.status == 416 and r.headers["Content-Range"] == f"bytes */{n}"
    tag = s3.head_object(Bucket=B, Key="r")["ETag"]
    for same, status in [(tag, 206), ('"other"', 200)]:
        r, got = raw(s, s3, "get_object", {"Bucket": B, "Key": "r"}, headers={"Range": "bytes=0-1", "If-Range": same})
        assert r.status == status and len(got) == (2 if status == 206 else n)


def conditions(s, s3):
    tag = s3.put_object(Bucket=B, Key="c", Body=b"one", CacheControl="max-age=5")["ETag"]
    past, soon = datetime.now(timezone.utc) - timedelta(days=1), datetime.now(timezone.utc) + timedelta(days=1)
    for f in [s3.get_object, s3.head_object]:
        f(Bucket=B, Key="c", IfMatch=tag, IfUnmodifiedSince=past)
        f(Bucket=B, Key="c", IfNoneMatch='"x"', IfModifiedSince=soon)
        for more in [{"IfNoneMatch": tag}, {"IfModifiedSince": soon}]:
            refused(lambda: f(Bucket=B, Key="c", **more), "304")
        for more in [{"IfMatch": '"x"'}, {"IfUnmodifiedSince": past}]:
            refused(lambda: f(Bucket=B, Key="c", **more), "412")
    r, got = raw(s, s3, "get_object", {"Bucket": B, "Key": "c"}, headers={"If-None-Match": tag})
    assert r.status == 304 and got == b"" and r.headers["ETag"] == tag and r.headers["Cache-Control"] == "max-age=5" and r.headers["Content-Length"] is None
    # storing
    refused(lambda: s3.put_object(Bucket=B, Key="c", Body=b"two", IfNoneMatch="*"), "PreconditionFailed")
    refused(lambda: s3.put_object(Bucket=B, Key="c", Body=b"two", IfMatch='"x"'), "PreconditionFailed")
    refused(lambda: s3.put_object(Bucket=B, Key="absent", Body=b"two", IfMatch=tag), "NoSuchKey")
    refused(lambda: s3.put_object(Bucket=B, Key="c", Body=os.urandom(3_000_000), IfNoneMatch="*"), "PreconditionFailed")
    assert s3.get_object(Bucket=B, Key="c")["Body"].read() == b"one"
    new = s3.put_object(Bucket=B, Key="c", Body=b"two", IfMatch=tag)["ETag"]
    s3.put_object(Bucket=B, Key="fresh", Body=b"x", IfNoneMatch="*")
    # deleting
    refused(lambda: s3.delete_object(Bucket=B, Key="c", IfMatch=tag), "PreconditionFailed")
    s3.delete_object(Bucket=B, Key="absent", IfMatch=tag)
    s3.delete_object(Bucket=B, Key="c", IfMatch=new)
    refused(lambda: s3.get_object(Bucket=B, Key="c"), "NoSuchKey")
    # a version that isn't there must not cost the file that is
    refused(lambda: s3.delete_object(Bucket=B, Key="fresh", VersionId="abc"), "NoSuchVersion")
    refused(lambda: s3.get_object(Bucket=B, Key="fresh", VersionId="abc"), "NoSuchVersion")
    s3.head_object(Bucket=B, Key="fresh")


def races(s, s3):
    """Of many that want to be the first, one is. Of many that count up, none is lost."""
    won, clients = [], [s.client(retries={"total_max_attempts": 1}) for _ in range(8)]

    def first(c, i):
        try:
            c.put_object(Bucket=B, Key="lock", Body=str(i).encode(), IfNoneMatch="*")
            won.append(i)
        except ClientError as e:
            assert e.response["Error"]["Code"] == "PreconditionFailed", e

    def count(c, _):
        done = 0
        while done < 10:
            r = c.get_object(Bucket=B, Key="count")
            try:
                c.put_object(Bucket=B, Key="count", Body=str(int(r["Body"].read()) + 1).encode(), IfMatch=r["ETag"])
                done += 1
            except ClientError as e:
                assert e.response["Error"]["Code"] == "PreconditionFailed", e

    def all_at_once(f):
        wrong = []

        def one(c, i):
            try:
                f(c, i)
            except BaseException as e:
                wrong.append(e)

        t = [threading.Thread(target=one, args=(c, i)) for i, c in enumerate(clients)]
        [x.start() for x in t], [x.join() for x in t]
        assert not wrong, wrong

    all_at_once(first)
    assert len(won) == 1 and s3.get_object(Bucket=B, Key="lock")["Body"].read() == str(won[0]).encode()
    s3.put_object(Bucket=B, Key="count", Body=b"0")
    all_at_once(count)
    assert s3.get_object(Bucket=B, Key="count")["Body"].read() == b"80"

    # new headers, new content, reads and deletes of one key at once: whoever gets a file gets a whole one
    def mix(c, i):
        for n in range(25):
            try:
                if i < 3:
                    b = bytes([i * 25 + n]) * 100_000
                    c.put_object(Bucket=B, Key="mix", Body=b, Metadata={"sum": hashlib.md5(b).hexdigest()})
                elif i == 3:
                    c.copy_object(Bucket=B, Key="mix", CopySource=f"{B}/mix", MetadataDirective="REPLACE", Metadata={"new": "1"})
                elif i == 4:
                    c.delete_objects(Bucket=B, Delete={"Objects": [{"Key": "mix"}, {"Key": "mix2"}]})
                elif i == 5:
                    c.copy_object(Bucket=B, Key="mix2", CopySource=f"{B}/mix")
                else:
                    r = c.get_object(Bucket=B, Key="mix")
                    assert hashlib.md5(r["Body"].read()).hexdigest() == r["ETag"].strip('"')
            except ClientError as e:
                assert e.response["Error"]["Code"] in ("NoSuchKey", "OperationAborted"), e

    all_at_once(mix)
    for k in ["mix", "mix2"]:
        s3.put_object(Bucket=B, Key=k, Body=b"x")


def headers(s, s3):
    s3.put_object(Bucket=B, Key="h", Body=b"x", ContentType="text/html; charset=utf-8", ContentDisposition="attachment", ContentEncoding="aws-chunked,gzip", ContentLanguage="de", Metadata={"a-b": "1  2"})
    r = s3.head_object(Bucket=B, Key="h")
    assert (r["ContentType"], r["ContentDisposition"], r["ContentEncoding"], r["ContentLanguage"], r["Metadata"]) == ("text/html; charset=utf-8", "attachment", "gzip", "de", {"a-b": "1  2"}), r
    r = s3.get_object(Bucket=B, Key="h", ResponseContentType="text/plain", ResponseContentDisposition='inline; filename="a b.txt"', ResponseCacheControl="no-store", ResponseContentEncoding="identity", ResponseContentLanguage="en")
    assert (r["ContentType"], r["ContentDisposition"], r["CacheControl"], r["ContentEncoding"], r["ContentLanguage"]) == ("text/plain", 'inline; filename="a b.txt"', "no-store", "identity", "en"), r
    r, _ = raw(s, s3, "get_object", {"Bucket": B, "Key": "h", "ResponseContentType": "a\r\nSet-Cookie: x=1"})
    assert r.status == 400 and "Set-Cookie" not in r.headers
    # a card can come from elsewhere, as a restore
    cards = s.inside.kalkidb_files.objects
    cards.update_one({"b": B, "k": "h"}, {"$set": {"m": [["a", "ü"], ["b", "x\r\nSet-Cookie: x=1"], ["c d", "1"]], "s": [["crc32", "AAAAAA=="]]}})
    r, _ = raw(s, s3, "get_object", {"Bucket": B, "Key": "h"})
    assert r.headers["x-amz-meta-a"] == "=?UTF-8?B?w7w=?=" and "Set-Cookie" not in r.headers and r.headers["x-amz-meta-b"] == "xSet-Cookie: x=1", r.headers.items()
    assert "x-amz-checksum-crc32" not in r.headers
    r = s3.head_object(Bucket=B, Key="h", ChecksumMode="ENABLED")
    assert r["ChecksumCRC32"] == "AAAAAA==" and r["ChecksumType"] == "FULL_OBJECT", r


def parts(s, s3):
    """A file with a card as an upload in parts makes it."""
    bodies, cards = [os.urandom(n) for n in (1_500_000, 1_200_000, 7)], s.inside.kalkidb_files.objects
    pieces = []
    for i, b in enumerate(bodies):
        s3.put_object(Bucket=B, Key=f"p{i}", Body=b)
        pieces += cards.find_one_and_delete({"b": B, "k": f"p{i}"})["c"]
    s3.put_object(Bucket=B, Key="p", Body=b"")
    whole = b"".join(bodies)
    cards.update_one({"b": B, "k": "p"}, {"$set": {"c": pieces, "n": len(whole), "e": "0" * 32 + "-3", "s": [["crc32", "AAAAAA==-3"]]}})
    assert s3.get_object(Bucket=B, Key="p")["Body"].read() == whole
    for i, b in enumerate(bodies):
        r = s3.get_object(Bucket=B, Key="p", PartNumber=i + 1)
        assert r["Body"].read() == b and r["PartsCount"] == 3 and r["ResponseMetadata"]["HTTPStatusCode"] == 206
        assert s3.head_object(Bucket=B, Key="p", PartNumber=i + 1)["ContentLength"] == len(b)
    refused(lambda: s3.get_object(Bucket=B, Key="p", PartNumber=4), "InvalidPartNumber")
    refused(lambda: s3.get_object(Bucket=B, Key="p", PartNumber=1, Range="bytes=0-1"), "InvalidRequest")
    a = len(bodies[0])
    assert s3.get_object(Bucket=B, Key="p", Range=f"bytes={a - 3}-{a + 2}")["Body"].read() == whole[a - 3 : a + 3]
    assert s3.get_object(Bucket=B, Key="r", PartNumber=1)["ContentLength"] == 3_000_000
    # a copy is one part, so its tag is that of its content and the parts' checksum is not its own
    r = s3.copy_object(Bucket=B, Key="p-copy", CopySource=f"{B}/p")
    assert r["CopyObjectResult"]["ETag"].strip('"') == hashlib.md5(whole).hexdigest()
    r = s3.get_object(Bucket=B, Key="p-copy", ChecksumMode="ENABLED")
    assert r["Body"].read() == whole and r["ChecksumCRC32"] == base64.b64encode(zlib.crc32(whole).to_bytes(4, "big")).decode() and r["ChecksumType"] == "FULL_OBJECT"


def sums(s, s3):
    """The checksums that programs ask for, on copies and on parts, sent or copied."""
    digest = lambda b: base64.b64encode(hashlib.sha256(b).digest()).decode()
    one, two = os.urandom(5 << 20), os.urandom(70_000)
    s3.put_object(Bucket=B, Key="one", Body=one)
    r = s3.copy_object(Bucket=B, Key="one-copy", CopySource=f"{B}/one", ChecksumAlgorithm="SHA256")
    assert r["CopyObjectResult"]["ChecksumSHA256"] == digest(one)
    at = {"Bucket": B, "Key": "sums"}
    u = {**at, "UploadId": s3.create_multipart_upload(**at, ChecksumAlgorithm="SHA256")["UploadId"]}
    first = s3.upload_part_copy(**u, PartNumber=1, CopySource=f"{B}/one")["CopyPartResult"]
    assert first["ChecksumSHA256"] == digest(one)
    second = s3.upload_part(**u, PartNumber=2, Body=two, ChecksumAlgorithm="SHA256")
    s3.complete_multipart_upload(**u, MultipartUpload={"Parts": [{"PartNumber": i, "ETag": p["ETag"], "ChecksumSHA256": p["ChecksumSHA256"]} for i, p in enumerate((first, second), 1)]})
    whole = base64.b64encode(hashlib.sha256(hashlib.sha256(one).digest() + hashlib.sha256(two).digest()).digest()).decode() + "-2"
    assert s3.head_object(**at, ChecksumMode="ENABLED")["ChecksumSHA256"] == whole
    r = s3.get_object(**at, PartNumber=2, ChecksumMode="ENABLED")
    assert r["ChecksumSHA256"] == digest(two) and r["Body"].read() == two
    r = s3.get_object_attributes(**at, ObjectAttributes=["ObjectParts", "Checksum"])
    assert [p["ChecksumSHA256"] for p in r["ObjectParts"]["Parts"]] == [digest(one), digest(two)]


def copies(s, s3):
    body, name = os.urandom(2_500_000), "dir/ü $&+ ?%41.txt"
    s3.create_bucket(Bucket="other")
    tag = s3.put_object(Bucket=B, Key=name, Body=body, ContentType="image/png", CacheControl="no-store", Metadata={"by": "me"})["ETag"]
    r = s3.copy_object(Bucket="other", Key="copy", CopySource={"Bucket": B, "Key": name})
    assert r["CopyObjectResult"]["ETag"] == tag and abs(r["CopyObjectResult"]["LastModified"].timestamp() - time.time()) < 60
    s3.copy_object(Bucket="other", Key="new", CopySource=f"/{B}/{name}", MetadataDirective="REPLACE", Metadata={"n": "2"}, ContentType="text/plain")
    s3.delete_object(Bucket=B, Key=name)
    r = s3.get_object(Bucket="other", Key="copy")
    assert r["Body"].read() == body and (r["ContentType"], r["CacheControl"], r["Metadata"]) == ("image/png", "no-store", {"by": "me"})
    r = s3.get_object(Bucket="other", Key="new")
    assert r["Body"].read() == body and (r["ContentType"], r["Metadata"]) == ("text/plain", {"n": "2"}) and "CacheControl" not in r
    s3.copy_object(Bucket="other", Key="none", CopySource=f"{B}/none")
    assert s3.get_object(Bucket="other", Key="none")["Body"].read() == b""
    # onto itself: other headers, the same content
    o = {"Bucket": "other", "Key": "new", "CopySource": "other/new"}
    refused(lambda: s3.copy_object(**o), "InvalidRequest")
    before = s.db.kalkidb_files.objects.find_one({"b": "other", "k": "new"})["c"]
    s3.copy_object(**o, MetadataDirective="REPLACE", Metadata={"n": "3"})
    assert s.db.kalkidb_files.objects.find_one({"b": "other", "k": "new"})["c"] == before
    r = s3.get_object(Bucket="other", Key="new")
    assert r["Body"].read() == body and r["Metadata"] == {"n": "3"}
    # what is not there, and conditions
    refused(lambda: s3.copy_object(Bucket="other", Key="x", CopySource=f"{B}/absent"), "NoSuchKey")
    refused(lambda: s3.copy_object(Bucket="other", Key="x", CopySource="absent/a"), "NoSuchBucket")
    refused(lambda: s3.copy_object(Bucket="absent", Key="x", CopySource="other/new"), "NoSuchBucket")
    refused(lambda: s3.copy_object(Bucket="other", Key="x", CopySource="other/new?versionId=7"), "NoSuchVersion")
    for more in [{"CopySourceIfMatch": '"x"'}, {"CopySourceIfNoneMatch": tag}, {"CopySourceIfModifiedSince": datetime.now(timezone.utc) + timedelta(days=1)}]:
        refused(lambda: s3.copy_object(Bucket="other", Key="x", CopySource="other/new", **more), "PreconditionFailed")
    s3.copy_object(Bucket="other", Key="x", CopySource="other/new", CopySourceIfMatch=tag)


def many(s, s3):
    keys = [f"many/{i} <&>" for i in range(1000)]
    from concurrent.futures import ThreadPoolExecutor

    with ThreadPoolExecutor(16) as p:
        list(p.map(lambda k: s3.put_object(Bucket=B, Key=k, Body=k.encode()), keys))
    start = time.time()
    r = s3.delete_objects(Bucket=B, Delete={"Objects": [{"Key": k} for k in keys]})
    took = time.time() - start
    assert sorted(d["Key"] for d in r["Deleted"]) == sorted(keys) and not r.get("Errors")
    assert s.db.kalkidb_files.objects.count_documents({"b": B, "k": {"$regex": "^many/"}}) == 0
    print(f"1000 files deleted in {took * 1000:.0f} ms")
    assert took < 5
    tag = s3.put_object(Bucket=B, Key="t1", Body=b"1")["ETag"]
    s3.put_object(Bucket=B, Key="t2", Body=b"2")
    r = s3.delete_objects(Bucket=B, Delete={"Quiet": True, "Objects": [{"Key": "t1", "ETag": tag}, {"Key": "t2", "ETag": tag}, {"Key": "r", "VersionId": "7"}, {"Key": "absent"}]})
    assert "Deleted" not in r and {(e["Key"], e["Code"]) for e in r["Errors"]} == {("t2", "PreconditionFailed"), ("r", "NoSuchVersion")}, r
    refused(lambda: s3.head_object(Bucket=B, Key="t1"), "404")
    s3.head_object(Bucket=B, Key="t2"), s3.head_object(Bucket=B, Key="r")
    refused(lambda: s3.delete_objects(Bucket="absent", Delete={"Objects": [{"Key": "a"}]}), "NoSuchBucket")
    refused(lambda: s3.delete_objects(Bucket=B, Delete={"Objects": [{"Key": "a"}] * 1001}), "MalformedXML")


def unclear(s, s3):
    """The other members don't confirm a card in time: the answer is an error, but the card is there, and so its content has to be."""
    s3.put_object(Bucket=B, Key="u2", Body=b"old")
    for command, key, more in [("findAndModify", "u1", {}), ("insert", "u3", {"IfNoneMatch": "*"}), ("findAndModify", "u2", {})]:
        data = {"failCommands": [command], "appName": "KalkiDB files", "writeConcernError": {"code": 64, "errmsg": "waiting for replication timed out"}}
        s.db.admin.command("configureFailPoint", "failCommand", mode={"times": 1}, data=data)
        refused(lambda: s3.put_object(Bucket=B, Key=key, Body=b"new", **more), "ServiceUnavailable")
        assert s3.get_object(Bucket=B, Key=key)["Body"].read() == b"new", key
    data = {"failCommands": ["findAndModify"], "appName": "KalkiDB files", "errorCode": 14031}
    s.db.admin.command("configureFailPoint", "failCommand", mode={"times": 1}, data=data)
    refused(lambda: s3.put_object(Bucket=B, Key="u2", Body=b"newer"), "InsufficientStorage")
    assert s3.get_object(Bucket=B, Key="u2")["Body"].read() == b"new"


with Server("--setParameter", "enableTestCommands=true", inside=True) as s:
    s3 = s.client(request_checksum_calculation="when_required", response_checksum_validation="when_required", max_pool_connections=32)
    # (these clients have no checksums in trailers either: signatures.py is about them)
    client = s.client
    s.client = lambda **more: client(**{"request_checksum_calculation": "when_required", "response_checksum_validation": "when_required", **more})
    s3.create_bucket(Bucket=B)
    for f in [ranges, conditions, races, headers, parts, sums, copies, many, unclear]:
        f(s, s3)
        print(f.__name__, "ok")
    named = blobs_named(s)
    assert len(named) == len(set(named)), "a blob belongs to one card"
    s.stop(kill=True)
    s.start()
    s3 = s.client()
    for d in s.db.kalkidb_files.objects.find():
        body = s3.get_object(Bucket=d["b"], Key=d["k"])["Body"].read()
        assert len(body) == d["n"] and ("-" in d["e"] or hashlib.md5(body).hexdigest() == d["e"]), d["k"]
print("ok")

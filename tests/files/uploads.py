"""Uploads in parts: in any order, sent twice, ended twice, given up, listed, copied from other files, and killed at any moment.
Run: python3 tests/files/uploads.py"""
import hashlib, io, os, random, threading, time
from concurrent.futures import ThreadPoolExecutor
import bson, pymongo
from boto3.s3.transfer import TransferConfig
from botocore.exceptions import BotoCoreError, ClientError
from server import Server

MB = 1 << 20
B = "films"


def refused(f, *codes):
    try:
        f()
    except ClientError as e:
        assert e.response["Error"]["Code"] in codes, e
    else:
        raise AssertionError(f"not refused: {codes}")


def md5(b):
    return hashlib.md5(b).hexdigest()


def etag(parts):
    return f"{md5(b''.join(hashlib.md5(p).digest() for p in parts))}-{len(parts)}"


class Upload:
    """One upload, with the calls that it needs."""

    def __init__(self, s3, key, **more):
        self.s3, self.at = s3, {"Bucket": B, "Key": key}
        self.at["UploadId"] = s3.create_multipart_upload(**self.at, **more)["UploadId"]
        self.sent = {}

    def part(self, n, body):
        r = self.s3.upload_part(**self.at, PartNumber=n, Body=body)
        assert r["ETag"] == f'"{md5(body)}"'
        self.sent[n] = r["ETag"]

    def finish(self, *numbers, **more):
        parts = [{"PartNumber": n, "ETag": self.sent[n]} for n in numbers or sorted(self.sent)]
        return self.s3.complete_multipart_upload(**self.at, MultipartUpload={"Parts": parts}, **more)

    def abort(self):
        self.s3.abort_multipart_upload(**self.at)


def content(s3, key):
    return s3.get_object(Bucket=B, Key=key)["Body"].read()


def basics(s, s3):
    a, b, c = os.urandom(5 * MB), os.urandom(5 * MB + 1), b"end"
    u = Upload(s3, "a/ü &<1>", ContentType="video/mp4", Metadata={"by": "me"}, CacheControl="no-store")
    refused(lambda: s3.get_object(Bucket=B, Key="a/ü &<1>"), "NoSuchKey")
    u.part(7, c)
    u.part(2, os.urandom(5 * MB))
    u.part(2, b)  # takes the place of the first
    u.part(1, a)
    u.part(3, b"not named at the end")
    r = u.finish(1, 2, 7)
    assert r["ETag"] == f'"{etag([a, b, c])}"' and r["Key"] == "a/ü &<1>", r
    r = s3.get_object(Bucket=B, Key="a/ü &<1>")
    assert r["Body"].read() == a + b + c and r["ContentType"] == "video/mp4" and r["Metadata"] == {"by": "me"} and r["CacheControl"] == "no-store"
    assert u.finish(1, 2, 7)["ETag"] == r["ETag"]  # the answer was lost
    refused(lambda: u.finish(1, 2), "NoSuchUpload")
    refused(lambda: u.part(1, a), "NoSuchUpload")
    refused(u.abort, "NoSuchUpload")
    db = s.db.kalkidb_files
    assert not db.uploads.count_documents({}) and not db.parts.count_documents({})
    one = Upload(s3, "one")
    one.part(1, b"")
    one.finish()
    assert content(s3, "one") == b""


def refusals(s3):
    u, small, large = Upload(s3, "r"), b"small", os.urandom(5 * MB)
    u.part(1, small)
    u.part(2, large)
    u.part(3, small)
    refused(u.finish, "EntityTooSmall")
    refused(lambda: u.finish(3, 2), "InvalidPartOrder")
    refused(lambda: u.finish(2, 2), "InvalidPartOrder")
    u.sent[4] = u.sent[3]
    refused(lambda: u.finish(2, 4), "InvalidPart")
    u.sent[3] = u.sent[2]
    refused(lambda: u.finish(2, 3), "InvalidPart")
    u.sent[3] = u.sent[1]
    refused(lambda: u.finish(2, 3, MpuObjectSize=5), "InvalidRequest")
    refused(lambda: u.part(0, b""), "InvalidArgument")
    refused(lambda: u.part(10_001, b""), "InvalidArgument")
    refused(lambda: s3.upload_part(Bucket=B, Key="other", UploadId=u.at["UploadId"], PartNumber=1, Body=b""), "NoSuchUpload")
    refused(lambda: s3.upload_part(Bucket=B, Key="r", UploadId="../é", PartNumber=1, Body=b""), "NoSuchUpload")
    refused(lambda: s3.create_multipart_upload(Bucket="none", Key="r"), "NoSuchBucket")
    s3.put_object(Bucket=B, Key="r", Body=b"old")
    refused(lambda: u.finish(2, 3, IfNoneMatch="*"), "PreconditionFailed")
    refused(lambda: u.finish(2, 3, IfMatch='"other"'), "PreconditionFailed")
    assert content(s3, "r") == b"old"
    u.finish(2, 3, IfMatch=md5(b"old"))
    assert content(s3, "r") == large + small
    u = Upload(s3, "gone")
    u.part(1, small)
    u.abort()
    refused(u.finish, "NoSuchUpload")
    refused(lambda: content(s3, "gone"), "NoSuchKey")


def lists(s3):
    u = Upload(s3, "l", ChecksumAlgorithm="CRC32")
    for n in range(1, 6):
        u.part(n * 10, bytes(n))
    pages = list(s3.get_paginator("list_parts").paginate(**u.at, PaginationConfig={"PageSize": 2}))
    assert [[(p["PartNumber"], p["Size"]) for p in x["Parts"]] for x in pages] == [[(10, 1), (20, 2)], [(30, 3), (40, 4)], [(50, 5)]]
    assert pages[0]["ChecksumAlgorithm"] == "CRC32" and pages[0]["Parts"][0]["ETag"] == u.sent[10]
    u.abort()
    refused(lambda: s3.list_parts(**u.at), "NoSuchUpload")
    all = [Upload(s3, k) for k in ["a", "b/1", "b/1", "b/2", "b0", "c/ü", "d&"]]

    def seen(size, **more):
        o = []
        for x in s3.get_paginator("list_multipart_uploads").paginate(Bucket=B, PaginationConfig={"PageSize": size}, **more):
            now = [(u["Key"], u["UploadId"]) for u in x.get("Uploads", [])] + [p["Prefix"] for p in x.get("CommonPrefixes", [])]
            assert len(now) <= size
            o += now
        return o

    ids = [(u.at["Key"], u.at["UploadId"]) for u in all]
    for size in (1, 2, 3, 7, 1000):
        assert seen(size) == ids, size
        assert seen(size, Prefix="b/") == ids[1:4]
        assert set(seen(size, Delimiter="/")) == {ids[0], "b/", ids[4], "c/", ids[6]} and len(seen(size, Delimiter="/")) == 5, size
        assert seen(size, Prefix="b/", Delimiter="/") == ids[1:4]
        assert seen(size, Prefix="none") == []
    [u.abort() for u in all]
    assert seen(1000) == []


def copies(s3):
    b = os.urandom(12 * MB)
    s3.put_object(Bucket=B, Key="from ü+", Body=b)
    s3.copy({"Bucket": B, "Key": "from ü+"}, B, "to", Config=TransferConfig(multipart_threshold=5 * MB, multipart_chunksize=5 * MB))
    assert content(s3, "to") == b
    u = Upload(s3, "to")
    copy = lambda **more: s3.upload_part_copy(**u.at, PartNumber=1, **{"CopySource": {"Bucket": B, "Key": "from ü+"}, **more})
    assert copy()["CopyPartResult"]["ETag"] == f'"{md5(b)}"'
    refused(lambda: copy(CopySourceRange=f"bytes=0-{len(b)}"), "InvalidRange")
    refused(lambda: copy(CopySourceRange="bytes=5-"), "InvalidArgument")
    refused(lambda: copy(CopySource=f"{B}/none"), "NoSuchKey")
    refused(lambda: copy(CopySourceIfMatch="other"), "PreconditionFailed")
    s3.delete_object(Bucket=B, Key="from ü+")
    s3.delete_object(Bucket=B, Key="to")
    u.sent[1] = f'"{md5(b)}"'
    u.finish()
    assert content(s3, "to") == b  # has nothing of the file that it was copied from


def after_a_crash(s, s3):
    """A crash after the card was written leaves the documents of the upload: here they are put back."""
    db = s.inside.kalkidb_files
    a, b, c = os.urandom(5 * MB), b"second", b"third"

    def left(key):
        u = Upload(s3, key)
        u.part(1, a)
        u.part(2, b)
        u.part(3, c)
        docs = list(db.uploads.find()), list(db.parts.find())
        u.finish(1, 2)
        assert not db.parts.count_documents({})
        db.uploads.insert_many(docs[0])
        db.parts.insert_many(docs[1])
        return u

    def clean():
        assert not db.uploads.count_documents({}) and not db.parts.count_documents({})

    u = left("again")
    u.finish(1, 2)
    clean()
    assert content(s3, "again") == a + b
    u = left("again")
    db.parts.delete_one({"n": 1})
    u.finish(1, 2)
    clean()
    assert content(s3, "again") == a + b
    left("aborted").abort()
    clean()
    assert content(s3, "aborted") == a + b
    u = left("part")
    u.part(2, b"new")
    assert content(s3, "part") == a + b
    u.finish(1, 2)
    assert content(s3, "part") == a + b"new"
    clean()
    for replace, there in (lambda k: s3.put_object(Bucket=B, Key=k, Body=b"other"), [5]), (lambda k: s3.delete_object(Bucket=B, Key=k), []):
        # what has come since stays, also if whoever didn't get the answer ends the upload once more
        u = left("late")
        replace("late")
        clean()
        refused(lambda: u.finish(1, 2), "NoSuchUpload")
        assert [f["Size"] for f in s3.list_objects_v2(Bucket=B, Prefix="late").get("Contents", [])] == there


def at_once(s3):
    """Ending, giving up and new parts at the same moment: one wins, and the file is whole."""
    a, x, y = os.urandom(5 * MB), b"x" * 1000, b"y" * 1000
    for turn in range(25):
        key = f"race{turn % 3}"
        u = Upload(s3, key)
        u.part(1, a)
        u.part(2, x)
        first = dict(u.sent)
        done, start = [], threading.Barrier(4)

        def run(name, f):
            start.wait()
            time.sleep(random.random() * 0.01)
            try:
                f()
                done.append(name)
            except ClientError as e:
                assert e.response["Error"]["Code"] in ("NoSuchUpload", "InvalidPart"), e

        end = lambda: s3.complete_multipart_upload(**u.at, MultipartUpload={"Parts": [{"PartNumber": n, "ETag": e} for n, e in first.items()]})
        other = (lambda: s3.upload_part(**u.at, PartNumber=2, Body=y)) if turn % 2 else u.abort
        jobs = [("end", end), ("end", end), ("other", other), ("other", other)]
        threads = [threading.Thread(target=run, args=j) for j in jobs]
        [t.start() for t in threads]
        [t.join() for t in threads]
        assert done
        if "end" in done:
            assert content(s3, key) == a + x, (turn, done)
        elif turn % 2:
            u.sent[2] = f'"{md5(y)}"'
            u.finish()
            assert content(s3, key) == a + y
        s3.delete_object(Bucket=B, Key=key)


def killed(s, client):
    """Files that are uploaded while the server is killed are there and whole, or not there."""
    bodies = {}
    for turn in range(6):
        s3, stop = client(), threading.Event()

        def send(i):
            n = 0
            while not stop.is_set():
                key, body = f"k{turn}-{i}-{n % 2}-{n}", random.randbytes(11 * MB + i)
                bodies[key] = md5(body), False
                try:
                    s3.upload_fileobj(io.BytesIO(body), B, key, Config=TransferConfig(multipart_threshold=5 * MB, multipart_chunksize=5 * MB))
                    bodies[key] = md5(body), True
                except (ClientError, BotoCoreError, Exception):
                    return
                n += 1

        threads = [threading.Thread(target=send, args=(i,)) for i in range(4)]
        [t.start() for t in threads]
        time.sleep(0.6 + random.random())
        s.stop(kill=True)
        stop.set()
        [t.join() for t in threads]
        s.start()
    s3, there = client(), 0
    for key, (sum, sure) in bodies.items():
        try:
            assert md5(content(s3, key)) == sum, key
            there += 1
        except ClientError as e:
            assert e.response["Error"]["Code"] == "NoSuchKey" and not sure, (key, e)
    assert there
    return f"{there} of {len(bodies)} files"


def many_parts(s, s3):
    """10,000 parts. Only their documents are made here, as sending them all takes long; the first and the last are real."""
    db, a, z = s.inside.kalkidb_files, os.urandom(5 * MB), b"the end"
    u = Upload(s3, "many")
    u.part(1, a)
    u.part(10_000, z)
    first = db.parts.find_one({"n": 1})
    # (all name the blob of the first)
    db.parts.insert_many([{**{k: v for k, v in first.items() if k != "_id"}, "n": n} for n in range(2, 10_000)])
    for n in range(2, 10_000):
        u.sent[n] = u.sent[1]
    start = time.time()
    u.finish()
    took = time.time() - start
    r = s3.head_object(Bucket=B, Key="many")
    assert r["ContentLength"] == 9_999 * len(a) + len(z) and r["ETag"].endswith('-10000"')
    card = db.objects.find_one({"k": "many"})
    assert len(card["c"]) == 10_000 and not db.parts.count_documents({})
    s3.delete_object(Bucket=B, Key="many")
    return f"ended in {took:.2f} s, card of {len(bson.encode(card)) >> 10} KB"


with Server(inside=True) as s:
    client = lambda: s.client(max_pool_connections=50)
    s3 = client()
    s3.create_bucket(Bucket=B)
    for name, f in {
        "basics": lambda: basics(s, s3),
        "refusals": lambda: refusals(s3),
        "lists": lambda: lists(s3),
        "copies": lambda: copies(s3),
        "after a crash": lambda: after_a_crash(s, s3),
        "at once": lambda: at_once(s3),
        "10,000 parts": lambda: many_parts(s, s3),
        "killed": lambda: killed(s, client),
    }.items():
        start = time.time()
        said = f()
        print(f"{name}: ok, {time.time() - start:.1f} s", said or "", flush=True)
print("ok")

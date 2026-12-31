"""The odd sides: far more connections than there are places, thousands of buckets, very many files in one folder, and the longest names.
Run: python3 tests/files/odd.py [buckets] [files in one folder]"""
import concurrent.futures as cf, multiprocessing, os, socket, sys, threading, time, urllib.parse
from lab import LONG, Line, code_of, keys_of, memory, refused, secret, sha, until
from server import Server

BUCKETS = int(sys.argv[1]) if len(sys.argv) > 1 else 10_000 if LONG else 2_000
FILES = int(sys.argv[2]) if len(sys.argv) > 2 else 1_000_000 if LONG else 20_000
said = []


def tell(text):
    said.append(text)
    print("ok ", text, flush=True)


def crowd(s):
    """600 clients at once, and then 300 links that stop in the middle of an upload, for 256 places. Whoever is refused is told so and
    can try again, and those with a key of their own still get their places."""
    s.s3.create_bucket(Bucket="crowd")
    s.s3.put_object(Bucket="crowd", Key="shared", Body=(shared := os.urandom(400_000)))
    before, start, gate = memory(s.process.pid), time.monotonic(), threading.Barrier(600)

    def one(n):
        c, b = s.client(retries={"mode": "standard", "total_max_attempts": 10}, max_pool_connections=1), os.urandom(100_000)
        gate.wait()
        c.put_object(Bucket="crowd", Key=f"{n}", Body=b)
        assert c.get_object(Bucket="crowd", Key="shared")["Body"].read() == shared
        return n, sha(b)
    with cf.ThreadPoolExecutor(600) as pool:
        sums = dict(pool.map(one, range(600)))
    took = time.monotonic() - start
    for n, h in sums.items():
        assert sha(s.s3.get_object(Bucket="crowd", Key=f"{n}")["Body"].read()) == h

    b, held = os.urandom(100_000), []
    for n in range(300):
        path = s.s3.generate_presigned_url("put_object", Params={"Bucket": "crowd", "Key": f"half {n}"}, ExpiresIn=600).split(str(s.s3_port), 1)[1]
        c = socket.create_connection(("127.0.0.1", s.s3_port), 20)
        c.sendall(f"PUT {path} HTTP/1.1\r\nHost: 127.0.0.1:{s.s3_port}\r\nContent-Length: {len(b)}\r\n\r\n".encode() + b[:50_000])
        held.append((n, c))
    time.sleep(.5)
    assert s.client().get_object(Bucket="crowd", Key="shared")["Body"].read() == shared
    grown = memory(s.process.pid) - before
    done = []
    for n, c in held:
        try:
            c.sendall(b[50_000:])
            if b" 200 " in c.recv(4096).split(b"\r\n")[0]:
                done.append(n)
        except OSError:
            pass
        c.close()
    until(lambda: not code_of(lambda: s.client().get_object(Bucket="crowd", Key="shared")), 10, "a place is free again")
    assert 100 <= len(done) <= 128, len(done)
    assert set(keys_of(s.s3, "crowd", Prefix="half ")) >= {f"half {n}" for n in done}
    assert all(s.s3.get_object(Bucket="crowd", Key=f"half {n}")["Body"].read() == b for n in done)
    assert grown < 400, f"{grown:.0f} MB more memory"
    tell(f"600 clients at once are done in {took:.1f} s; of 300 that stop halfway {len(done)} get a place, others are told to try again; {grown:.0f} MB more memory")


def names(s):
    """1,024 bytes are allowed, whatever they are, wherever a name is written."""
    s.s3.create_bucket(Bucket="names")
    long = ["k" * 1024, "é" * 512, "😀" * 256, "/" * 1024, "%" * 1024, "&" * 1024, "a/" * 512, " " * 1024, "\x01\x7f" * 512, "'\"<>" * 256]
    for k in long:
        s.s3.put_object(Bucket="names", Key=k, Body=k.encode())
        assert s.s3.get_object(Bucket="names", Key=k)["Body"].read() == k.encode()
        s.s3.copy_object(Bucket="names", Key=k, CopySource={"Bucket": "names", "Key": k}, MetadataDirective="REPLACE", Metadata={"a": "b"})
        u = s.s3.create_multipart_upload(Bucket="names", Key=k)["UploadId"]
        e = s.s3.upload_part(Bucket="names", Key=k, UploadId=u, PartNumber=1, Body=b"x")["ETag"]
        # (XML can't have the byte 1, so whoever may meet such names asks for them in another writing, as boto3 does for lists of files)
        assert [urllib.parse.unquote(x["Key"]) for x in s.s3.list_multipart_uploads(Bucket="names", EncodingType="url")["Uploads"]] == [k], repr(k)[:20]
        s.s3.complete_multipart_upload(Bucket="names", Key=k, UploadId=u, MultipartUpload={"Parts": [{"PartNumber": 1, "ETag": e}]})
        refused(lambda: s.s3.put_object(Bucket="names", Key=k + "x", Body=b""), "KeyTooLongError")
    assert sorted(keys_of(s.s3, "names")) == sorted(long)
    assert sorted(keys_of(s.s3, "names", PaginationConfig={"PageSize": 1})) == sorted(long)
    # a request that deletes as many as it may, all with long names that XML makes longer
    many = [f"{i:04}" + "&" * 1020 for i in range(1000)]
    line = Line(s.s3_port, secret(s))
    for k in many:
        status, _, b = line.ask("PUT", "/names/" + k, b"")
        assert status == 200, b
    assert len(keys_of(s.s3, "names")) == 1010
    r = s.s3.delete_objects(Bucket="names", Delete={"Objects": [{"Key": k} for k in many]})
    assert len(r["Deleted"]) == 1000 and not r.get("Errors")
    assert sorted(keys_of(s.s3, "names")) == sorted(long)
    # (a list of names is XML too, so one that it can't have is deleted by itself, as with S3. Nothing of such a list is done)
    fit = [k for k in long if "\x01" not in k]
    refused(lambda: s.s3.delete_objects(Bucket="names", Delete={"Objects": [{"Key": k} for k in long]}), "MalformedXML")
    [s.s3.delete_object(Bucket="names", Key=k) for k in long if k not in fit]
    assert len(s.s3.delete_objects(Bucket="names", Delete={"Objects": [{"Key": k} for k in fit]})["Deleted"]) == len(fit)
    s.s3.delete_bucket(Bucket="names")
    tell("names of 1,024 bytes of every kind, and 1,000 of them deleted at once")


def send(port, who, what, first, step, n):
    c = Line(port, who)
    for i in range(first, n, step):
        path, body = (f"/b{i:06}", None) if what == "buckets" else (f"/folder/one/{i:08}.txt", b"%d" % i)
        status, _, b = c.ask("PUT", path, body)
        assert status == 200, (path, status, b)


def together(s, what, n):
    t = time.monotonic()
    with multiprocessing.Pool(8) as p:
        p.starmap(send, [(s.s3_port, secret(s), what, i, 8, n) for i in range(8)])
    return n / (time.monotonic() - t)


def timed(f):
    t = time.monotonic()
    r = f()
    return r, (time.monotonic() - t) * 1000


def buckets(s):
    there = len(s.s3.list_buckets()["Buckets"])
    rate = together(s, "buckets", BUCKETS)
    all, whole = timed(lambda: s.s3.list_buckets()["Buckets"])
    assert len(all) == BUCKETS + there
    pages, more = [], {}
    while True:
        r = s.s3.list_buckets(MaxBuckets=900, **more)
        pages += [b["Name"] for b in r["Buckets"]]
        if "ContinuationToken" not in r:
            break
        more = {"ContinuationToken": r["ContinuationToken"]}
    assert pages == [b["Name"] for b in all]
    s.s3.put_object(Bucket=f"b{BUCKETS // 2:06}", Key="k", Body=b"x")
    _, one = timed(lambda: s.s3.list_objects_v2(Bucket=f"b{BUCKETS // 2:06}"))
    refused(lambda: s.s3.delete_bucket(Bucket=f"b{BUCKETS // 2:06}"), "BucketNotEmpty")
    s.s3.delete_bucket(Bucket="b000000")
    tell(f"{BUCKETS} buckets, made at {rate:.0f} a second: all listed in {whole:.0f} ms, one of them in {one:.0f} ms")


def folder(s):
    s.s3.create_bucket(Bucket="folder")
    rate = together(s, "files", FILES)
    list_ = lambda **o: timed(lambda: s.s3.list_objects_v2(Bucket="folder", **o))
    r, first = list_(Prefix="one/", Delimiter="/")
    assert len(r["Contents"]) == 1000 and r["IsTruncated"]
    r, last = list_(Prefix="one/", Delimiter="/", StartAfter=f"one/{FILES - 11:08}.txt")
    assert len(r["Contents"]) == 10 and not r["IsTruncated"]
    r, groups = list_(Delimiter="/")
    assert [p["Prefix"] for p in r["CommonPrefixes"]] == ["one/"] and "Contents" not in r
    all, walk = timed(lambda: keys_of(s.s3, "folder"))
    assert all == [f"one/{i:08}.txt" for i in range(FILES)]
    s.stop(kill=True)
    _, start = timed(s.start)
    t = time.monotonic()
    for i in range(0, FILES, 1000):
        assert not s.s3.delete_objects(Bucket="folder", Delete={"Quiet": True, "Objects": [{"Key": k} for k in all[i:i + 1000]]}).get("Errors")
    gone = FILES / (time.monotonic() - t)
    s.s3.delete_bucket(Bucket="folder")
    tell(f"{FILES} files in one folder, stored at {rate:.0f} a second: its first page {first:.0f} ms, its last {last:.0f} ms, the folder itself {groups:.0f} ms, all {walk / 1000:.1f} s, "
         f"a start after a kill {start:.0f} ms, deleted at {gone:.0f} a second")


if __name__ == "__main__":
    with Server() as s:
        crowd(s)
        names(s)
        buckets(s)
        folder(s)
        with open(s.dir + "/out.log", errors="replace") as f:
            assert "panicked" not in f.read()
    print("ok:", "; ".join(said))

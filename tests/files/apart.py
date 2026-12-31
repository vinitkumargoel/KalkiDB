"""Members of a replica set that don't have the newest: what the primary has let go of takes no room on the others either, and one that hears of no
primary gives nothing out. Run: python3 tests/files/apart.py"""
import os, shutil, tempfile, time
import pymongo
from lab import code_of, until
from server import Server
import space


def members():
    dir = tempfile.mkdtemp()
    key = space.key_file(dir)
    all = [Server("--replSet", "rs", "--keyFile", key, dir=tempfile.mkdtemp()) for _ in range(3)]
    try:
        run(all)
    finally:
        for s in all:
            s.process.kill()
            s.process.wait()
            shutil.rmtree(s.dir)
        shutil.rmtree(dir)


def run(all):
    bare = pymongo.MongoClient("127.0.0.1", all[0].port, directConnection=True).admin
    bare.command("replSetInitiate", {"_id": "rs", "members": [{"_id": i, "host": f"127.0.0.1:{s.port}", "priority": 2 if i == 0 else 1} for i, s in enumerate(all)],
                                     "settings": {"electionTimeoutMillis": 2000, "heartbeatIntervalMillis": 300}})
    until(lambda: bare.command("hello")["isWritablePrimary"], 30, "a primary")
    bare.command("createUser", "root", pwd="root", roles=["root"])
    first, others = all[0], all[1:]
    for s in others:
        until(lambda: code_of(lambda: s.db.admin.command("ping")) is None, 30, "the user is on all members")
        s.made = first.key and first.made
    until(lambda: code_of(lambda: first.s3.create_bucket(Bucket="box")) is None, 30, "a bucket")

    # one name, again and again
    for i in range(60):
        first.s3.put_object(Bucket="box", Key=f"k{i % 2}", Body=os.urandom(300_000))
    u = first.s3.create_multipart_upload(Bucket="box", Key="none")["UploadId"]
    first.s3.upload_part(Bucket="box", Key="none", UploadId=u, PartNumber=1, Body=b"x" * 100_000)
    first.s3.abort_multipart_upload(Bucket="box", Key="none", UploadId=u)
    blobs = lambda s: s.db.admin.command("serverStatus")["files"]["blobs"]
    for s in all:
        until(lambda: blobs(s) == 2, 20, "only what files need is kept")
    read = lambda s: s.s3.get_object(Bucket="box", Key="k1")["Body"].read()
    body = read(first)
    assert all_equal(read(s) for s in others) and read(others[0]) == body

    # without a majority there is no primary, and the one that is left can't know what has changed since
    last = others[1]
    for s in all[:2]:
        s.stop(kill=True)
    start = time.monotonic()
    until(lambda: code_of(lambda: read(last)) == "ServiceUnavailable", 60, "it gives out nothing old")
    took = time.monotonic() - start
    assert took > 15, "it was too quick: a new primary needs a moment"
    assert code_of(lambda: last.s3.list_buckets()) == "ServiceUnavailable"
    for s in all[:2]:
        s.start()
        s.made = last.made
    until(lambda: code_of(lambda: read(last)) is None, 60, "it goes on with the others")
    for s in all:
        until(lambda: code_of(lambda: read(s)) is None and read(s) == body, 60, "all are there again")
    print(f"three members: ok, {took:.0f} s until the last one refused", flush=True)


def all_equal(some):
    return len(set(some)) == 1


members()
print("ok")

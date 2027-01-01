"""What the server counts: files and bytes of each bucket, limits, requests, and when keys were used. Run: python3 tests/files/counts.py"""
import concurrent.futures, glob, http.client, json, random, shutil, socket, tempfile, time
import pymongo
from botocore.exceptions import ClientError
from bson.int64 import Int64
from pymongo.errors import OperationFailure
from lab import Line, code_of, refused, secret, sign, until
from server import Server

MB = 1 << 20
blob = random.Random(5).randbytes(16 * MB)
status = lambda s: s.db.admin.command("filesStatus")
bucket = lambda s, name: next(b for b in status(s)["buckets"] if b["name"] == name)
has = lambda s, name: tuple(bucket(s, name)[k] for k in ("files", "bytes"))


def limit(s, name, **most):
    """As the dashboard's settings of a bucket do it. Only a member may write there."""
    change = {"$set": {"most": {k: Int64(v) for k, v in most.items()}}} if most else {"$unset": {"most": 1}}
    assert s.inside.kalkidb_files.buckets.update_one({"_id": name}, change).matched_count == 1


def counts(s):
    """Files and bytes against a model, under changes of all kinds."""
    c, model = s.s3, {}
    for b in "one", "two", "three":
        c.create_bucket(Bucket=b)
    assert has(s, "one") == (0, 0) and "most" not in bucket(s, "one") and bucket(s, "one")["at"]
    r = random.Random(1)
    for i in range(300):
        b, k = r.choice(("one", "two")), f"k{r.randrange(40)}"
        if r.random() < .3:
            c.delete_object(Bucket=b, Key=k)
            model.pop((b, k), None)
        else:
            n = r.randrange(5000)
            c.put_object(Bucket=b, Key=k, Body=blob[:n])
            model[b, k] = n
        if i % 30 == 0:
            for b in "one", "two":
                sizes = [n for (x, _), n in model.items() if x == b]
                assert has(s, b) == (len(sizes), sum(sizes)), i
    some = [k for b, k in model if b == "one"][:10]
    c.delete_objects(Bucket="one", Delete={"Objects": [{"Key": k} for k in some]})
    left = [n for (b, k), n in model.items() if b == "one" and k not in some]
    assert has(s, "one") == (len(left), sum(left)) and has(s, "three") == (0, 0)
    # parts count apart until the upload ends
    u = c.create_multipart_upload(Bucket="three", Key="big")["UploadId"]
    e = [c.upload_part(Bucket="three", Key="big", UploadId=u, PartNumber=n, Body=blob[:5 * MB])["ETag"] for n in (1, 2)]
    st = status(s)
    assert st["uploads"] == {"count": 1, "bytes": 10 * MB} and has(s, "three") == (0, 0) and bucket(s, "three")["partBytes"] == 10 * MB, st
    c.complete_multipart_upload(Bucket="three", Key="big", UploadId=u, MultipartUpload={"Parts": [{"PartNumber": n + 1, "ETag": x} for n, x in enumerate(e)]})
    assert status(s)["uploads"] == {"count": 0, "bytes": 0} and has(s, "three") == (1, 10 * MB) and "partBytes" not in bucket(s, "three")
    # older versions count apart, and a mark that a file was deleted is none
    card = lambda **more: {"b": "three", "k": "big", "e": "", "t": "", "at": st["traffic"]["since"], "c": [], **more}
    s.inside.kalkidb_files.versions.insert_many([card(v="1", n=Int64(7)), card(v="2", n=Int64(8)), card(v="3", n=Int64(0), gone=True)])
    b = bucket(s, "three")
    assert (b["files"], b["oldFiles"], b["oldBytes"]) == (1, 2, 15), b
    s.inside.kalkidb_files.versions.drop()
    st = status(s)
    assert st["disk"]["free"] < st["disk"]["total"] and st["blobs"] > 0 and st["volumeBytes"] >= st["bytes"] and st["hurt"] == [] and "missing" not in st and "counting" not in st
    before = {b["name"]: has(s, b["name"]) for b in st["buckets"]}
    for kill in False, True:
        s.stop(kill)
        s.start()
        assert before == {b: has(s, b) for b in before}, kill


def rights(s):
    s.db.admin.command("createUser", "looks", pwd="x", roles=[{"role": "read", "db": "kalkidb_files"}])
    s.db.admin.command("createUser", "other", pwd="x", roles=[{"role": "readWrite", "db": "app"}])
    at = lambda u: pymongo.MongoClient("127.0.0.1", s.port, username=u, password="x", directConnection=True).admin
    assert at("looks").command("filesStatus")["buckets"]
    try:
        at("other").command("filesStatus")
        raise AssertionError("others see the files")
    except OperationFailure as e:
        assert e.code == 13, e


def limits(s):
    c = s.s3
    # (a start brings back what was deleted before it, until the sweep)
    spare = lambda: status(s)["blobs"] - sum(len(o["c"]) for o in s.db.kalkidb_files.objects.find())
    before = spare()
    put = lambda k, n, b="small": (lambda: c.put_object(Bucket=b, Key=k, Body=blob[:n]))
    c.create_bucket(Bucket="small")
    limit(s, "small", bytes=10 * MB, files=20)
    assert bucket(s, "small")["most"] == {"bytes": 10 * MB, "files": 20}
    put("a", 6 * MB)()
    refused(put("b", 5 * MB), "QuotaExceeded")
    put("b", 4 * MB)()                                              # full to the last byte
    refused(put("c", 1), "QuotaExceeded")
    put("c", 0)()
    put("b", 4 * MB)()                                              # in the place of as much
    refused(put("b", 4 * MB + 1), "QuotaExceeded")
    c.copy_object(Bucket="small", Key="b", CopySource="small/b", MetadataDirective="REPLACE", Metadata={"x": "y"})
    refused(lambda: c.copy_object(Bucket="small", Key="d", CopySource="small/b"), "QuotaExceeded")
    c.delete_object(Bucket="small", Key="b")
    put("d", 4 * MB)()                                              # at once
    c.delete_objects(Bucket="small", Delete={"Objects": [{"Key": "a"}, {"Key": "d"}, {"Key": "c"}]})
    # the number of files
    limit(s, "small", files=3)
    for k in "abc":
        put(k, 10)()
    refused(put("d", 10), "QuotaExceeded")
    put("a", 100)()
    c.delete_object(Bucket="small", Key="a")
    put("d", 10)()
    # less than there is: nothing goes, what takes no more is taken
    limit(s, "small", bytes=5)
    refused(put("d", 11), "QuotaExceeded")
    put("d", 9)()
    limit(s, "small")
    put("e", MB)()
    c.delete_objects(Bucket="small", Delete={"Objects": [{"Key": k} for k in "abcde"]})

    # parts
    limit(s, "small", bytes=16 * MB)
    u = c.create_multipart_upload(Bucket="small", Key="big")["UploadId"]
    part = lambda n, size: c.upload_part(Bucket="small", Key="big", UploadId=u, PartNumber=n, Body=blob[:size])["ETag"]
    e = [part(1, 5 * MB), part(2, 5 * MB), part(3, 6 * MB)]
    refused(lambda: part(4, 1), "QuotaExceeded")
    refused(put("x", 1), "QuotaExceeded")
    e[1] = part(2, 5 * MB)                                          # once more
    refused(lambda: c.upload_part_copy(Bucket="small", Key="big", UploadId=u, PartNumber=4, CopySource="three/big"), "QuotaExceeded")
    c.complete_multipart_upload(Bucket="small", Key="big", UploadId=u, MultipartUpload={"Parts": [{"PartNumber": n + 1, "ETag": x} for n, x in enumerate(e)]})
    assert has(s, "small") == (1, 16 * MB)
    refused(put("x", 1), "QuotaExceeded")
    c.delete_object(Bucket="small", Key="big")
    u = c.create_multipart_upload(Bucket="small", Key="big")["UploadId"]
    part(1, 16 * MB)
    refused(put("x", 1), "QuotaExceeded")
    c.abort_multipart_upload(Bucket="small", Key="big", UploadId=u)
    put("x", 16 * MB)()
    c.delete_object(Bucket="small", Key="x")

    # older versions take room until they are deleted for good
    c.create_bucket(Bucket="kept")
    keep = lambda how: c.put_bucket_versioning(Bucket="kept", VersioningConfiguration={"Status": how})
    keep("Enabled")
    limit(s, "kept", bytes=10 * MB)
    v = [put("a", 4 * MB, "kept")()["VersionId"] for _ in range(2)]
    refused(put("a", 4 * MB, "kept"), "QuotaExceeded")
    c.delete_object(Bucket="kept", Key="a")
    refused(put("a", 4 * MB, "kept"), "QuotaExceeded")
    assert (bucket(s, "kept")["files"], bucket(s, "kept")["oldFiles"], bucket(s, "kept")["oldBytes"]) == (0, 2, 8 * MB)
    c.delete_object(Bucket="kept", Key="a", VersionId=v[0])
    put("a", 4 * MB, "kept")()                                      # at once
    c.delete_object(Bucket="kept", Key="a", VersionId=v[1])
    # one that comes back is the current file, and counts once
    kept = lambda: tuple(bucket(s, "kept").get(k, 0) for k in ("files", "bytes", "oldFiles", "oldBytes"))
    mark = c.delete_object(Bucket="kept", Key="a")["VersionId"]
    assert kept() == (0, 0, 1, 4 * MB), kept()
    c.delete_object(Bucket="kept", Key="a", VersionId=mark)
    assert kept() == (1, 4 * MB, 0, 0), kept()
    c.put_object_tagging(Bucket="kept", Key="a", Tagging={"TagSet": [{"Key": "a", "Value": "b"}]})
    new = put("a", 6 * MB, "kept")()["VersionId"]
    assert kept() == (1, 6 * MB, 1, 4 * MB), kept()
    c.delete_object(Bucket="kept", Key="a", VersionId=new)
    assert kept() == (1, 4 * MB, 0, 0), kept()
    c.delete_object(Bucket="kept", Key="a", VersionId=c.head_object(Bucket="kept", Key="a")["VersionId"])
    assert kept() == (0, 0, 0, 0), kept()
    keep("Suspended")
    put("b", 6 * MB, "kept")()
    put("b", 6 * MB, "kept")()                                      # this one has no version, so it goes

    # many at once: exactly as many as fit
    clients = [s.client() for _ in range(16)]
    for turn in range(5):
        limit(s, "small", bytes=10 * MB) if turn % 2 else limit(s, "small", files=10)
        with concurrent.futures.ThreadPoolExecutor(16) as p:
            said = list(p.map(lambda i: code_of(lambda: clients[i % 16].put_object(Bucket="small", Key=f"m{i}", Body=blob[i:][:MB])), range(40)))
        assert has(s, "small")[0] == 10 == said.count(None) and set(said) == {None, "QuotaExceeded"}, (turn, has(s, "small"), said)
        c.delete_objects(Bucket="small", Delete={"Objects": [{"Key": f"m{i}"} for i in range(40)]})

    # refused before the content has come. (The sender waits for a word, as programs do that send much.)
    limit(s, "small", bytes=MB)
    h, address = sign(secret(s), "PUT", f"127.0.0.1:{s.s3_port}", "/small/large")
    line = http.client.HTTPConnection("127.0.0.1", s.s3_port, timeout=20)
    line.putrequest("PUT", address, skip_host=True, skip_accept_encoding=True)
    for k, v in {**h, "content-length": str(3 << 30), "expect": "100-continue"}.items():
        line.putheader(k, v)
    line.endheaders()
    r = line.getresponse()
    assert r.status == 403 and b"QuotaExceeded" in r.read()
    limit(s, "small")
    # what was refused has left nothing
    until(lambda: spare() == before, 15, "blobs that were refused are gone")


def traffic(s):
    c = s.s3
    c.create_bucket(Bucket="seen")
    was = status(s)["traffic"]
    c.put_object(Bucket="seen", Key="ä b", Body=blob[:MB])
    assert len(c.get_object(Bucket="seen", Key="ä b")["Body"].read()) == MB
    c.get_object(Bucket="seen", Key="ä b", Range="bytes=0-9")["Body"].read()
    c.head_object(Bucket="seen", Key="ä b")
    c.list_objects_v2(Bucket="seen")
    refused(lambda: c.get_object(Bucket="seen", Key="none"), "NoSuchKey")
    refused(lambda: s.client(s.new_key([{"bucket": "seen", "level": "read"}])[0], "wrong").list_buckets(), "SignatureDoesNotMatch")
    c.delete_object(Bucket="seen", Key="ä b")
    link = c.generate_presigned_url("get_object", Params={"Bucket": "seen", "Key": "gone"})
    line = http.client.HTTPConnection("127.0.0.1", s.s3_port)
    line.request("GET", link.split(str(s.s3_port), 1)[1])
    assert line.getresponse().read()
    st = until(lambda: (x := status(s))["traffic"]["requests"] >= was["requests"] + 9 and x, 5, "nine requests")
    now = st["traffic"]
    more = {k: now[k] - was[k] for k in now if k != "since"}
    want = {"requests": 9, "reads": 5, "writes": 1, "lists": 2, "deletes": 1, "refused": 1, "failed": 0, "running": 0}
    assert {k: more[k] for k in want} == want, more
    assert MB <= more["bytesIn"] < MB + 1000 and MB + 10 < more["bytesOut"] < MB + 5000, more
    assert s.db.admin.command("serverStatus")["files"]["traffic"] == {k: v for k, v in now.items() if k != "since"}
    last = st["recent"][:9]
    assert [(r["what"], r["status"]) for r in last] == [("get", 404), ("delete", 204), ("list buckets", 403), ("get", 404), ("list", 200), ("head", 200), ("get", 206), ("get", 200), ("put", 200)], last
    r = last[-1]
    assert (r["bucket"], r["file"], r["key"], r["id"], r["from"], "code" in r) == ("seen", "ä b", "test", s.key, "127.0.0.1", False) and r["bytesIn"] >= MB and r["at"], r
    assert last[2]["code"] == "SignatureDoesNotMatch" and last[-2]["bytesOut"] == MB and last[-3]["bytesOut"] == 10
    said = repr(st)
    assert s.secret not in said and "Signature=" not in said and "X-Amz" not in said and "Expires" not in said
    # a download counts when it has ended, with what went; who hangs up is no failure of the server
    c.put_object(Bucket="seen", Key="long", Body=blob)
    h, address = sign(secret(s), "GET", f"127.0.0.1:{s.s3_port}", "/seen/long")
    k = socket.create_connection(("127.0.0.1", s.s3_port))
    k.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 65536)
    k.sendall((f"GET {address} HTTP/1.1\r\n" + "".join(f"{a}: {b}\r\n" for a, b in h.items()) + "\r\n").encode())
    k.recv(1000)
    assert until(lambda: status(s)["traffic"]["running"] == 1, 5, "one is running")
    was = status(s)["traffic"]
    k.close()
    st = until(lambda: (x := status(s))["traffic"]["running"] == 0 and x, 10, "it has ended")
    r = st["recent"][0]
    assert r["code"] == "ClientLeft" and 0 < r["bytesOut"] < len(blob) and st["traffic"]["failed"] == was["failed"] and st["traffic"]["bytesOut"] - was["bytesOut"] == r["bytesOut"], r
    # the newest 200 only
    line = Line(s.s3_port, secret(s))
    for i in range(250):
        line.ask("HEAD", f"/seen/n{i}")
    until(lambda: status(s)["recent"][0]["file"] == "n249", 5, "the last one")
    r = status(s)["recent"]
    assert len(r) == 200 and r[-1]["file"] == "n50"


def damage():
    """The files whose content is damaged are named."""
    data = tempfile.mkdtemp(prefix="kalkidb-files-")
    with Server(dir=data) as s:
        s.s3.create_bucket(Bucket="hurt")
        for i in range(12):
            s.s3.put_object(Bucket="hurt", Key=f"f{i}", Body=blob[i * MB:][:MB])
        s.stop()
        with open(sorted(glob.glob(data + "/files/*.vol"))[0], "r+b") as f:
            f.seek(f.read().index(blob[MB:][:1000]) + 100)
            f.write(b"damage")
        s.start()
        st = until(lambda: (x := status(s))["hurt"] and x, 40, "the damage is found, and whose it is")
        assert st["hurt"] == [{"bucket": "hurt", "key": "f1"}] and st["damaged"] == 1, st["hurt"]
        s.s3.put_object(Bucket="hurt", Key="f1", Body=b"new")
        st = status(s)
        assert st["hurt"] == [] and st["damaged"] == 0
    shutil.rmtree(data)


def keys(s):
    find = lambda: next(k for k in s.db.admin.command("manageS3Keys", "list")["keys"] if k["id"] == who[0])
    who = s.new_key()
    assert "last" not in find()
    s.client(*who).list_buckets()
    last = find()["last"]
    until(lambda: s.db.kalkidb_files["keys"].find_one({"_id": who[0]}), 5, "it is written down")
    s.client(*who).list_buckets()
    kept = s.db.kalkidb_files["keys"].find_one({"_id": who[0]})["last"]
    s.stop(kill=True)
    s.start()
    k = find()
    assert k["last"] == kept and k["calls"] == 0 and abs((kept - last).total_seconds()) < 2, (k, kept, last)
    s.db.admin.command("manageS3Keys", "delete", id=who[0])
    assert not s.db.kalkidb_files["keys"].find_one({"_id": who[0]})


def lines():
    """--s3Log: a line for each request, without the name of the file."""
    with Server("--s3Log") as s:
        s.s3.create_bucket(Bucket="box")
        s.s3.put_object(Bucket="box", Key="private name", Body=b"12345")
        read = lambda: [json.loads(x) for f in glob.glob(s.dir + "/logs/*.log") for x in open(f)]
        mine = lambda: [x["attr"] for x in read() if x["id"] == 70040]
        l = until(lambda: len(m := mine()) >= 2 and m, 10, "two lines")
        assert (l[1]["what"], l[1]["bucket"], l[1]["status"], l[1]["id"], l[1]["bytesIn"] >= 5) == ("put", "box", 200, s.key, True), l
        assert "private name" not in repr(read())
    with Server() as s:
        s.s3.list_buckets()
        time.sleep(1.5)
        assert not any('"id":70040' in x for f in glob.glob(s.dir + "/logs/*.log") for x in open(f))


def members():
    """Each member counts for itself, and a secondary says the same."""
    home = [tempfile.mkdtemp(prefix="kalkidb-files-") for _ in range(2)]
    all = []
    try:
        for d in home:
            all.append(Server("--replSet", "rs", dir=d, inside=True))
        a, b = all
        a.inside.admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": i, "host": f"127.0.0.1:{s.port}", "priority": 1 - i} for i, s in enumerate(all)]})
        until(lambda: a.inside.admin.command("hello")["isWritablePrimary"], 40, "a primary")
        a.inside.admin.command("createUser", "root", pwd="root", roles=["root"])
        until(lambda: b.inside.admin.command("replSetGetStatus")["myState"] == 2, 40, "a secondary")
        a.s3.create_bucket(Bucket="box")
        limit(a, "box", files=5)
        for i in range(5):
            a.s3.put_object(Bucket="box", Key=f"k{i}", Body=blob[:1000 * i])
        refused(lambda: a.s3.put_object(Bucket="box", Key="more", Body=b""), "QuotaExceeded")
        a.s3.delete_object(Bucket="box", Key="k4")
        assert has(a, "box") == (4, 6000)
        until(lambda: has(b, "box") == (4, 6000), 10, "the secondary has the same")
        assert until(lambda: "missing" in (x := status(b)) and x["missing"] == 0, 10, "nothing is missing")
        # a key that is used at a secondary is known there, and the other one's use too
        client = b.client(a.key, a.secret)

        def answers():
            """It gives nothing out before it knows that it has what the primary has, which the next heartbeat tells it."""
            try:
                return client.list_buckets()
            except ClientError as e:
                if e.response["Error"]["Code"] != "ServiceUnavailable":
                    raise

        until(answers, 10, "the secondary gives out what it has")
        assert status(b)["traffic"]["requests"] >= 1
        assert next(k for k in b.db.admin.command("manageS3Keys", "list")["keys"] if k["id"] == a.key)["last"]
    finally:
        for s in all:
            s.stop(kill=True)
        for d in home:
            shutil.rmtree(d, ignore_errors=True)


def one():
    data = tempfile.mkdtemp(prefix="kalkidb-files-")
    with Server(dir=data, inside=True) as s:
        for f in counts, rights, limits, traffic, keys:
            f(s)
    shutil.rmtree(data)


if __name__ == "__main__":
    with concurrent.futures.ThreadPoolExecutor() as p:
        for f in [p.submit(f) for f in (one, damage, lines, members)]:
            f.result()
    print("ok: counts, limits with 16 senders at once, requests, damaged files, keys, log lines, and a secondary say what is there")

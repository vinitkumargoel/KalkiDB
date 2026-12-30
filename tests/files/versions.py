"""Versions of files: all requests against what S3 does, and changes at random, with kills, against a simple model.
Run: python3 tests/files/versions.py [seconds] [seed] [part]. Half of it needs a debug build, where the sweep comes every few seconds."""
import os, random, sys, threading, time
import xml.etree.ElementTree as ET
from concurrent.futures import ThreadPoolExecutor
from urllib.parse import unquote
from botocore.exceptions import BotoCoreError, ClientError
from lab import LONG, code_of, sha, until
from server import Server

SECONDS = float(sys.argv[1]) if len(sys.argv) > 1 else 1800 if LONG else 40
SEED = int(sys.argv[2]) if len(sys.argv) > 2 else random.randrange(10**6)
MB = 1 << 20
HURRY = {"KALKIDB_FILES_HURRY": "1"}


def refused(f, code):
    assert (got := code_of(f)) == code, f"{got}, not {code}"


def switch(s3, bucket, on):
    s3.put_bucket_versioning(Bucket=bucket, VersioningConfiguration={"Status": "Enabled" if on else "Suspended"})


def history(s3, bucket, size=1000, **q):
    """(One at a time for each client.) All versions as (key, id, latest, size or None for a mark), from pages of this size."""
    all, more, raw = [], {}, []
    # (the kit sorts files and marks into two lists, so their order has to come from the answer itself)
    s3.meta.events.register("before-parse.s3.ListObjectVersions", lambda response_dict, **_: raw.append(response_dict["body"]), unique_id="raw")
    while True:
        r = s3.list_object_versions(Bucket=bucket, MaxKeys=size, EncodingType="url", **q, **more)
        tag = lambda e: e.tag.split("}")[1]
        page = []
        for e in ET.fromstring(raw.pop()):
            if tag(e) in ("Version", "DeleteMarker"):
                x = {tag(i): i.text for i in e}
                page.append((unquote(x["Key"]), x["VersionId"], x["IsLatest"] == "true", int(x["Size"]) if tag(e) == "Version" else None))
        groups = [unquote(p["Prefix"]) for p in r.get("CommonPrefixes", [])]
        assert len(page) + len(groups) <= size
        all += page + groups
        if not r["IsTruncated"]:
            s3.meta.events.unregister("before-parse.s3.ListObjectVersions", unique_id="raw")
            return all
        assert len(page) + len(groups) == size, "a page has room, and there is more"
        more = {"KeyMarker": unquote(r["NextKeyMarker"]), **({"VersionIdMarker": r["NextVersionIdMarker"]} if "NextVersionIdMarker" in r else {})}


def left_over(s):
    """Bytes in the store that no document names."""
    db = s.db.kalkidb_files
    named = {p["i"]: p["n"] for c in ("objects", "parts", "versions") for d in db[c].find({}, {"c": 1}) for p in d["c"]}
    return s.db.admin.command("serverStatus")["files"]["bytes"] - sum(named.values())


def requests(s):
    s3 = s.s3
    s3.create_bucket(Bucket="old")
    B = {"Bucket": "old"}
    K = {**B, "Key": "a"}
    body = lambda **q: s3.get_object(**{**K, **q})["Body"].read()
    assert "Status" not in s3.get_bucket_versioning(**B)
    assert "VersionId" not in s3.put_object(**K, Body=b"before")
    switch(s3, "old", True)
    assert s3.get_bucket_versioning(**B)["Status"] == "Enabled"
    refused(lambda: s3.put_bucket_versioning(**B, VersioningConfiguration={}), "MalformedXML")
    refused(lambda: s3.put_bucket_versioning(Bucket="none", VersioningConfiguration={"Status": "Enabled"}), "NoSuchBucket")
    # what was there before is the version "null"
    one, two = [s3.put_object(**K, Body=b)["VersionId"] for b in (b"one", b"two")]
    assert one != two and body() == b"two" and body(VersionId=one) == b"one" and body(VersionId="null") == b"before" and body(VersionId=two) == b"two"
    assert history(s3, "old") == [("a", two, True, 3), ("a", one, False, 3), ("a", "null", False, 6)]
    r = s3.head_object(**K, VersionId=one)
    assert r["VersionId"] == one and s3.head_object(**K)["VersionId"] == two
    assert s3.get_object(**K, VersionId=one, Range="bytes=1-1")["Body"].read() == b"n"
    assert s3.get_object_attributes(**K, VersionId="null", ObjectAttributes=["ObjectSize"])["ObjectSize"] == 6
    refused(lambda: body(VersionId="f" * 32), "NoSuchVersion")
    refused(lambda: body(VersionId="abc"), "NoSuchVersion")
    refused(lambda: s3.get_object(**B, Key="b", VersionId=one), "NoSuchVersion")
    refused(lambda: s3.put_object(**K, Body=b"", IfNoneMatch="*"), "PreconditionFailed")
    # a delete leaves a mark
    r = s3.delete_object(**K)
    mark = r["VersionId"]
    assert r["DeleteMarker"] is True
    try:
        body()
    except ClientError as e:
        h = e.response["ResponseMetadata"]["HTTPHeaders"]
        assert e.response["Error"]["Code"] == "NoSuchKey" and h["x-amz-delete-marker"] == "true" and h["x-amz-version-id"] == mark
    else:
        raise AssertionError("a deleted file is there")
    refused(lambda: body(VersionId=mark), "MethodNotAllowed")
    assert s3.list_objects_v2(**B)["KeyCount"] == 0 and history(s3, "old")[:2] == [("a", mark, True, None), ("a", two, False, 3)]
    refused(lambda: s3.delete_bucket(**B), "BucketNotEmpty")
    refused(lambda: s3.copy_object(**B, Key="c", CopySource={**K, "VersionId": mark}), "InvalidRequest")
    refused(lambda: s3.copy_object(**B, Key="c", CopySource=K), "NoSuchKey")
    # without the mark it is there again, and without that the one before it
    r = s3.delete_object(**K, VersionId=mark)
    assert r["DeleteMarker"] is True and r["VersionId"] == mark and body() == b"two"
    r = s3.delete_object(**K, VersionId=two)
    assert "DeleteMarker" not in r and r["VersionId"] == two and body() == b"one" and s3.head_object(**K)["VersionId"] == one
    s3.delete_object(**K, VersionId=two)   # is gone already
    refused(lambda: s3.delete_object(**K, VersionId=one, IfMatch='"x"'), "PreconditionFailed")
    # an old one is brought back by a copy of it
    r = s3.copy_object(**K, CopySource={**K, "VersionId": "null"})
    assert r["CopySourceVersionId"] == "null" and r["VersionId"] == s3.head_object(**K)["VersionId"] and body() == b"before"
    three = r["VersionId"]
    refused(lambda: s3.copy_object(**K, CopySource=K), "InvalidRequest")
    r = s3.copy_object(**K, CopySource=K, MetadataDirective="REPLACE", Metadata={"x": "y"})
    assert s3.head_object(**K)["Metadata"] == {"x": "y"} and s3.head_object(**K, VersionId=three)["Metadata"] == {}
    s3.delete_object(**K, VersionId=three)
    assert body() == b"before"
    # in parts, and a part of an old version
    u = s3.create_multipart_upload(**K)["UploadId"]
    r = s3.upload_part_copy(**K, UploadId=u, PartNumber=1, CopySource={**K, "VersionId": one})
    assert r["CopySourceVersionId"] == one
    end = {"UploadId": u, "MultipartUpload": {"Parts": [{"PartNumber": 1, "ETag": r["CopyPartResult"]["ETag"]}]}}
    r = s3.complete_multipart_upload(**K, **end)
    assert r["VersionId"] == s3.head_object(**K)["VersionId"] and body() == b"one"
    # paused: a new file is "null", and takes the place of the one that was
    switch(s3, "old", False)
    assert s3.get_bucket_versioning(**B)["Status"] == "Suspended"
    before = history(s3, "old")
    assert s3.put_object(**K, Body=b"paused")["VersionId"] == "null" and body(VersionId="null") == b"paused"
    assert history(s3, "old") == [("a", "null", True, 6)] + [(k, v, False, n) for k, v, _, n in before if v != "null"]
    s3.copy_object(**K, CopySource=K, MetadataDirective="REPLACE", Metadata={"p": "q"})
    assert s3.put_object(**K, Body=b"again")["VersionId"] == "null" and body() == b"again"
    n = len(history(s3, "old"))
    r = s3.delete_object(**K)
    assert r["DeleteMarker"] is True and r["VersionId"] == "null" and history(s3, "old")[0] == ("a", "null", True, None) and len(history(s3, "old")) == n
    s3.delete_object(**K, VersionId="null")
    assert body() == b"one"
    # many at once: files, versions and marks
    switch(s3, "old", True)
    s3.put_object(**B, Key="b", Body=b"b")
    r = s3.delete_objects(**B, Delete={"Objects": [{"Key": "a"}, {"Key": "a"}, {"Key": "b"}, {"Key": "none"}, {"Key": "a", "VersionId": one}, {"Key": "a", "VersionId": "abc"}]})
    assert [e["Code"] for e in r["Errors"]] == ["NoSuchVersion"] and [d.get("DeleteMarker", False) for d in r["Deleted"]] == [True] * 4 + [False], r
    assert s3.list_objects_v2(**B)["KeyCount"] == 0
    all = history(s3, "old")
    assert sum(k == "a" and n is None for k, _, _, n in all) == 2 and sum(k == "none" for k, *_ in all) == 1
    r = s3.delete_objects(**B, Delete={"Objects": [{"Key": k, "VersionId": v} for k, v, *_ in all]})
    assert not r.get("Errors") and history(s3, "old") == []
    s3.delete_bucket(**B)
    for coll in ("objects", "versions"):
        assert s.db.kalkidb_files[coll].count_documents({}) == 0, coll


def lists(s):
    """Pages of any size against a sorted list."""
    s3, r = s.s3, random.Random(SEED)
    s3.create_bucket(Bucket="lists")
    keys = ["a", "a/b", "a/b/c", "a/c", "b", "b/", "b/ü", "c/1", "c/2", "c/3", "d"]
    for i in range(4):
        [s3.put_object(Bucket="lists", Key=k, Body=b"x" * i) for k in r.sample(keys, 7)]
        switch(s3, "lists", i != 1)
        [s3.delete_object(Bucket="lists", Key=k) for k in r.sample(keys, 3)]
    whole = history(s3, "lists")
    entries = lambda all: sorted(x if isinstance(x, tuple) else (x, "", False, -1) for x in map(lambda x: (*x[:3], -2 if x[3] is None else x[3]) if isinstance(x, tuple) else x, all))
    for k in keys:
        assert sum(x[2] for x in whole if x[0] == k) == (1 if any(x[0] == k for x in whole) else 0), f"{k}: one is the latest"
    for _ in range(150):
        prefix, delimiter, size = r.choice(["", "a", "a/", "b", "c/", "x"]), r.choice(["", "/"]), r.choice([1, 2, 3, 5, 1000])
        want = []
        for x in whole:
            k = x[0]
            if k.startswith(prefix):
                i = k.find(delimiter, len(prefix)) if delimiter else -1
                x = k[: i + 1] if i >= 0 else x
                if x not in want:
                    want.append(x)
        got = history(s3, "lists", size, Prefix=prefix, Delimiter=delimiter)
        assert entries(got) == entries(want), (prefix, delimiter, size, got, want)
    # more versions of a key than a page has, and more than the server reads at a time
    n = 2300
    with ThreadPoolExecutor(16) as pool:
        ids = list(pool.map(lambda i: s3.put_object(Bucket="lists", Key="many", Body=b"%d" % i)["VersionId"], range(n)))
    got = history(s3, "lists", 999, Prefix="many")
    assert len(got) == n and {v for _, v, *_ in got} == {*ids} and [x[2] for x in got] == [True] + [False] * (n - 1), "each of many uploads at once is a version"
    start = time.time()
    while got:
        r = s3.delete_objects(Bucket="lists", Delete={"Quiet": True, "Objects": [{"Key": k, "VersionId": v} for k, v, *_ in got[:1000]]})
        assert not r.get("Errors"), r
        got = got[1000:]
    print(f"{n} versions deleted in {time.time() - start:.1f} s", flush=True)
    assert history(s3, "lists", Prefix="many") == []


# ---- at random, against a model ----

TROUBLE = (BotoCoreError, OSError)
LARGE = 5 * MB


def lost(s):
    """Without the collection of versions nothing is swept, and nothing makes a new one, which would look as if there were no versions."""
    if not s.db.admin.command("buildInfo")["debug"]:
        return print("a lost collection was left out, which takes a debug build")
    s.s3.create_bucket(Bucket="box")
    s.s3.create_bucket(Bucket="plain")
    switch(s.s3, "box", True)
    ids = [s.s3.put_object(Bucket="box", Key="a", Body=bytes([i]) * 5000)["VersionId"] for i in range(5)]
    files = s.inside.kalkidb_files
    files.versions.rename("elsewhere")
    refused(lambda: s.s3.put_object(Bucket="box", Key="a", Body=b"new"), "InternalError")
    refused(lambda: switch(s.s3, "box", False), "InternalError")
    refused(lambda: switch(s.s3, "plain", True), "InternalError")
    s.s3.put_object(Bucket="plain", Key="a", Body=b"new")
    s.s3.delete_object(Bucket="plain", Key="a")
    assert "versions" not in files.list_collection_names()
    until(lambda: "lacks its collection versions" in open(s.log.name).read(), 30, "it says that the versions are missing")
    time.sleep(16)
    files.elsewhere.rename("versions")
    for i, v in enumerate(ids):
        assert s.s3.get_object(Bucket="box", Key="a", VersionId=v)["Body"].read() == bytes([i]) * 5000
    s.s3.put_object(Bucket="box", Key="a", Body=b"new")
    assert len(history(s.s3, "box")) == 6
    print("a lost collection: ok", flush=True)


class Cut(Exception):
    """No answer came, so nobody knows whether it was done."""


class Worker:
    """Has a bucket of its own, so it knows the history of each key in it: a list of [id, sum of the content or None for a mark], the newest
    first. When a request got no answer, `may` has what the history of its keys may be. An id of None there stands for one that nobody knows."""

    KEYS = 5

    def __init__(self, n, seed, client):
        self.n, self.r, self.client = n, random.Random(f"{seed} {n}"), client
        self.bucket, self.on, self.wrong, self.done = f"worker-{n}", True, [], 0
        self.know, self.may, self.open = {f"k{i}": [] for i in range(self.KEYS)}, {}, []
        client().create_bucket(Bucket=self.bucket)
        switch(client(), self.bucket, True)

    def work(self, stop):
        while not stop.is_set() and not self.may:
            try:
                self.step(self.client())
                self.done += 1
            except Cut:
                return
            except Exception as e:
                self.wrong.append(f"{self.bucket}: {e!r}")
                return

    def ask(self, may, f):
        """Sends a request. `may`: by key what its history may be if it is cut, beside what it is."""
        try:
            return f()
        except (ClientError, *TROUBLE) as e:
            # (a server that dies, or is no primary any more, says so with a 5xx, if at all)
            if isinstance(e, ClientError) and e.response["ResponseMetadata"]["HTTPStatusCode"] < 500:
                raise
            self.may = {k: [self.know[k], *m] for k, m in may.items()}
            raise Cut from e

    def stored(self, k, id, sum):
        """The history of a key after a file was stored. A paused bucket has one "null" at the most."""
        if self.on:
            return [[id, sum], *self.know[k]]
        return [["null", sum], *self.without(k, "null")]

    def without(self, k, id):
        return [v for v in self.know[k] if v[0] != id]

    def content(self):
        return self.r.randbytes(self.r.choice([0, 1, 5000, 70_000, 300_000, MB + 1]))

    def step(self, s3):
        r, k = self.r, self.r.choice([*self.know])
        at, old, x = {"Bucket": self.bucket, "Key": k}, self.know[k], r.random()
        files = [v for v in old if v[1]]
        if x < .4 or not old:
            b = self.content()
            id = self.ask({k: [self.stored(k, None, sha(b))]}, lambda: s3.put_object(**at, Body=b))["VersionId"]
            self.know[k] = self.stored(k, id, sha(b))
        elif x < .5:
            # (a paused bucket gives up its "null" first)
            id = self.ask({k: [self.stored(k, None, None), self.without(k, "null") if not self.on else old]}, lambda: s3.delete_object(**at))["VersionId"]
            self.know[k] = self.stored(k, id, None)
        elif x < .55:
            some = r.sample([*self.know], 3)
            may = {k: [self.stored(k, None, None), self.without(k, "null") if not self.on else self.know[k]] for k in some}
            done = self.ask(may, lambda: s3.delete_objects(Bucket=self.bucket, Delete={"Objects": [{"Key": k} for k in some]}))
            assert not done.get("Errors"), done
            for d in done["Deleted"]:
                self.know[d["Key"]] = self.stored(d["Key"], d["DeleteMarkerVersionId"], None)
        elif x < .8:
            # one version for good, more often the newest than any other
            v = old[0] if r.random() < .6 else r.choice(old)
            self.ask({k: [self.without(k, v[0])]}, lambda: s3.delete_object(**at, VersionId=v[0]))
            self.know[k] = self.without(k, v[0])
        elif x < .88 and files:
            v = r.choice(files)
            source = {**at, "VersionId": v[0]}
            id = self.ask({k: [self.stored(k, None, v[1])]}, lambda: s3.copy_object(**at, CopySource=source, MetadataDirective="REPLACE", Metadata={"n": str(r.random())}))["VersionId"]
            self.know[k] = self.stored(k, id, v[1])
        elif x < .93:
            parts = [r.randbytes(LARGE), self.content()][: r.choice([1, 2])]
            u = self.ask({}, lambda: s3.create_multipart_upload(**at))["UploadId"]
            tags = [{"PartNumber": i, "ETag": self.ask({}, lambda: s3.upload_part(**at, UploadId=u, PartNumber=i, Body=p))["ETag"]} for i, p in enumerate(parts, 1)]
            sum = sha(b"".join(parts))
            self.open.append((k, u, tags, sum))
            id = self.ask({k: [self.stored(k, None, sum)]}, lambda: s3.complete_multipart_upload(**at, UploadId=u, MultipartUpload={"Parts": tags}))["VersionId"]
            self.open.pop()
            self.know[k] = self.stored(k, id, sum)
        elif x < .97:
            v = r.choice(old)
            self.look(s3, k, v, v is old[0])
        else:
            # (without an answer it is asked for later how it is)
            self.ask({}, lambda: switch(s3, self.bucket, not self.on))
            self.on = not self.on

    def look(self, s3, k, v, newest):
        """Reads one version by its id, and without if it is the newest."""
        for q in [{"VersionId": v[0]}, *([{}] if newest else [])]:
            got = [None]

            def read():
                got[0] = sha(s3.get_object(Bucket=self.bucket, Key=k, **q)["Body"].read())

            try:
                read()
            except ClientError as e:
                code = e.response["Error"]["Code"]
                if e.response["ResponseMetadata"]["HTTPStatusCode"] >= 500:
                    raise Cut from e
                assert v[1] is None and code == ("MethodNotAllowed" if q else "NoSuchKey"), (self.bucket, k, v, q, code)
            except TROUBLE as e:
                raise Cut from e
            assert got[0] == v[1], (self.bucket, k, v, q, "another content")

    def check(self, s3, all=True):
        """Compares all with what has to be there. What was uncertain is known from here on."""
        self.on = s3.get_bucket_versioning(Bucket=self.bucket)["Status"] == "Enabled"
        now = {k: [] for k in self.know}
        for k, id, latest, size in history(s3, self.bucket, self.r.choice([3, 1000])):
            assert latest == (not now[k]), (self.bucket, k, id, "the latest")
            now[k].append((id, size))
        there = {f["Key"] for f in s3.list_objects_v2(Bucket=self.bucket).get("Contents", [])}
        for k in self.know:
            fits = lambda may: len(may) == len(now[k]) and all_of((m[0] in (None, n[0])) and (m[1] is None) == (n[1] is None) for m, n in zip(may, now[k]))
            may = [m for m in self.may.get(k, [self.know[k]]) if fits(m)]
            if len(may) > 1:
                # (a "null" may be the one before or the one after)
                sums = [n[1] is not None and sha(s3.get_object(Bucket=self.bucket, Key=k, VersionId=n[0])["Body"].read()) for n in now[k]]
                may = [m for m in may if all_of(v[1] is None or v[1] == x for v, x in zip(m, sums))]
            assert may, f"{self.bucket}/{k} has {now[k]}, and should have " + " or ".join(map(str, self.may.get(k, [self.know[k]])))
            self.know[k] = [[n[0], m[1]] for m, n in zip(may[0], now[k])]
            assert (k in there) == bool(now[k] and now[k][0][1] is not None), (self.bucket, k, "the list of files says something else")
            for i, v in enumerate(self.know[k] if all else self.know[k][:1]):
                self.look(s3, k, v, i == 0)
        self.may = {}

    def finish(self, s3):
        """Ends uploads once more whose end was cut, some after the file was replaced. Each must be there once."""
        for k, u, tags, sum in self.open:
            once = [v for v in self.know[k] if v[1] == sum]
            if self.r.random() < .5:
                b = self.content()
                self.know[k] = self.stored(k, s3.put_object(Bucket=self.bucket, Key=k, Body=b)["VersionId"], sha(b))
            end = lambda: s3.complete_multipart_upload(Bucket=self.bucket, Key=k, UploadId=u, MultipartUpload={"Parts": tags})
            if once:
                # (NoSuchUpload: all was done but the answer. InvalidPart: the parts had gone but not yet the upload, and another file is there now)
                code = code_of(end)
                assert code in (None, "NoSuchUpload") or code == "InvalidPart" and self.know[k][0][1] != sum, code
                # (what was stored since is still the newest, whatever became of the upload)
                self.look(s3, k, self.know[k][0], True)
            else:
                self.know[k] = self.stored(k, end()["VersionId"], sum)
        self.open = []


all_of = all


def crowd(s3, n, ids, stop, wrong):
    """Many change the same two files at once. `ids`: what has to be there of what this one did, id -> sum."""
    r = random.Random(f"{SEED} crowd {n}")
    while not stop.is_set():
        at = {"Bucket": "crowd", "Key": r.choice("ab")}
        try:
            if r.random() < .7 or not ids:
                b = r.randbytes(r.choice([0, 100, 90_000]))
                ids[at["Key"], s3.put_object(**at, Body=b)["VersionId"]] = sha(b)
            elif r.random() < .4:
                ids[at["Key"], s3.delete_object(**at)["VersionId"]] = None
            else:
                k, id = r.choice([*ids])
                was = ids.pop((k, id))   # (whatever comes of it)
                s3.delete_object(Bucket="crowd", Key=k, VersionId=id)
        except TROUBLE:
            return
        except ClientError as e:
            if e.response["ResponseMetadata"]["HTTPStatusCode"] < 500:
                wrong.append(repr(e))
            return


def cuts(s):
    """The server dies by itself after one of the writes that a change takes, as soon and as often as can be (debug builds do)."""
    if not s.db.admin.command("buildInfo")["debug"]:
        return print("cuts were left out, which take a debug build")
    clients = [s.client() for _ in range(5)]
    workers = [Worker(n, SEED + 1, lambda c=c: c) for n, c in enumerate(clients)]
    end, n, R = time.time() + SECONDS, 0, random.Random(SEED)
    while time.time() < end:
        s.stop()
        s.env["KALKIDB_FILES_CUT"] = str(R.choice([10, 40, 100]))
        s.start()
        s.env.pop("KALKIDB_FILES_CUT")
        all = [threading.Thread(target=w.work, args=(threading.Event(),)) for w in workers]
        [t.start() for t in all]
        [t.join() for t in all]
        n += 1
        assert not (wrong := [x for w in workers for x in w.wrong]), wrong
        s.stop(kill=True)
        s.start()
        with ThreadPoolExecutor(5) as pool:
            list(pool.map(lambda x: (x[0].check(x[1], False), x[0].finish(x[1])), zip(workers, clients)))
    cleaned(s, workers)
    print(f"cuts: {n}, {sum(w.done for w in workers)} changes: ok", flush=True)


def cleaned(s, workers):
    """What was cut is cleaned up, and nothing that is needed goes."""
    for w in workers:
        for u in s.s3.list_multipart_uploads(Bucket=w.bucket).get("Uploads", []):
            s.s3.abort_multipart_upload(Bucket=w.bucket, Key=u["Key"], UploadId=u["UploadId"])
    until(lambda: left_over(s) == 0 and s.db.kalkidb_files.versions.count_documents({"x": {"$exists": True}}) == 0, 60, "all that was cut is cleaned up")
    [w.check(s.s3) for w in workers]


def at_random(s):
    print(f"at random: {SECONDS:.0f} s", flush=True)
    s.s3.create_bucket(Bucket="crowd")
    switch(s.s3, "crowd", True)
    workers = [Worker(n, SEED, lambda: s.s3) for n in range(5)]
    ids, wrong = [{} for _ in range(4)], []
    end, kills, R = time.time() + SECONDS, 0, random.Random(SEED)
    while time.time() < end or not kills:
        stop, clients = threading.Event(), [s.client() for _ in range(9)]
        for w, c in zip(workers, clients):
            w.client = lambda c=c: c
        all = [threading.Thread(target=w.work, args=(stop,)) for w in workers] + [threading.Thread(target=crowd, args=(c, n, ids[n], stop, wrong)) for n, c in enumerate(clients[5:])]
        [t.start() for t in all]
        time.sleep(R.uniform(.3, 4))
        s.stop(kill=True)
        stop.set()
        [t.join() for t in all]
        kills += 1
        wrong += [x for w in workers for x in w.wrong]
        assert not wrong, wrong
        s.start()
        with ThreadPoolExecutor(5) as pool:
            list(pool.map(lambda w: (c := s.client(), w.check(c, kills % 4 == 0), w.finish(c), w.check(c, False)), workers))

    def crowd_is_whole():
        there = {(k, v): n for k, v, _, n in history(s.s3, "crowd")}
        for (k, v), sum in ((i, x) for all in ids for i, x in all.items()):
            assert (k, v) in there, f"the version {v} of crowd/{k} is lost"
            if sum:
                assert sha(s.s3.get_object(Bucket="crowd", Key=k, VersionId=v)["Body"].read()) == sum, (k, v)

    crowd_is_whole()
    if not s.db.admin.command("buildInfo")["debug"]:
        return print("leftovers were not looked at, which takes a debug build")
    cleaned(s, workers)
    crowd_is_whole()
    n = s.db.kalkidb_files.versions.count_documents({})
    # and all of it can go
    for b in ["crowd", *(w.bucket for w in workers)]:
        gone = [{"Key": k, "VersionId": v} for k, v, *_ in history(s.s3, b)]
        for i in range(0, len(gone), 1000):
            assert not s.s3.delete_objects(Bucket=b, Delete={"Objects": gone[i : i + 1000]}).get("Errors")
        s.s3.delete_bucket(Bucket=b)
    until(lambda: s.db.admin.command("serverStatus")["files"]["bytes"] == 0, 60, "all content is gone")
    print(f"at random: {kills} kills, {sum(w.done for w in workers)} changes, {n} old versions at the end: ok", flush=True)


if __name__ == "__main__":
    print("seed", SEED, flush=True)
    def run(part):
        with Server(env=HURRY, inside=part is lost) as s:
            part(s)

    with ThreadPoolExecutor(5) as pool:
        list(pool.map(run, [requests, lists, lost, at_random, cuts] if len(sys.argv) < 4 else [globals()[sys.argv[3]]]))
    print("ok")

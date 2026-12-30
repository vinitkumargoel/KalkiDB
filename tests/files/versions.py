"""Versions of files: all requests against what S3 does, and changes at random, with kills, against a simple model.
Run: python3 tests/files/versions.py [seconds] [seed]. The last part needs a debug build, where the sweep comes every few seconds."""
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
    """All versions as (key, id, latest, size or None for a mark), from pages of this size."""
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


if __name__ == "__main__":
    print("seed", SEED, flush=True)
    with Server(env=HURRY) as s:
        requests(s)
        print("requests: ok", flush=True)
        lists(s)
        print("lists: ok", flush=True)

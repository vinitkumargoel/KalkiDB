"""Tags of files and buckets: limits, copies, uploads in parts, links, rights, a kill, and changes while others store the same file.
Run: python3 tests/files/tags.py"""
import http.client, os, threading, time, urllib.parse
from lab import LONG, refused
from server import Server

B = "docs"
SECONDS = 60 if LONG else 5


def many(n):
    return [{"Key": f"k{i}", "Value": "v"} for i in range(n)]


def tags(s3, key, bucket=B):
    return {t["Key"]: t["Value"] for t in s3.get_object_tagging(Bucket=bucket, Key=key)["TagSet"]}


def give(s3, key, tags, bucket=B):
    return s3.put_object_tagging(Bucket=bucket, Key=key, Tagging={"TagSet": [{"Key": k, "Value": v} for k, v in tags.items()]})


def of_files(s, s3):
    s3.put_object(Bucket=B, Key="a", Body=b"one", ContentType="text/plain", Metadata={"by": "me"})
    was = s3.head_object(Bucket=B, Key="a")
    card = s.db.kalkidb_files.objects.find_one({"k": "a"})
    assert tags(s3, "a") == {} and "TagCount" not in was
    time.sleep(1.1)   # Last-Modified has seconds
    all = {"project": "x + y @z", "Größe": "", "a:b/c=d": "項目 1"}
    give(s3, "a", all)
    assert tags(s3, "a") == all
    for now in s3.head_object(Bucket=B, Key="a"), s3.get_object(Bucket=B, Key="a"):
        assert now["ResponseMetadata"]["HTTPHeaders"]["x-amz-tagging-count"] == "3"
        assert known(now) == known(was)
    now = s.db.kalkidb_files.objects.find_one({"k": "a"})
    assert now.pop("g") == [list(t) for t in all.items()] and now == card, "something else has changed"
    give(s3, "a", {"one": "1"})
    assert tags(s3, "a") == {"one": "1"}   # all are replaced
    s3.delete_object_tagging(Bucket=B, Key="a")
    assert tags(s3, "a") == {} and s.db.kalkidb_files.objects.find_one({"k": "a"}) == card
    s3.delete_object_tagging(Bucket=B, Key="a")
    give(s3, "a", {"one": "1"})
    give(s3, "a", {})
    assert tags(s3, "a") == {}
    # a list of them comes with the file
    s3.put_object(Bucket=B, Key="a", Body=b"two", Tagging="project=x+y&Gr%C3%B6%C3%9Fe=a%2Bb&none")
    assert tags(s3, "a") == {"project": "x y", "Größe": "a+b", "none": ""}
    s3.put_object(Bucket=B, Key="a", Body=b"three")
    assert tags(s3, "a") == {}   # another file
    # who is not there has none
    for f in s3.get_object_tagging, s3.delete_object_tagging, lambda **b: give(s3, b["Key"], {"a": "b"}, b["Bucket"]):
        refused(lambda: f(Bucket=B, Key="none"), "NoSuchKey")
        refused(lambda: f(Bucket="none", Key="a"), "NoSuchBucket")
    refused(lambda: s3.get_object_tagging(Bucket=B, Key="a", VersionId="123"), "NoSuchVersion")
    s3.get_object_tagging(Bucket=B, Key="a", VersionId="null")


def known(r):
    return {k: r[k] for k in ("ETag", "LastModified", "ContentLength", "ContentType", "Metadata")}


def limits(s3):
    key = dict(Bucket=B, Key="limits")
    s3.put_object(**key, Body=b"kept")
    s3.put_object_tagging(**key, Tagging={"TagSet": many(10)})
    long = {"ü" * 128: "ü" * 256}
    give(s3, "limits", long)
    s3.put_object(**key, Body=b"kept", Tagging=urllib.parse.urlencode(long))
    for wrong, code in [
        (many(11), "BadRequest"),
        (many(1) * 2, "InvalidTag"),
        ([{"Key": "", "Value": "a"}], "InvalidTag"),
        ([{"Key": "a" * 129, "Value": "a"}], "InvalidTag"),
        ([{"Key": "a", "Value": "a" * 257}], "InvalidTag"),
        ([{"Key": "a*", "Value": "a"}], "InvalidTag"),
        ([{"Key": "a", "Value": "a\n"}], "InvalidTag"),
        ([{"Key": "aws:a", "Value": "a"}], "InvalidTag"),
    ]:
        sent = "&".join(f"{urllib.parse.quote(t['Key'])}={urllib.parse.quote(t['Value'])}" for t in wrong)
        if wrong[0]["Key"]:   # (boto3 itself refuses an empty one)
            refused(lambda: s3.put_object_tagging(**key, Tagging={"TagSet": wrong}), code)
        for f in [
            lambda: s3.put_object(**key, Body=b"new", Tagging=sent),
            lambda: s3.create_multipart_upload(**key, Tagging=sent),
            lambda: s3.copy_object(**key, CopySource=f"{B}/a", TaggingDirective="REPLACE", Tagging=sent),
        ]:
            refused(f, code)
    refused(lambda: s3.put_object(**key, Body=b"new", Tagging="a=%FF"), "InvalidArgument")
    assert tags(s3, "limits") == long and s3.get_object(**key)["Body"].read() == b"kept"
    assert "Uploads" not in s3.list_multipart_uploads(Bucket=B)


def copies(s3):
    s3.put_object(Bucket=B, Key="from", Body=b"x" * 1000, Tagging="a=1&b=2", Metadata={"m": "1"})
    copy = lambda to, **more: s3.copy_object(Bucket=B, Key=to, CopySource=f"{B}/from", **more)
    copy("to")
    assert tags(s3, "to") == {"a": "1", "b": "2"}
    copy("to", TaggingDirective="REPLACE", Tagging="c=3")
    assert tags(s3, "to") == {"c": "3"} and s3.head_object(Bucket=B, Key="to")["Metadata"] == {"m": "1"}
    copy("to", MetadataDirective="REPLACE", Metadata={"n": "2"})
    assert tags(s3, "to") == {"a": "1", "b": "2"} and s3.head_object(Bucket=B, Key="to")["Metadata"] == {"n": "2"}
    copy("to", TaggingDirective="REPLACE")
    assert tags(s3, "to") == {}
    refused(lambda: copy("to", TaggingDirective="OTHER"), "InvalidArgument")
    # onto itself
    copy("from", MetadataDirective="REPLACE", Metadata={"n": "2"})
    assert tags(s3, "from") == {"a": "1", "b": "2"}
    copy("from", TaggingDirective="REPLACE", Tagging="d=4")
    r = s3.get_object(Bucket=B, Key="from")
    assert tags(s3, "from") == {"d": "4"} and r["Metadata"] == {"n": "2"} and r["Body"].read() == b"x" * 1000
    refused(lambda: copy("from"), "InvalidRequest")


def in_parts(s3):
    key = dict(Bucket=B, Key="parts")
    up = s3.create_multipart_upload(**key, Tagging="a=1&b=2")["UploadId"]
    part = s3.upload_part(**key, UploadId=up, PartNumber=1, Body=b"abc")
    s3.complete_multipart_upload(**key, UploadId=up, MultipartUpload={"Parts": [{"PartNumber": 1, "ETag": part["ETag"]}]})
    assert tags(s3, "parts") == {"a": "1", "b": "2"}
    tag = s3.head_object(**key)["ETag"]
    give(s3, "parts", {"c": "3"})
    assert s3.head_object(**key)["ETag"] == tag and s3.get_object(**key)["Body"].read() == b"abc"


def links(s, s3):
    """boto3 signs the header, and Amazon's kit for JavaScript puts it into the query."""
    link = s3.generate_presigned_url("put_object", Params={"Bucket": B, "Key": "link", "Tagging": "a=1"})
    assert ask(s, link, b"x", {"x-amz-tagging": "a=1"}) == 200 and tags(s3, "link") == {"a": "1"}
    assert ask(s, link, b"x", {"x-amz-tagging": "a=2"}) == 403 and ask(s, link, b"x", {}) == 403
    plain = s3.generate_presigned_url("put_object", Params={"Bucket": B, "Key": "link"})
    assert ask(s, plain + "&x-amz-tagging=a%3D3", b"x", {}) == 403 and tags(s3, "link") == {"a": "1"}   # nobody has signed that


def ask(s, link, body, headers):
    u = urllib.parse.urlsplit(link)
    c = http.client.HTTPConnection("127.0.0.1", s.s3_port, timeout=20)
    c.request("PUT", f"{u.path}?{u.query}", body, headers)
    return c.getresponse().status


def of_buckets(s, s3):
    b = dict(Bucket="tagged")
    s3.create_bucket(**b)
    refused(lambda: s3.get_bucket_tagging(**b), "NoSuchTagSet")
    s3.put_bucket_tagging(**b, Tagging={"TagSet": many(50)})
    assert s3.get_bucket_tagging(**b)["TagSet"] == many(50)
    refused(lambda: s3.put_bucket_tagging(**b, Tagging={"TagSet": many(51)}), "BadRequest")
    refused(lambda: s3.put_bucket_tagging(**b, Tagging={"TagSet": many(1) * 2}), "InvalidTag")
    assert s3.get_bucket_tagging(**b)["TagSet"] == many(50)
    s3.put_bucket_tagging(**b, Tagging={"TagSet": many(1)})
    assert s3.get_bucket_tagging(**b)["TagSet"] == many(1)
    s3.delete_bucket_tagging(**b)
    s3.delete_bucket_tagging(**b)
    refused(lambda: s3.get_bucket_tagging(**b), "NoSuchTagSet")
    assert "tags" not in s.db.kalkidb_files.buckets.find_one({"_id": "tagged"})
    s3.put_bucket_tagging(**b, Tagging={"TagSet": many(1)})
    s3.delete_bucket(**b)
    s3.create_bucket(**b)
    refused(lambda: s3.get_bucket_tagging(**b), "NoSuchTagSet")   # a new bucket
    refused(lambda: s3.put_bucket_tagging(Bucket="none", Tagging={"TagSet": many(1)}), "NoSuchBucket")


def of_versions(s, s3):
    """Each version has its own, also while new ones come."""
    b = dict(Bucket="kept", Key="a")
    s3.create_bucket(Bucket="kept")
    s3.put_object(**b, Body=b"0", Tagging="n=0")
    s3.put_bucket_versioning(Bucket="kept", VersioningConfiguration={"Status": "Enabled"})
    one, two = (s3.put_object(**b, Body=x, Tagging=f"n={x.decode()}")["VersionId"] for x in (b"1", b"2"))
    of = lambda v: {t["Key"]: t["Value"] for t in s3.get_object_tagging(**b, VersionId=v)["TagSet"]}
    assert [of(v) for v in ("null", one, two)] == [{"n": "0"}, {"n": "1"}, {"n": "2"}]
    at = s3.head_object(**b, VersionId=one)["LastModified"]
    tag = lambda n, **v: s3.put_object_tagging(**b, **v, Tagging={"TagSet": [{"Key": "n", "Value": n}]})["VersionId"]
    assert tag("new 1", VersionId=one) == one and tag("new 2") == two and tag("new 0", VersionId="null") == "null"
    assert [of(v)["n"] for v in ("null", one, two)] == ["new 0", "new 1", "new 2"] and tags(s3, "a", "kept") == {"n": "new 2"}
    old = s3.get_object(**b, VersionId=one)
    assert old["Body"].read() == b"1" and old["LastModified"] == at and old["ResponseMetadata"]["HTTPHeaders"]["x-amz-tagging-count"] == "1"
    s3.copy_object(Bucket="kept", Key="b", CopySource={**b, "VersionId": one})
    assert tags(s3, "b", "kept") == {"n": "new 1"}
    assert s3.delete_object_tagging(**b, VersionId=one)["VersionId"] == one and of(one) == {}
    mark = s3.delete_object(**b)["VersionId"]
    refused(lambda: s3.get_object_tagging(**b), "NoSuchKey")
    refused(lambda: tag("x"), "NoSuchKey")
    refused(lambda: tag("x", VersionId=mark), "MethodNotAllowed")
    refused(lambda: tag("x", VersionId="123"), "NoSuchVersion", "InvalidArgument")
    assert of(two) == {"n": "new 2"}
    # new versions come while the newest gets tags: what was said of one stays with it
    until, said, wrong = time.time() + SECONDS, {}, []

    def store():
        c, i = s.client(), 0
        while time.time() < until:
            i += 1
            c.put_object(**b, Body=str(i).encode())

    def give_tags():
        c, i = s.client(), 0
        while time.time() < until:
            i += 1
            try:
                said[c.put_object_tagging(**b, Tagging={"TagSet": [{"Key": "n", "Value": str(i)}]})["VersionId"]] = str(i)
            except c.exceptions.ClientError as e:
                if e.response["Error"]["Code"] != "NoSuchKey" or len(said) > 0:
                    wrong.append(e)
    threads = [threading.Thread(target=f) for f in (store, give_tags)]
    [t.start() for t in threads], [t.join() for t in threads]
    assert not wrong and len(said) > 20, (wrong, len(said))
    for v, n in said.items():
        assert of(v) == {"n": n}, v
    return len(said)


def rights(s, s3):
    s3.put_object(Bucket=B, Key="r", Body=b"x", Tagging="a=1")
    reads, writes = (s.client(*s.new_key([{"bucket": B, "level": level}])) for level in ("read", "write"))
    assert tags(reads, "r") == {"a": "1"}
    refused(lambda: give(reads, "r", {"a": "2"}), "AccessDenied")
    refused(lambda: reads.delete_object_tagging(Bucket=B, Key="r"), "AccessDenied")
    give(writes, "r", {"a": "2"})
    refused(lambda: writes.put_bucket_tagging(Bucket=B, Tagging={"TagSet": many(1)}), "AccessDenied")
    assert tags(reads, "r") == {"a": "2"}


def at_once(s, s3):
    """One stores a file again and again, one changes its tags, and two copy it onto itself with new headers. Whoever has changed something
    finds it afterwards: neither a file nor its tags come back as they were before."""
    s3.put_object(Bucket=B, Key="busy", Body=b"0")
    s3.put_object(Bucket=B, Key="still", Body=b"0" * 5000)
    until, wrong, done = time.time() + SECONDS, [], {}

    def again(name, f):
        c, i = s.client(), 0
        try:
            while time.time() < until and not wrong:
                i += 1
                f(c, i)
        except Exception as e:
            wrong.append(f"{name}: {e!r}")
        done[name] = i

    def store(c, i):
        c.put_object(Bucket=B, Key="busy", Body=str(i).encode() * 3000)
        assert c.get_object(Bucket=B, Key="busy")["Body"].read() == str(i).encode() * 3000, f"file {i} is gone"

    def tag(c, i):
        give(c, "busy", {"n": str(i)})
        assert tags(c, "busy").get("n") in (None, str(i))   # (none: a new file came)
        give(c, "still", {"n": str(i)})
        assert tags(c, "still") == {"n": str(i)}, f"tag {i} is lost"

    def head(n):
        def f(c, i):
            c.copy_object(Bucket=B, Key="still", CopySource=f"{B}/still", MetadataDirective="REPLACE", Metadata={n: str(i)})
        return f

    def headed(name, f):   # (a copy may give up when it never gets through: that is an answer too)
        def g(c, i):
            try:
                f(c, i)
            except c.exceptions.ClientError as e:
                assert e.response["Error"]["Code"] == "OperationAborted", e
        return g

    all = {"files": store, "tags": tag, "copies 1": headed("1", head("a")), "copies 2": headed("2", head("b"))}
    threads = [threading.Thread(target=again, args=x) for x in all.items()]
    [t.start() for t in threads], [t.join() for t in threads]
    assert not wrong, wrong
    assert all.keys() == done.keys() and min(done.values()) > 10, done
    assert s3.get_object(Bucket=B, Key="still")["Body"].read() == b"0" * 5000
    return done


def many_taggers(s):
    """Of many who change the tags of a file at once each gets through, and one is the last."""
    wrong = []

    def f(n):
        c = s.client()
        try:
            for i in range(20):
                give(c, "still", {"by": f"{n} {i}"})
        except Exception as e:
            wrong.append(repr(e))
    threads = [threading.Thread(target=f, args=[n]) for n in range(8)]
    [t.start() for t in threads], [t.join() for t in threads]
    assert not wrong, wrong
    assert tags(s.s3, "still")["by"].endswith(" 19")


def found(s, s3):
    """The database finds files by a tag, with an index that has nothing of files without tags."""
    for i in range(30):
        s3.put_object(Bucket=B, Key=f"find/{i}", Body=b"", **({"Tagging": f"n={i % 3}&other=x"} if i % 2 else {}))
    files = s.db.kalkidb_files.objects
    want = {"b": B, "g": ["n", "1"], "k": {"$regex": "^find/"}}
    assert {d["k"] for d in files.find(want)} == {f"find/{i}" for i in range(30) if i % 2 and i % 3 == 1}
    plan = files.find({"b": B, "g": ["n", "1"]}).explain()
    assert "'tags'" in str(plan["queryPlanner"]["winningPlan"]), plan["queryPlanner"]
    assert plan["executionStats"]["totalKeysExamined"] <= 6, plan["executionStats"]


if __name__ == "__main__":
    with Server() as s:
        s3 = s.s3
        s3.create_bucket(Bucket=B)
        of_files(s, s3)
        limits(s3)
        copies(s3)
        in_parts(s3)
        links(s, s3)
        of_buckets(s, s3)
        versions = of_versions(s, s3)
        rights(s, s3)
        found(s, s3)
        done = at_once(s, s3)
        many_taggers(s)
        give(s3, "a", {"after": "a kill"})
        s3.put_bucket_tagging(Bucket=B, Tagging={"TagSet": many(3)})
        s.stop(kill=True)
        s.start()
        assert tags(s3, "a") == {"after": "a kill"} and s3.get_bucket_tagging(Bucket=B)["TagSet"] == many(3)
        assert s3.get_object(Bucket=B, Key="a")["Body"].read() == b"three"
        print("ok:", ", ".join(f"{n} {k}" for k, n in sorted(done.items())), f"at once, {versions} versions with tags of their own")

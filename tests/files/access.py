"""Rights finer than a level: folders, single actions, policies with conditions, groups, and the policy of a bucket, for keys and for people on
the dashboard. OLD=<program>: keys that this older one has made keep what they may do. Run: python3 tests/files/access.py"""
import datetime, http.client, json, os, threading, time, urllib.error, urllib.request
import boto3, pymongo
import server
from botocore.exceptions import ClientError
from lab import Line, code_of, keys_of, refused, until
from server import Server, free_port

NO = "AccessDenied"
ARN = "arn:aws:s3:::"


def access(s, what, **more):
    return s.db.admin.command("manageS3Access", what, **more)


def key(s, **more):
    """A client with a new key, and its id."""
    r = s.db.admin.command("manageS3Keys", "create", label="test", **more)
    return s.client(r["id"], r["secret"]), r["id"], r["secret"]


def say(effect, action, resource, **more):
    return {"Effect": effect, "Action": action, "Resource": resource, **more}


def doc(*statements):
    return json.dumps({"Version": "2012-10-17", "Statement": statements})


def fails(f, *words):
    try:
        f()
    except pymongo.errors.OperationFailure as e:
        assert all(w in str(e) for w in words), e
    else:
        raise AssertionError(f"went well, and should not: {words}")


def folders(s):
    """A folder is all there is for a key: with every kind of request."""
    s3 = s.s3
    for b in "photos", "other":
        s3.create_bucket(Bucket=b)
        for k in "uploads/a", "uploads/b/c", "uploadsx", "private/a", "top":
            s3.put_object(Bucket=b, Key=k, Body=k.encode(), Tagging="t=1" if k == "private/a" else "")
    b = {"Bucket": "photos"}
    c, id, _ = key(s, access=[{"bucket": "photos", "folder": "uploads/", "level": "write"}])
    assert c.get_object(**b, Key="uploads/a")["Body"].read() == b"uploads/a"
    c.put_object(**b, Key="uploads/new", Body=b"x")
    c.head_bucket(**b)
    assert keys_of(c, "photos", Prefix="uploads/") == ["uploads/a", "uploads/b/c", "uploads/new"]
    assert [x["Name"] for x in c.list_buckets()["Buckets"]] == ["photos"]
    away = {"CopySource": "photos/private/a"}
    for f in (lambda: c.get_object(**b, Key="uploadsx"), lambda: c.get_object(**b, Key="private/a"), lambda: c.put_object(**b, Key="top", Body=b""), lambda: c.delete_object(**b, Key="top"),
              lambda: c.put_object(**b, Key="uploads", Body=b""), lambda: c.put_object(**b, Key="/uploads/a", Body=b""),
              lambda: c.list_objects_v2(**b), lambda: c.list_objects(**b, Prefix="uploads"), lambda: c.list_objects_v2(**b, Prefix="private/"), lambda: c.list_object_versions(**b), lambda: c.list_multipart_uploads(**b),
              lambda: c.copy_object(**b, Key="uploads/stolen", **away), lambda: c.copy_object(**b, Key="out", CopySource="photos/uploads/a"), lambda: c.create_multipart_upload(**b, Key="private/x"),
              lambda: c.get_object_tagging(**b, Key="private/a"), lambda: c.put_object_tagging(**b, Key="private/a", Tagging={"TagSet": []}), lambda: c.get_bucket_policy(**b), lambda: c.delete_bucket(**b),
              lambda: c.get_object(Bucket="other", Key="uploads/a"), lambda: c.create_bucket(Bucket="uploads")):
        refused(f, NO)
    refused(lambda: c.head_object(**b, Key="private/a"), "403")
    # many at once: each for itself
    r = c.delete_objects(**b, Delete={"Objects": [{"Key": k} for k in ("uploads/new", "private/a", "top", "uploads/none")]})
    assert sorted(d["Key"] for d in r["Deleted"]) == ["uploads/new", "uploads/none"] and {(e["Key"], e["Code"]) for e in r["Errors"]} == {("private/a", NO), ("top", NO)}, r
    # in parts, also with a part that is a copy
    up = c.create_multipart_upload(**b, Key="uploads/big")["UploadId"]
    at = {**b, "Key": "uploads/big", "UploadId": up}
    refused(lambda: c.upload_part_copy(**at, PartNumber=1, **away), NO)
    tag = c.upload_part(**at, PartNumber=1, Body=b"x" * 100)["ETag"]
    assert len(c.list_parts(**at)["Parts"]) == 1 and [u["Key"] for u in c.list_multipart_uploads(**b, Prefix="uploads/")["Uploads"]] == ["uploads/big"]
    c.complete_multipart_upload(**at, MultipartUpload={"Parts": [{"PartNumber": 1, "ETag": tag}]})
    other = s3.create_multipart_upload(**b, Key="private/big")["UploadId"]
    refused(lambda: c.abort_multipart_upload(**b, Key="private/big", UploadId=other), NO)
    refused(lambda: c.list_parts(**b, Key="private/big", UploadId=other), NO)
    s3.abort_multipart_upload(**b, Key="private/big", UploadId=other)
    # another name: it takes the file from one place, and puts it into another
    line = Line(s.s3_port, (id, c._request_signer._credentials.secret_key))
    rename = lambda old, new: line.ask("PUT", f"/photos/{new}", b"", {"renameObject": ""}, {"x-amz-rename-source": f"/photos/{old}"})[0]
    assert (rename("uploads/big", "uploads/large"), rename("private/a", "uploads/mine"), rename("uploads/large", "large")) == (200, 403, 403)
    # links and forms are signed with a key, and open no more than it may do
    link = lambda k: s3_get(c.generate_presigned_url("get_object", Params={**b, "Key": k}))
    assert (link("uploads/a"), link("private/a")) == (200, 403)
    s3.delete_object(**b, Key="uploads/large")


def s3_get(url, method="GET", body=None):
    host, path = url.split("//")[1].split("/", 1)
    c = http.client.HTTPConnection(host, timeout=20)
    c.request(method, "/" + path, body)
    return c.getresponse().status


def parts(s):
    """Reading, uploading and deleting, each alone."""
    b = {"Bucket": "photos"}
    can = {}
    for part in "read", "upload", "delete":
        c, *_ = key(s, access=[{"bucket": "photos", "can": [part]}])
        s.s3.put_object(**b, Key="p", Body=b"1", Tagging="a=b")
        tries = {"get": lambda: c.get_object(**b, Key="p"), "list": lambda: c.list_objects_v2(**b), "put": lambda: c.put_object(**b, Key="q", Body=b"2"), "tag": lambda: c.put_object_tagging(**b, Key="p", Tagging={"TagSet": []}),
                 "copy": lambda: c.copy_object(**b, Key="r", CopySource="photos/p"), "delete": lambda: c.delete_object(**b, Key="p")}
        can[part] = [n for n, f in tries.items() if code_of(f) is None]
    assert can == {"read": ["get", "list"], "upload": ["put", "tag"], "delete": ["delete"]}, can


def policies(s):
    b = {"Bucket": "photos"}
    mine = lambda *st, **more: access(s, "setPolicy", name="p", policy=doc(*st), **more)
    mine(say("Allow", ["s3:GetObject", "s3:PutObject"], f"{ARN}photos/${{aws:username}}/*"), say("Allow", "s3:ListBucket", f"{ARN}photos", Condition={"StringLike": {"s3:prefix": "${aws:username}/*"}}), about="A folder for each")
    c, id, _ = key(s, policies=["p"])
    c.put_object(**b, Key=f"{id}/x", Body=b"1")
    assert keys_of(c, "photos", Prefix=f"{id}/") == [f"{id}/x"]
    for f in lambda: c.get_object(**b, Key="top"), lambda: c.list_objects_v2(**b), lambda: c.delete_object(**b, Key=f"{id}/x"), lambda: c.list_objects_v2(**b, Prefix=id):
        refused(f, NO)
    # a change counts at once, and a refusal wins over whatever allows it
    everything, eid, _ = key(s, access=[{"bucket": None, "level": "manage"}], policies=["p"])
    mine(say("Allow", "s3:*", "*"), say("Deny", "s3:Delete*", f"{ARN}photos/*"), say("Deny", "s3:*", [f"{ARN}other", f"{ARN}other/*"]))
    for x in c, everything:
        x.get_object(**b, Key="top")
        x.list_objects_v2(**b)
        refused(lambda: x.delete_object(**b, Key="top"), NO)
        refused(lambda: x.get_object(Bucket="other", Key="top"), NO)
        assert "other" not in [n["Name"] for n in x.list_buckets()["Buckets"]]
        r = x.delete_objects(**b, Delete={"Objects": [{"Key": "top"}]})
        assert [e["Code"] for e in r["Errors"]] == [NO], r
    # conditions
    for when, yes in [({"IpAddress": {"aws:SourceIp": "127.0.0.0/8"}}, True), ({"IpAddress": {"aws:SourceIp": "10.0.0.0/8"}}, False), ({"Bool": {"aws:SecureTransport": "true"}}, False), ({"Bool": {"aws:SecureTransport": "false"}}, True),
                      ({"DateLessThan": {"aws:CurrentTime": "2020-01-01T00:00:00Z"}}, False), ({"DateGreaterThan": {"aws:CurrentTime": "2020-01-01T00:00:00Z"}}, True), ({"StringEquals": {"aws:username": id}}, True)]:
        mine(say("Allow", "s3:GetObject", f"{ARN}photos/*", Condition=when))
        assert (code_of(lambda: c.get_object(**b, Key="top")) is None) == yes, when
    mine(say("Allow", "s3:PutObject", f"{ARN}photos/*", Condition={"StringEquals": {"s3:x-amz-storage-class": "STANDARD"}}))
    c.put_object(**b, Key="class", Body=b"", StorageClass="STANDARD")
    refused(lambda: c.put_object(**b, Key="class", Body=b""), NO)
    # tags need a right of their own, also those that come with a file
    refused(lambda: c.put_object(**b, Key="class", Body=b"", StorageClass="STANDARD", Tagging="a=b"), NO)
    # what is not understood is refused when it is saved, and what was there stays
    before = access(s, "list")["policies"]
    for bad in "{", "{}", doc(), doc({**say("Allow", "s3:GetObject", "*"), "Condition": {"StringLike": {"aws:SourceVpc": "x"}}}), doc(say("Allow", "s3:Fly", "*")), doc({**say("Allow", "s3:GetObject", "*"), "Principal": "*"}), doc(say("Permit", "*", "*")):
        fails(lambda: access(s, "setPolicy", name="p", policy=bad))
    fails(lambda: access(s, "setPolicy", name="p", policy=doc(say("Allow", "*", "*")), versoin=2), "versoin")
    assert access(s, "list")["policies"] == before and before[0]["about"] == "A folder for each" and before[0]["by"] == "root"
    fails(lambda: access(s, "deletePolicy", name="p"), "still used")
    fails(lambda: key(s, policies=["none"]), "none")
    # does the answer of "check" fit what happens?
    mine(say("Allow", "s3:GetObject", f"{ARN}photos/a*"))
    ask = lambda file, **more: access(s, "check", key=id, action="s3:GetObject", bucket="photos", file=file, **more)["allowed"]
    assert ask("a") and not ask("b") and access(s, "check", key=eid, action="s3:DeleteBucket", bucket="photos")["allowed"]


def groups(s):
    b = {"Bucket": "photos"}
    access(s, "setGroup", name="team", about="Those who read", access=[{"bucket": "photos", "level": "read"}])
    c, id, _ = key(s, groups=["team"])
    c.get_object(**b, Key="top")
    refused(lambda: c.put_object(**b, Key="g", Body=b""), NO)
    access(s, "setGroup", name="team", access=[{"bucket": "photos", "level": "read"}, {"bucket": "photos", "folder": "g/", "can": ["upload"]}])
    c.put_object(**b, Key="g/1", Body=b"")
    assert access(s, "list")["groups"][0]["about"] == "Those who read"
    access(s, "setPolicy", name="no", policy=doc(say("Deny", "s3:GetObject", f"{ARN}photos/top")))
    access(s, "setGroup", name="team", policies=["no"])
    refused(lambda: c.get_object(**b, Key="top"), NO)
    c.put_object(**b, Key="g/1", Body=b"")
    fails(lambda: access(s, "deletePolicy", name="no"), "the group team")
    fails(lambda: access(s, "deleteGroup", name="team"), "still used")
    s.db.admin.command("manageS3Keys", "update", id=id, groups=[], access=[{"bucket": "photos", "level": "read"}])
    c.get_object(**b, Key="top")
    access(s, "deleteGroup", name="team")
    # Whoever may not give rights on files changes nothing of this
    s.db.admin.command("createUser", "clerk", pwd="pw", roles=[{"role": "userAdmin", "db": "admin"}, {"role": "readWrite", "db": "kalkidb_files"}])
    clerk = pymongo.MongoClient("127.0.0.1", s.port, username="clerk", password="pw", directConnection=True)
    fails(lambda: clerk.admin.command("manageS3Access", "setGroup", name="team", access=[{"bucket": None, "level": "manage"}]), "not authorized")
    # and nobody changes it past this command
    before = access(s, "list")
    try:
        s.db["$external"].command("updateUser", "s3.access", customData={"s3": {"policies": []}})
    except pymongo.errors.OperationFailure:
        pass
    assert access(s, "list")["policies"] == before["policies"] != []


def of_buckets(s):
    """The policy of a bucket names keys and users, and refuses."""
    s3, b = s.s3, {"Bucket": "shared"}
    s3.create_bucket(**b)
    for k in "a", "in/a", "secret/a":
        s3.put_object(**b, Key=k, Body=b"1")
    c, id, _ = key(s, access=[{"bucket": "photos", "level": "read"}])
    refused(lambda: c.get_object(**b, Key="a"), NO)
    here, all = f"{ARN}shared", f"{ARN}shared/*"
    to = lambda *ids: {"Principal": {"AWS": [f"arn:aws:iam:::user/{i}" for i in ids]}}
    anyone = {"Principal": "*"}
    text = doc(say("Allow", ["s3:GetObject", "s3:PutObject"], f"{here}/in/*", **to(id)), say("Deny", "s3:*", f"{here}/secret/*", **anyone), say("Allow", "s3:GetObject", all, **anyone))
    s3.put_bucket_policy(**b, Policy=text)
    assert s3.get_bucket_policy(**b)["Policy"] == text and s3.get_bucket_policy_status(**b)["PolicyStatus"]["IsPublic"] is True
    c.put_object(**b, Key="in/b", Body=b"2")
    refused(lambda: c.put_object(**b, Key="b", Body=b"2"), NO)
    refused(lambda: c.delete_object(**b, Key="in/b"), NO)
    assert "shared" in [n["Name"] for n in c.list_buckets()["Buckets"]]
    # nobody gets what it refuses: no key that may do everything, and no stranger
    refused(lambda: s3.get_object(**b, Key="secret/a"), NO)
    visit = lambda k: s3_get(f"http://127.0.0.1:{s.s3_port}/shared/{k}")
    assert (visit("a"), visit("in/a"), visit("secret/a")) == (200, 200, 403)
    # whoever has shut everyone out can take it back
    s3.put_bucket_policy(**b, Policy=doc(say("Deny", "s3:*", [here, all], **anyone)))
    refused(lambda: s3.list_objects_v2(**b), NO)
    refused(lambda: s3.head_bucket(**b), "403")
    assert visit("a") == 403 and json.loads(s3.get_bucket_policy(**b)["Policy"])["Statement"][0]["Effect"] == "Deny"
    refused(lambda: c.delete_bucket_policy(**b), NO)
    for bad in [say("Allow", "s3:GetObject", all, **to("NOBODY")), say("Allow", "s3:GetObject", f"{ARN}photos/*", **to(id)), say("Allow", "s3:GetObject", all), say("Deny", "s3:GetObject", all, Principal={"AWS": "arn:aws:iam::123456789012:root"}),
                say("Deny", "s3:GetObject", all, NotPrincipal="*"), say("Deny", "s3:GetObject", all, **anyone, Condition={"StringEquals": {"aws:PrincipalOrgID": "o"}})]:
        refused(lambda: s3.put_bucket_policy(**b, Policy=doc(bad)), "MalformedPolicy")
    s3.delete_bucket_policy(**b)
    refused(lambda: s3.get_bucket_policy(**b), "NoSuchBucketPolicy")
    s3.list_objects_v2(**b)
    # it goes with its bucket
    s3.put_bucket_policy(**b, Policy=doc(say("Allow", "s3:*", [here, all], **to(id))))
    c.put_object(**b, Key="x", Body=b"")
    s3.delete_objects(**b, Delete={"Objects": [{"Key": k} for k in keys_of(s3, "shared")]})
    s3.delete_bucket(**b)
    s3.create_bucket(**b)
    refused(lambda: c.put_object(**b, Key="x", Body=b""), NO)
    refused(lambda: s3.get_bucket_policy(**b), "NoSuchBucketPolicy")


def meanwhile(s):
    """The right goes while the content is on its way: the file is not stored."""
    c, id, secret = key(s, access=[{"bucket": "photos", "folder": "slow/", "level": "write"}])
    size, half = 200_000, threading.Event()

    def body():
        yield b"x" * (size // 2)
        half.set()
        time.sleep(.7)
        yield b"x" * (size // 2)

    said = []
    t = threading.Thread(target=lambda: said.append(Line(s.s3_port, (id, secret)).ask("PUT", "/photos/slow/a", body(), None, {"content-length": str(size)})[0]))
    t.start()
    assert half.wait(20)
    s.db.admin.command("manageS3Keys", "update", id=id, access=[{"bucket": "photos", "folder": "slow2/", "level": "write"}])
    t.join()
    assert said == [403], said
    refused(lambda: s.s3.head_object(Bucket="photos", Key="slow/a"), "404")


def people(s, port):
    """The dashboard shows and does what the user may, as the S3 door does for a key."""
    from rights import Page
    s.s3.create_bucket(Bucket="desk")
    s.s3.put_bucket_versioning(Bucket="desk", VersioningConfiguration={"Status": "Enabled"})
    for k in "ann/a", "ann/b/c", "bob/a", "top", *(f"n{i:03}/x" for i in range(230)), "zed/x":
        s.s3.put_object(Bucket="desk", Key=k, Body=k.encode())
    on = lambda role: {"role": role, "db": "kalkidb_files"}
    for user, roles in ("ann", []), ("reader", [on("read")]), ("writer", [on("readWrite")]), ("none", []):
        s.db.admin.command("createUser", user, pwd="pw", roles=roles)
    page = {u: Page(port).enter(u) for u in ("ann", "reader", "writer", "none")}

    def ask(who, do, path="/api/files", **more):
        status, said = page[who].ask(path, do=do, **more)
        return said if isinstance(said, dict) and said.get("ok") else str(said)

    def no(r):
        assert isinstance(r, str) and "may not" in r, r

    names = lambda who: [b["name"] for b in ask(who, "buckets")["buckets"]]
    no(ask("none", "buckets")), no(ask("ann", "buckets"))
    assert "desk" in names("reader")
    access(s, "setUser", user="ann", access=[{"bucket": "desk", "folder": "ann/", "can": ["read", "upload"]}, {"bucket": "desk", "folder": "zed/", "level": "read"}])
    r = ask("ann", "buckets")
    assert [(b["name"], b["may"], b["opens"]) for b in r["buckets"]] == [("desk", ["read", "upload"], False)] and not r["writes"], r
    # the way to it, and nothing beside it, however many others there are
    top = ask("ann", "list", bucket="desk", prefix="", after="")
    folders, tries = list(top["folders"]), 0
    while "next" in top and tries < 9:
        top, tries = ask("ann", "list", bucket="desk", prefix="", after=top["next"]), tries + 1
        folders += top["folders"]
    assert folders == ["ann/", "zed/"] and top["files"] == [], (folders, top)
    inside = ask("ann", "list", bucket="desk", prefix="ann/", after="")
    assert [f["key"] for f in inside["files"]] == ["ann/a"] and inside["folders"] == ["ann/b/"] and inside["may"] == ["read", "upload"], inside
    assert ask("ann", "list", bucket="desk", prefix="zed/", after="")["may"] == ["read"]
    for do, more in [("list", {"prefix": "bob/", "after": ""}), ("list", {"prefix": "", "after": "", "flat": True}), ("find", {"prefix": "", "text": "a"}), ("card", {"key": "bob/a"}), ("remove", {"keys": ["ann/a"]}), ("versions", {"key": "bob/a"}), ("deleted", {"prefix": ""}),
                     ("describe", {"key": "top", "type": "a/b"}), ("make", {"bucket": "mine"}), ("drop", {}), ("begin", {"key": "bob/new"}), ("zip", {"keys": ["bob/a"], "folders": [], "base": ""}), ("zip", {"keys": [], "folders": ["bob/"], "base": ""}),
                     ("carry", {"keys": ["ann/a"], "base": "ann/", "toBucket": "desk", "to": "bob/"}), ("carry", {"keys": ["bob/a"], "base": "bob/", "toBucket": "desk", "to": "ann/"}), ("carry", {"keys": ["ann/a"], "base": "ann/", "toBucket": "desk", "to": "ann/z", "moves": True}),
                     ("carry", {"keys": [], "prefix": "bob/", "base": "bob/", "toBucket": "desk", "to": "ann/"}), ("undelete", {"keys": ["ann/a"]}), ("endVersion", {"key": "ann/a", "version": "x"})]:
        no(ask("ann", do, **{"bucket": "desk", **more}))
    ask("ann", "carry", bucket="desk", keys=["ann/a"], base="ann/", toBucket="desk", to="ann/copy-")
    assert [f["key"] for f in ask("ann", "find", bucket="desk", prefix="ann/", text="a")["files"] if "/b/" not in f["key"]] == ["ann/a", "ann/copy-a"]
    assert list(ask("ann", "settings", "/api/bucket", bucket="desk")["settings"]) == ["versions"]
    for do in "policy", "uploads":
        no(ask("ann", do, "/api/bucket", bucket="desk"))

    def file(who, method, k, body=None, more=""):
        c = http.client.HTTPConnection("127.0.0.1", port, timeout=20)
        c.request(method, f"/file?bucket=desk&key={k}{more}", body, {"Cookie": "; ".join(page[who].cookies), "Sec-Fetch-Site": "same-origin", **({"Content-Type": "application/x-kalkidb-file"} if body is not None else {})})
        r = c.getresponse()
        return r.status, r.read()

    assert file("ann", "GET", "ann/a") == (200, b"ann/a") and file("ann", "GET", "bob/a")[0] == 403 and file("none", "GET", "ann/a")[0] == 403
    kind = open(os.path.join(os.path.dirname(__file__), "../../src/doors/dashboard/mod.rs")).read().split("const FILE: &str = \"")[1].split('"')[0]

    def store(who, k):
        c = http.client.HTTPConnection("127.0.0.1", port, timeout=20)
        c.request("POST", f"/file?bucket=desk&key={k}", b"new", {"Cookie": "; ".join(page[who].cookies), "Sec-Fetch-Site": "same-origin", "Content-Type": kind})
        return c.getresponse().status

    assert (store("ann", "ann/new"), store("ann", "bob/new"), store("ann", "zed/new"), store("reader", "x"), store("writer", "x")) == (200, 403, 403, 403, 200)
    # a zip is for whoever has asked for it
    z = ask("ann", "zip", bucket="desk", keys=[], folders=["ann/"], base="")["id"]
    fetch = lambda who: file(who, "GET", "x", None, f"&zip={z}")[0]
    assert (fetch("ann"), fetch("writer")) == (200, 404)

    # roles are as they were: whoever reads sees all of the settings, whoever writes changes all but for whom it is open
    seen = ask("reader", "settings", "/api/bucket", bucket="desk")
    assert set(seen["settings"]) == {"cors", "versions", "rules", "tags", "public", "most", "locks"} and not seen["writes"] and not seen["opens"], seen
    assert ask("writer", "settings", "/api/bucket", bucket="desk")["writes"]
    ask("writer", "remove", bucket="desk", keys=["x"])["n"]
    no(ask("reader", "remove", bucket="desk", keys=["top"]))
    # and policies refuse them something too
    access(s, "setPolicy", name="nobob", policy=doc(say("Deny", "s3:*", f"{ARN}desk/bob/*")))
    access(s, "setUser", user="writer", policies=["nobob"])
    no(ask("writer", "card", bucket="desk", key="bob/a"))
    ask("writer", "card", bucket="desk", key="ann/a")["file"]
    # one who manages a bucket may open it, and set its policy, in the words of S3
    access(s, "setUser", user="none", access=[{"bucket": "desk", "level": "manage"}])
    r = ask("none", "settings", "/api/bucket", bucket="desk")
    assert r["writes"] and r["opens"], r
    text = doc(say("Allow", "s3:GetObject", f"{ARN}desk/bob/*", Principal={"AWS": "arn:aws:iam:::user/ann"}))
    ask("none", "setPolicy", "/api/bucket", bucket="desk", policy=text)["ok"]
    assert ask("none", "policy", "/api/bucket", bucket="desk")["policy"] == text == s.s3.get_bucket_policy(Bucket="desk")["Policy"]
    ask("ann", "card", bucket="desk", key="bob/a")["file"]
    assert "changed this meanwhile" in ask("none", "setPolicy", "/api/bucket", bucket="desk", policy="", was="x")
    ask("none", "setPolicy", "/api/bucket", bucket="desk", policy="", was=text)["ok"]
    no(ask("ann", "card", bucket="desk", key="bob/a"))
    # a new user with an old name is somebody else
    s.db.admin.command("dropUser", "ann")
    s.db.admin.command("createUser", "ann", pwd="pw", roles=[])
    page["ann"] = Page(port).enter("ann")
    no(ask("ann", "buckets"))


def older(old):
    """Keys and buckets that an older program has made are what they were."""
    now, server.EXE = server.EXE, old
    s = Server()
    made = {level: s.new_key([{"bucket": "box", "level": level}]) for level in ("read", "write", "manage")}
    s.s3.create_bucket(Bucket="box")
    s.s3.create_bucket(Bucket="more")
    s.s3.put_object(Bucket="box", Key="a", Body=b"1")
    text = doc(say("Allow", "s3:GetObject", f"{ARN}box/pub/*", Principal="*"))
    s.s3.put_bucket_policy(Bucket="box", Policy=text)

    def can():
        o = {}
        for level, who in made.items():
            c, b = s.client(*who), {"Bucket": "box"}
            tries = [lambda: c.get_object(**b, Key="a"), lambda: c.list_objects_v2(**b), lambda: c.list_object_versions(**b), lambda: c.head_bucket(**b), lambda: c.get_bucket_location(**b), lambda: c.get_bucket_versioning(**b), lambda: c.get_bucket_acl(**b), lambda: c.get_bucket_policy(**b),
                     lambda: c.get_bucket_cors(**b), lambda: c.get_bucket_lifecycle_configuration(**b), lambda: c.get_object_tagging(**b, Key="a"), lambda: c.put_object(**b, Key="b", Body=b""), lambda: c.put_object(**b, Key="b", Body=b"", Tagging="a=b"),
                     lambda: c.copy_object(**b, Key="c", CopySource="box/b"), lambda: c.put_object_tagging(**b, Key="b", Tagging={"TagSet": []}), lambda: c.create_multipart_upload(**b, Key="m"), lambda: c.list_multipart_uploads(**b), lambda: c.delete_object(**b, Key="b"),
                     lambda: c.delete_objects(**b, Delete={"Objects": [{"Key": "c"}]}), lambda: c.delete_object(**b, Key="a", VersionId="null") if level != "manage" else None, lambda: c.put_bucket_tagging(**b, Tagging={"TagSet": []}), lambda: c.get_object(Bucket="more", Key="a"), lambda: c.create_bucket(Bucket="third")]
            o[level] = [code_of(f) for f in tries] + [[x["Name"] for x in c.list_buckets()["Buckets"]]]
        return o

    before = can()
    s.stop()
    server.EXE = now
    s.start()
    try:
        assert can() == before, (before, can())
        assert s.client(*made["manage"]).get_bucket_policy(Bucket="box")["Policy"] == text
        shown = s.db.admin.command("manageS3Keys", "list")["keys"]
        assert sorted(k["access"][0]["level"] for k in shown) == ["manage", "manage", "read", "write"] and not any("policies" in k or "groups" in k for k in shown)
    finally:
        s.__exit__()


def together(s, port):
    """What came beside this asks the same check: locks, questions in SQL, temporary keys and forms."""
    from rights import Page
    s3, b = s.s3, {"Bucket": "vault"}
    s3.create_bucket(**b, ObjectLockEnabledForBucket=True)
    for k in "in/a.csv", "out/a.csv":
        s3.put_object(**b, Key=k, Body=b"n\n1\n")
    version = lambda k: s3.list_object_versions(**b, Prefix=k)["Versions"][0]["VersionId"]
    v, w = version("in/a.csv"), version("out/a.csv")
    soon = datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(days=2)
    until_then = {"Mode": "GOVERNANCE", "RetainUntilDate": soon}
    sql = dict(ExpressionType="SQL", Expression="SELECT * FROM S3Object", InputSerialization={"CSV": {}}, OutputSerialization={"CSV": {}})
    c, _, _ = key(s, access=[{"bucket": "vault", "folder": "in/", "level": "write"}])
    c.select_object_content(**b, Key="in/a.csv", **sql)
    c.put_object_retention(**b, Key="in/a.csv", Retention=until_then)
    for f in (lambda: c.select_object_content(**b, Key="out/a.csv", **sql), lambda: c.put_object_retention(**b, Key="out/a.csv", Retention=until_then),
              lambda: c.put_object_legal_hold(**b, Key="in/a.csv", LegalHold={"Status": "ON"}), lambda: c.put_object(**b, Key="in/b", Body=b"", ObjectLockLegalHoldStatus="ON"),
              lambda: c.delete_object(**b, Key="in/a.csv", VersionId=v, BypassGovernanceRetention=True),
              lambda: c.put_object_lock_configuration(**b, ObjectLockConfiguration={"ObjectLockEnabled": "Enabled"})):
        refused(f, NO)
    # a policy that refuses it is above what the key was given, and a form is a request as any other
    access(s, "setPolicy", name="no-locks", policy=doc(say("Deny", ["s3:PutObjectRetention", "s3:BypassGovernanceRetention"], f"{ARN}vault/*")))
    m, _, _ = key(s, access=[{"bucket": "vault", "level": "manage"}], policies=["no-locks"])
    refused(lambda: m.put_object(**b, Key="in/c", Body=b"", ObjectLockMode="GOVERNANCE", ObjectLockRetainUntilDate=soon), NO)
    refused(lambda: m.delete_object(**b, Key="in/a.csv", VersionId=v, BypassGovernanceRetention=True), NO)

    def form(who, fields):
        f = who.generate_presigned_post("vault", "in/form", Fields=dict(fields), Conditions=[{k: x} for k, x in fields.items()])
        part = lambda name, x: f'--e\r\nContent-Disposition: form-data; name="{name}"\r\n\r\n{x}\r\n'
        body = "".join(part(k, x) for k, x in f["fields"].items()) + '--e\r\nContent-Disposition: form-data; name="file"; filename="a"\r\n\r\nx\r\n--e--\r\n'
        try:
            return urllib.request.urlopen(urllib.request.Request(f["url"], body.encode(), {"Content-Type": "multipart/form-data; boundary=e"}), timeout=20).status
        except urllib.error.HTTPError as e:
            return e.code
    locked = {"x-amz-object-lock-mode": "GOVERNANCE", "x-amz-object-lock-retain-until-date": soon.strftime("%Y-%m-%dT%H:%M:%SZ")}
    assert (form(m, {}), form(m, locked), form(c, locked)) == (204, 403, 204)
    # a temporary key has what the policies and the bucket leave to the one that it comes from
    access(s, "setPolicy", name="only-in", policy=doc(say("Allow", "s3:*", [f"{ARN}vault", f"{ARN}vault/in/*"])))
    _, id, secret = key(s, policies=["only-in"])
    sts = boto3.client("sts", endpoint_url=s.s3.meta.endpoint_url, aws_access_key_id=id, aws_secret_access_key=secret, region_name="us-east-1")
    t = sts.assume_role(RoleArn="arn:aws:iam::123456789012:role/any", RoleSessionName="phone")["Credentials"]
    t = boto3.client("s3", endpoint_url=s.s3.meta.endpoint_url, aws_access_key_id=t["AccessKeyId"], aws_secret_access_key=t["SecretAccessKey"], aws_session_token=t["SessionToken"], region_name="us-east-1", config=s.s3.meta.config)
    t.get_object(**b, Key="in/a.csv")
    refused(lambda: t.get_object(**b, Key="out/a.csv"), NO)
    s3.put_bucket_policy(**b, Policy=doc(say("Deny", "s3:GetObject", f"{ARN}vault/in/*", Principal={"AWS": f"arn:aws:iam:::user/{id}"})))
    refused(lambda: t.get_object(**b, Key="in/a.csv"), NO)
    s3.delete_bucket_policy(**b)
    # on the dashboard
    s.db.admin.command("createUser", "keeper", pwd="pw", roles=[])
    s.db.admin.command("createUser", "scribe", pwd="pw", roles=[{"role": "readWrite", "db": "kalkidb_files"}])
    access(s, "setUser", user="keeper", policies=["only-in"])
    page = {u: Page(port).enter(u) for u in ("keeper", "scribe")}

    def asks(who, do, k, **more):
        said = page[who].ask("/api/files", do=do, **{"bucket": "vault", "key": k, **more})[1]
        assert isinstance(said, dict) and said.get("ok") or "may not" in str(said), said
        return isinstance(said, dict) and said.get("ok") == 1
    q = {"format": "csv", "sql": "SELECT * FROM S3Object"}
    assert asks("keeper", "query", "in/a.csv", **q) and asks("keeper", "query", "in/a.csv", version=v, **q)
    assert not asks("keeper", "query", "out/a.csv", **q) and not asks("keeper", "query", "out/a.csv", version=w, **q)
    assert not asks("keeper", "hold", "out/a.csv", version=w, held=True) and not asks("keeper", "lock", "out/a.csv", version=w)
    # whoever only works with the data can lock a file, but neither hold it nor pass by a lock. Whoever was given all of the folder can
    may = lambda who: page[who].ask("/api/files", do="card", bucket="vault", key="in/a.csv")[1]["may"]
    assert may("scribe") == ["locks"] and may("keeper") == ["locks", "ends", "holds"], (may("scribe"), may("keeper"))
    assert not asks("scribe", "hold", "in/a.csv", version=v, held=True) and not asks("scribe", "endVersion", "in/a.csv", version=v, past=True)
    assert asks("keeper", "hold", "in/a.csv", version=v, held=True) and asks("keeper", "hold", "in/a.csv", version=v, held=False)
    assert not asks("scribe", "make", "", bucket="locked", locks=True)
    assert asks("keeper", "endVersion", "in/a.csv", version=v, past=True)


if __name__ == "__main__":
    if os.environ.get("OLD"):
        older(os.environ["OLD"])
    port = free_port()
    with Server("--dashboard", port) as s:
        folders(s), parts(s), policies(s), groups(s), of_buckets(s), meanwhile(s), people(s, port), together(s, port)
        # all of it is there after a restart
        kept = access(s, "list")
        s.stop()
        s.start()
        again = access(s, "list")
        assert all(kept[k] == again[k] for k in ("policies", "groups", "users", "buckets"))
        log = open(s.log.name, errors="replace").read()
        assert "panicked" not in log, log[-3000:]
    print("folders, actions, policies, groups and the policies of buckets hold for keys and for people")

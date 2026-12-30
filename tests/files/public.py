"""Files that anyone may read: what a policy, a public access block and a website open, and above all what they don't. Strangers try all ways
around it that we know. Run: python3 tests/files/public.py"""
import http.client, json, socket, time, urllib.parse, urllib.request
from lab import code_of, refused, sign, until
from server import Server, free_port

SECRET = b"for keys only"


def ask(s, path, method="GET", body=None, **headers):
    """What a stranger gets: status, headers, body. The path goes out as it stands here."""
    c = http.client.HTTPConnection("127.0.0.1", s.s3_port, timeout=20)
    c.request(method, path, body, {k.replace("_", "-"): v for k, v in headers.items()})
    r = c.getresponse()
    return r.status, r.headers, r.read()


def closed(s, path, method="GET", **more):
    """Refused, with words that are the same for all, so that they tell nothing."""
    status, _, body = ask(s, path, method, **more)
    assert status == 403, (method, path, status, body[:300])
    assert SECRET not in body and (method == "HEAD" or b"<Code>AccessDenied</Code><Message>Sign the request with a key." in body), (method, path, body)


def policy(bucket, *prefixes, list=False):
    one = lambda action, on: {"Effect": "Allow", "Principal": "*", "Action": action, "Resource": on}
    all = [one("s3:GetObject", [f"arn:aws:s3:::{bucket}/{p}*" for p in prefixes])] if prefixes else []
    return json.dumps({"Version": "2012-10-17", "Statement": all + ([one("s3:ListBucket", f"arn:aws:s3:::{bucket}")] if list else [])})


def files(s):
    s3 = s.s3
    for b in "box", "other", "site":
        s3.create_bucket(Bucket=b)
        for k in "secret", "privat", "private/x", "pub", "a/../private/x", "../other/secret":
            s3.put_object(Bucket=b, Key=k, Body=SECRET)
    s3.put_object(Bucket="box", Key="pub/cat.jpg", Body=b"0123456789", ContentType="image/jpeg", CacheControl="max-age=60", Metadata={"by": "me"})
    s3.put_object(Bucket="box", Key="pub/\u00fc +&%2f.txt", Body=b"odd")
    s3.put_object(Bucket="box", Key="pub/page.html", Body=b"<script>1</script>", ContentType="text/html")
    s3.put_object(Bucket="box", Key="pub/a.pdf", Body=b"%PDF", ContentType="application/pdf")


def reading(s):
    s3 = s.s3
    everything = ["/box/pub/cat.jpg", "/box/secret", "/box", "/box/", "/none", "/none/x", "/", "/other/secret"]
    for p in everything:
        closed(s, p)
    s3.put_bucket_policy(Bucket="box", Policy=policy("box", "pub/"))
    etag = s3.head_object(Bucket="box", Key="pub/cat.jpg")["ETag"]
    status, h, body = ask(s, "/box/pub/cat.jpg")
    assert (status, body, h["ETag"], h["Content-Type"], h["Cache-Control"], h["x-amz-meta-by"]) == (200, b"0123456789", etag, "image/jpeg", "max-age=60", "me")
    assert h["X-Content-Type-Options"] == "nosniff" and h["Content-Security-Policy"] == "sandbox"
    assert ask(s, "/box/pub/page.html")[1]["Content-Security-Policy"] == "sandbox" and ask(s, "/box/pub/a.pdf")[1]["Content-Security-Policy"] is None
    status, h, body = ask(s, "/box/pub/cat.jpg", "HEAD")
    assert (status, body, h["Content-Length"]) == (200, b"", "10")
    assert ask(s, "/box/pub/cat.jpg", Range="bytes=2-4")[::2] == (206, b"234") and ask(s, "/box/pub/cat.jpg", Range="bytes=20-")[0] == 416
    assert ask(s, "/box/pub/cat.jpg", If_None_Match=etag)[0] == 304 and ask(s, "/box/pub/cat.jpg", If_Match='"x"')[0] == 412
    assert ask(s, "/box/pub/cat.jpg?v=3&utm_source=x")[2] == b"0123456789"     # as people do it with their files
    assert ask(s, "/box/" + urllib.parse.quote("pub/\u00fc +&%2f.txt"))[2] == b"odd" and ask(s, "/box%2Fpub/cat.jpg")[0] == 400
    assert ask(s, "/box/pub/none")[0] == 404    # (all there may be read, so this tells nothing)
    for p in everything[1:]:
        closed(s, p)
    print("done: reading", flush=True)


def around(s):
    """Only pub/ of box is open."""
    good = "/box/pub/cat.jpg"
    for p in ["/box/pub", "/box/Pub/cat.jpg", "/box/private/x", "/box/privat", "/box//pub/cat.jpg", "/box/./pub/cat.jpg", "/box/a/../private/x", "/box/../other/secret", "/box/%2e%2e/other/secret", "/box/..%2fother%2fsecret",
              "/box%2f..%2fother/secret", "/box%2fsecret", "/box%252fsecret", "//box/secret", "/BOX/pub/cat.jpg", "/box%00/pub", "/box/%70ub", "/other/pub/cat.jpg", "/other%2f../box/secret", "/.box/x", "/box?prefix=pub/", "/box/?list-type=2&prefix=pub/",
              "/kalkidb_files/objects", "/$cmd/x"]:
        status, _, body = ask(s, p)
        assert status in (400, 403) and SECRET not in body, (p, status, body)
    # names are only names: with the beginning that is open, these are files in pub/ that aren't there
    for p in ["/box/pub/../secret", "/box/pub/../../other/secret", "/box/pub/%2e%2e/secret", "/box/pub/..%2fsecret", "/box/pub%2f..%2fsecret", "/box/pub/..;/secret", "/box/pub//", "/box/pub/..%5csecret", "/box/pub/", "/box/%70ub/secret"]:
        status, _, body = ask(s, p)
        assert status == 404 and SECRET not in body, (p, status, body)
    for word in ["acl", "versions", "versionId=null", "versionId=", "versionId=1", "uploads", "uploadId=1", "policy", "policyStatus", "website", "publicAccessBlock", "cors", "tagging", "attributes", "retention", "legal-hold", "torrent", "location",
                 "versioning", "lifecycle", "notification", "encryption", "logging", "delete", "response-content-type=text/html", "response-content-disposition=x", "Response-Expires=x", "%61cl", "X-Amz-Expires=9"]:
        for p in good, "/box", "/box/":
            for q in f"{p}?{word}", f"{p}?v=1&{word}", f"{p}?list-type=2&{word}":
                status, _, body = ask(s, q)
                assert status in (400, 403) and b"0123456789" not in body and b"<Key>" not in body, (q, status, body)
    for m in "PUT", "POST", "DELETE":
        for p in good, "/box/pub/new", "/box", "/box?delete", "/box?policy", "/box?website", "/box/pub/new?uploads", "/box/pub/new?uploadId=1&partNumber=1":
            closed(s, p, m, body=b"<x/>")
    closed(s, "/box/pub/copy", "PUT", x_amz_copy_source="/box/secret")
    closed(s, good, body=b"a body")
    assert ask(s, good, x_amz_copy_source="/box/secret", x_amz_rename_source="/box/secret", x_original_url="/box/secret", x_http_method_override="DELETE", x_forwarded_host="other")[2] == b"0123456789"
    # who says that it is signed is asked for a right signature
    for h in {"Authorization": "Basic cm9vdDpyb290"}, {"Authorization": "Bearer x"}, {"Authorization": "AWS4-HMAC-SHA256 Credential=a/20200101/us-east-1/s3/aws4_request, SignedHeaders=host, Signature=0"}:
        assert ask(s, good, **h)[0] in (400, 403), h
    for q in "X-Amz-Algorithm=AWS4-HMAC-SHA256", "X-Amz-Signature=0", "AWSAccessKeyId=a&Signature=b":
        assert ask(s, f"{good}?{q}")[0] in (400, 403), q
    assert s.s3.get_object(Bucket="box", Key="pub/cat.jpg")["Body"].read() == b"0123456789" and "Uploads" not in s.s3.list_multipart_uploads(Bucket="box")
    # a key gets what it is for, and no more because a bucket is open
    one = s.client(*s.new_key([{"bucket": "other", "level": "read"}]))
    refused(lambda: one.get_object(Bucket="box", Key="secret"), "AccessDenied")
    refused(lambda: one.put_bucket_policy(Bucket="other", Policy=policy("other", "")), "AccessDenied")
    refused(lambda: s.client(*s.new_key([{"bucket": "other", "level": "write"}])).put_bucket_policy(Bucket="other", Policy=policy("other", "")), "AccessDenied")
    print("done: ways around", flush=True)


def listing(s):
    s3 = s.s3
    s3.put_bucket_policy(Bucket="box", Policy=policy("box", list=True))
    for p in "/box", "/box/", "/box?list-type=2&prefix=pr", "/box?delimiter=/", "/box?encoding-type=url&max-keys=3&v=1":
        status, _, body = ask(s, p)
        assert status == 200 and b"<ListBucketResult" in body and b"private" in body.replace(b"<Prefix>pr<", b""), (p, body)
    assert b"<Owner>" not in ask(s, "/box?list-type=2&fetch-owner=true")[2]
    assert ask(s, "/box", "HEAD")[0] == 200 and ask(s, "/box?list-type=3")[0] == 400
    closed(s, "/box/pub/cat.jpg")
    closed(s, "/box?versions")
    closed(s, "/box?uploads")
    closed(s, "/")
    s3.put_bucket_policy(Bucket="box", Policy=policy("box", "", list=True))
    assert ask(s, "/box/secret")[2] == SECRET
    closed(s, "/other/secret")
    print("done: lists", flush=True)


def settings(s):
    s3, b = s.s3, {"Bucket": "box"}
    text = policy("box", "pub/", "b/", list=True)
    s3.put_bucket_policy(**b, Policy=text)
    assert s3.get_bucket_policy(**b)["Policy"] == text and s3.get_bucket_policy_status(**b)["PolicyStatus"]["IsPublic"] is True
    # what we can't do is refused as a whole, and what was there stays
    p = json.loads(text)
    for change, code in [({"Effect": "Deny"}, "NotImplemented"), ({"Condition": {"Bool": {"aws:SecureTransport": "true"}}}, "NotImplemented"), ({"Principal": {"AWS": "arn:aws:iam::1:root"}}, "NotImplemented"), ({"Action": "s3:*"}, "NotImplemented"),
                         ({"Action": ["s3:GetObject", "s3:PutObject"]}, "NotImplemented"), ({"Resource": "arn:aws:s3:::other/*"}, "MalformedPolicy"), ({"Resource": "arn:aws:s3:::box/x"}, "NotImplemented")]:
        refused(lambda: s3.put_bucket_policy(**b, Policy=json.dumps({**p, "Statement": [p["Statement"][1], {**p["Statement"][0], **change}]})), code)
    refused(lambda: s3.put_bucket_policy(**b, Policy="hello"), "MalformedPolicy")
    refused(lambda: s3.put_bucket_policy(**b, Policy=policy("box", *map(str, range(101)))), "InvalidArgument")
    assert s3.get_bucket_policy(**b)["Policy"] == text
    refused(lambda: s3.put_bucket_policy(Bucket="none", Policy=policy("none", "")), "NoSuchBucket")
    # access lists open nothing
    for acl in "public-read", "public-read-write", "authenticated-read":
        refused(lambda: s3.put_bucket_acl(**b, ACL=acl), "NotImplemented")
        refused(lambda: s3.put_object_acl(**b, Key="secret", ACL=acl), "NotImplemented")
        refused(lambda: s3.create_bucket(Bucket="opened", ACL=acl), "NotImplemented")
    closed(s, "/box/secret")
    # the block closes at once, and opens again
    block = lambda **k: s3.put_public_access_block(**b, PublicAccessBlockConfiguration=k)
    block(RestrictPublicBuckets=True)
    [closed(s, p) for p in ("/box/pub/cat.jpg", "/box", "/box/pub/none")]
    assert s3.get_public_access_block(**b)["PublicAccessBlockConfiguration"] == {"BlockPublicAcls": False, "IgnorePublicAcls": False, "BlockPublicPolicy": False, "RestrictPublicBuckets": True}
    block(BlockPublicPolicy=True)
    assert ask(s, "/box/pub/cat.jpg")[0] == 200
    refused(lambda: s3.put_bucket_policy(**b, Policy=policy("box", "")), "AccessDenied")
    s3.delete_bucket_policy(**b)
    closed(s, "/box/pub/cat.jpg")
    refused(lambda: s3.get_bucket_policy(**b), "NoSuchBucketPolicy")
    refused(lambda: s3.get_bucket_policy_status(**b), "NoSuchBucketPolicy")
    refused(lambda: s3.put_bucket_policy(**b, Policy=text), "AccessDenied")
    s3.delete_public_access_block(**b)
    refused(lambda: s3.get_public_access_block(**b), "NoSuchPublicAccessBlockConfiguration")
    assert "public" not in s.db.kalkidb_files.buckets.find_one({"_id": "box"})
    # on and off, each from the next request on, also on a connection that stays
    c = http.client.HTTPConnection("127.0.0.1", s.s3_port)
    for i in range(10):
        s3.put_bucket_policy(**b, Policy=text) if i % 2 == 0 else s3.delete_bucket_policy(**b)
        c.request("GET", "/box/pub/cat.jpg")
        r = c.getresponse()
        assert (r.status, len(r.read()) == 10) == ((200, True) if i % 2 == 0 else (403, False)), i
    # a bucket that is made anew is private, and the log says who has opened what
    s3.create_bucket(Bucket="again")
    s3.put_bucket_policy(Bucket="again", Policy=policy("again", ""))
    s3.delete_bucket(Bucket="again")
    s3.create_bucket(Bucket="again")
    s3.put_object(Bucket="again", Key="x", Body=SECRET)
    closed(s, "/again/x")
    log = open(s.log.name).read()
    assert f"anyone may read all its files in the bucket again, without a key. Set by the S3 key {s.key}" in log and "the bucket box is private again" in log, log[-3000:]
    print("done: settings", flush=True)


def website(s):
    s3, b = s.s3, {"Bucket": "site"}
    page = lambda k, text: s3.put_object(**b, Key=k, Body=text, ContentType="text/html")
    [page(k, k.encode()) for k in ("index.html", "docs/index.html", "docs/a.html", "err/404.html", "private/index.html")]
    site = {"IndexDocument": {"Suffix": "index.html"}, "ErrorDocument": {"Key": "err/404.html"}}
    s3.put_bucket_website(**b, WebsiteConfiguration=site)
    got = s3.get_bucket_website(**b)
    assert {k: got[k] for k in site} == site
    # a website alone opens nothing
    [closed(s, p) for p in ("/site", "/site/", "/site/index.html", "/site/none", "/site/docs")]
    s3.put_bucket_policy(**b, Policy=policy("site", "index.html", "docs/", "err/"))
    for p, status, body in [("/site/", 200, b"index.html"), ("/site/docs/", 200, b"docs/index.html"), ("/site/docs/a.html", 200, b"docs/a.html"), ("/site/docs/none", 404, b"err/404.html"), ("/site/docs/none/", 404, b"err/404.html"),
                            ("/site/secret", 403, b"err/404.html"), ("/site/private/", 403, b"err/404.html"), ("/site/private", 403, b"err/404.html")]:
        got = ask(s, p, Range="bytes=0-1", If_None_Match="*") if status > 400 else ask(s, p)
        assert (got[0], got[2], got[1]["Content-Type"]) == (status, body, "text/html"), (p, got)
        assert got[1]["Content-Security-Policy"] is None and got[1]["X-Content-Type-Options"] == "nosniff" and got[1]["Set-Cookie"] is None
        head = ask(s, p, "HEAD")
        assert (head[0], head[1]["Content-Length"], head[2]) == (status, str(len(body)), b""), (p, head)
    for p, to in ("/site", "/site/"), ("/site?a=1", "/site/?a=1"), ("/site/docs", "/site/docs/"), ("/site/docs?x", "/site/docs/?x"):
        got = ask(s, p)
        assert (got[0], got[1]["Location"]) == (302, to), (p, got[0], got[1].items())
    assert urllib.request.urlopen(f"http://127.0.0.1:{s.s3_port}/site/docs").read() == b"docs/index.html"
    for p in "/site?list-type=2", "/site/?prefix=", "/site?versions", "/site/docs/a.html?acl", "/site/docs/a.html?response-content-type=x":
        closed(s, p)
    for p in "//evil.example/site", "/%5cevil.example", "/site/..//evil.example", "/site//evil.example", "/site/%0d%0aX-Evil:1":
        got = ask(s, p)
        assert got[0] in (400, 403, 404) and got[1]["Location"] is None and got[1]["X-Evil"] is None, (p, got)
    # programs with a key see the bucket, not the website
    assert s3.list_objects_v2(**b)["KeyCount"] > 5
    refused(lambda: s3.get_object(**b, Key="docs/"), "NoSuchKey")
    # an error page that is not open is not shown
    s3.put_bucket_website(**b, WebsiteConfiguration={**site, "ErrorDocument": {"Key": "secret"}})
    got = ask(s, "/site/docs/none")
    assert got[0] == 404 and b"<Code>NoSuchKey</Code>" in got[2]
    closed(s, "/site/secret")
    for wrong in {"RedirectAllRequestsTo": {"HostName": "a.example"}}, {**site, "RoutingRules": [{"Redirect": {"HostName": "a.example"}}]}:
        refused(lambda: s3.put_bucket_website(**b, WebsiteConfiguration=wrong), "NotImplemented")
    refused(lambda: s3.put_bucket_website(**b, WebsiteConfiguration={"IndexDocument": {"Suffix": "a/b"}}), "InvalidArgument")
    # each setting goes alone
    s3.delete_bucket_website(**b)
    refused(lambda: s3.get_bucket_website(**b), "NoSuchWebsiteConfiguration")
    closed(s, "/site/")
    assert ask(s, "/site/index.html")[0] == 200
    print("done: websites", flush=True)


def crowd(s):
    """Strangers who read slowly take the places that are for them, and leave those of the keys."""
    s.s3.put_bucket_policy(Bucket="box", Policy=policy("box", "pub/"))
    s.s3.put_object(Bucket="box", Key="pub/big", Body=bytes(24 << 20))
    s.s3.put_object(Bucket="box", Key="big", Body=bytes(24 << 20))
    all = []
    def reader(head):
        c = socket.create_connection(("127.0.0.1", s.s3_port), 5)
        c.sendall(head)
        all.append(c)
        return c
    plain = b"GET /box/pub/big HTTP/1.1\r\nHost: a\r\n\r\n"
    codes = lambda some: sorted(c.recv(12)[9:] for c in some)
    guests = [reader(plain) for _ in range(140)]
    assert codes(guests) == [b"200"] * 128 + [b"503"] * 12
    status, h, body = ask(s, "/box/pub/cat.jpg")
    assert status == 503 and h["Retry-After"] and b"SlowDown" in body
    # and 100 with keys come in beside them, and one more that is quick
    host = f"127.0.0.1:{s.s3_port}"
    def signed():
        h, path = sign((s.key, s.secret), "GET", host, "/box/big")
        return f"GET {path} HTTP/1.1\r\n".encode() + b"".join(f"{k}: {v}\r\n".encode() for k, v in h.items()) + b"\r\n"
    keys = [reader(signed()) for _ in range(100)]
    assert codes(keys) == [b"200"] * 100
    t = time.monotonic()
    assert s.s3.get_object(Bucket="box", Key="secret")["Body"].read() == SECRET and time.monotonic() - t < 2
    [c.close() for c in all]
    until(lambda: ask(s, "/box/pub/cat.jpg")[0] == 200, 20, "places are given back")
    # idle connections of strangers leave some of the places to wait at, too
    idle = []
    for _ in range(200):
        c = http.client.HTTPConnection("127.0.0.1", s.s3_port, timeout=20)
        c.request("GET", "/box/pub/cat.jpg")
        r = c.getresponse()
        assert r.status == 200 and r.read() == b"0123456789"
        idle.append(r.headers["Connection"])
        all.append(c)
    assert 100 <= idle.count("keep-alive") <= 128, idle.count("keep-alive")
    [c.close() for c in all]
    # one address has a few of the places for guests, unless it is this machine. (A proxy that we trust names the address.)
    far = [reader(plain.replace(b"\r\n\r\n", b"\r\nX-Forwarded-For: 203.0.113.%d\r\n\r\n" % (1 + i // 70))) for i in range(140)]
    first, second = codes(far[:70]), codes(far[70:])
    assert first == [b"200"] * 16 + [b"503"] * 54 and second == first, (first, second)
    [c.close() for c in all]
    print("done: crowds", flush=True)


def dashboard():
    """The dashboard never serves a file that is open, least of all a page."""
    port = free_port()
    with Server("--dashboard", port) as s:
        s.s3.create_bucket(Bucket="site")
        s.s3.put_object(Bucket="site", Key="index.html", Body=b"<script>evil</script>", ContentType="text/html")
        s.s3.put_bucket_policy(Bucket="site", Policy=policy("site", "", list=True))
        s.s3.put_bucket_website(Bucket="site", WebsiteConfiguration={"IndexDocument": {"Suffix": "index.html"}})
        assert ask(s, "/site/")[2] == b"<script>evil</script>"
        s.s3_port, was = port, s.s3_port
        for p in "/site/", "/site/index.html", "/site", "/api/file?bucket=site&key=index.html", "/api/storage", "/api/bucket":
            assert b"evil" not in ask(s, p)[2], p
        s.s3_port = was
        # it is kept over a restart
        s.stop(kill=True)
        s.start()
        assert ask(s, "/site/")[2] == b"<script>evil</script>"
    print("done: the dashboard", flush=True)


def members():
    """The settings hold on each member of a replica set as soon as it has them, and strangers can read from all."""
    with Server("--replSet", "rs", inside=True) as a, Server("--replSet", "rs", inside=True) as b:
        a.inside.admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": i, "host": f"127.0.0.1:{m.port}", "priority": 1 - i} for i, m in enumerate((a, b))]})
        until(lambda: a.inside.admin.command("hello")["isWritablePrimary"], 30, "a primary")
        a.inside.admin.command("createUser", "root", pwd="root", roles=["root"])
        until(lambda: b.inside.admin.command("hello").get("secondary"), 30, "a second member")
        a.s3.create_bucket(Bucket="box")
        a.s3.put_object(Bucket="box", Key="x", Body=b"open")
        # (it answers once it has had all that the primary has)
        until(lambda: ask(b, "/box/x")[0] != 503, 10, "the second member has the newest files")
        closed(b, "/box/x")
        a.s3.put_bucket_policy(Bucket="box", Policy=policy("box", ""))
        until(lambda: ask(b, "/box/x")[2] == b"open", 10, "the second member opens the bucket")
        refused(lambda: b.client(a.key, a.secret).delete_bucket_policy(Bucket="box"), "ServiceUnavailable")
        assert ask(a, "/box/x")[0] == 200
        a.s3.delete_bucket_policy(Bucket="box")
        closed(a, "/box/x")
        until(lambda: ask(b, "/box/x")[0] == 403, 10, "the second member closes it")
    print("done: members", flush=True)


with Server("--s3Proxy", "127.0.0.1") as s:
    files(s)
    for f in reading, around, listing, settings, website, crowd:
        f(s)
    assert code_of(lambda: s.s3.head_bucket(Bucket="box")) is None
    log = open(s.log.name, errors="replace").read()
    assert "panicked" not in log and s.secret not in log, log[-3000:]
dashboard()
members()
print("ok")

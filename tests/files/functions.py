"""Programs that change a file while it is read (GET ?lambdaArn=, as MinIO's Object Lambda): what they are asked, what the reader gets, that
nobody gets the unchanged file that way, who may set them, and programs that are away, silent or broken off.
Run: python3 tests/files/functions.py"""
import gzip, hashlib, hmac, http.server, json, threading, time
from concurrent.futures import ThreadPoolExecutor
import pymongo, urllib3
from pymongo.errors import OperationFailure
from server import Server, free_port

web = urllib3.PoolManager(retries=False, maxsize=100)
TEXT = b"hush: the number is 4711\n" * 20_000


class Program:
    """One as MinIO's manual writes it: it gets the file by the link, and answers with route and token."""

    def __init__(self):
        self.asked, self.secret, self.how = [], None, "upper"
        me = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self):
                body = self.rfile.read(int(self.headers["Content-Length"]))
                t, v = (p.split("=")[1] for p in self.headers["x-kalkidb-signature"].split(","))
                assert not me.secret or v == hmac.new(me.secret.encode(), t.encode() + b"." + body, hashlib.sha256).hexdigest()
                d = json.loads(body)
                me.asked.append(d)
                me.answer(self, d, d["getObjectContext"])

            def log_message(self, *_):
                pass

        self.web = type("Web", (http.server.ThreadingHTTPServer,), {"request_queue_size": 200})(("127.0.0.1", 0), Handler)
        self.web.daemon_threads = True
        self.url = f"http://127.0.0.1:{self.web.server_port}/change"
        threading.Thread(target=self.web.serve_forever, args=(0.05,), daemon=True).start()

    def answer(self, h, d, g):
        how, status, more = self.how, 200, {"x-amz-request-route": g["outputRoute"], "x-amz-request-token": g["outputToken"]}
        if how == "forged":
            more["x-amz-request-token"] = "0" * 64
        if how == "bare":
            more = {}
        if how == "breaks":
            status, more = 500, {}
        if how == "redirects":
            status, more["Location"] = 302, self.url
        out = b""
        if how in ("upper", "chunked", "cut", "headers", "part"):
            r = web.request("GET", g["inputS3Url"])
            assert r.status == 200, r.data
            out = r.data.upper()
        if how == "headers":
            out = gzip.compress(out)
            more |= {"Content-Type": "text/html", "x-amz-fwd-header-content-type": "text/plain", "Content-Encoding": "gzip", "x-amz-fwd-header-x-amz-meta-by": "me", "x-amz-fwd-header-etag": '"1"',
                     "x-amz-fwd-header-set-cookie": "a=b", "x-amz-fwd-header-access-control-allow-origin": "*", "Set-Cookie": "c=d", "x-amz-fwd-header-content-security-policy": "none"}
        if how == "part":
            assert d["userRequest"]["headers"]["Range"] == ["bytes=0-3"]
            more |= {"x-amz-fwd-status": "206", "x-amz-fwd-header-content-range": f"bytes 0-3/{len(out)}"}
            out = out[:4]
        if how == "refuses":
            more |= {"x-amz-fwd-status": "403", "x-amz-fwd-error-code": "NotForYou", "x-amz-fwd-error-message": "<no>"}
        h.send_response(status)
        for k, v in more.items():
            h.send_header(k, v)
        if how in ("chunked", "cut"):
            h.send_header("Transfer-Encoding", "chunked")
            h.end_headers()
            for i in range(0, len(out), 50_000):
                p = out[i:i + 50_000]
                h.wfile.write(b"%x\r\n" % len(p) + p + b"\r\n")
                if how == "cut" and i > 200_000:
                    h.close_connection = True
                    return
            h.wfile.write(b"0\r\n\r\n")
        else:
            h.send_header("Content-Length", str(len(out)))
            h.end_headers()
            h.wfile.write(out)


def arn(name="up"):
    return f"arn:minio:s3-object-lambda::{name}:webhook"


def refused(f, code):
    try:
        f()
    except OperationFailure as e:
        assert e.code == code, e
        return
    raise AssertionError("it was not refused")


def link(s3, method="get_object", key="a", **more):
    """A link with lambdaArn in what is signed, as MinIO's kits make them."""
    def add(request, **_):
        request.url += ("&" if "?" in request.url else "?") + "lambdaArn=" + more["arn"].replace(":", "%3A")
    p = {k: v for k, v in more.items() if k != "arn"}
    name = "before-sign.s3." + {"get_object": "GetObject", "head_object": "HeadObject", "put_object": "PutObject", "list_objects_v2": "ListObjectsV2"}[method]
    s3.meta.events.register(name, add)
    try:
        return s3.generate_presigned_url(method, Params={"Bucket": "box", **({"Key": key} if key else {}), **p})
    finally:
        s3.meta.events.unregister(name, add)


if __name__ == "__main__":
    with Server("--fileEventsTo", "127.0.0.1") as s:
        p, admin = Program(), s.db.admin
        do = lambda what, **m: admin.command("manageFileFunctions", what, **m)
        s.s3.create_bucket(Bucket="box")
        s.s3.put_object(Bucket="box", Key="a", Body=TEXT, ContentType="text/plain")
        s.s3.put_object(Bucket="box", Key="strange ü+&.txt", Body=b"strange")
        get = lambda key="a", s3=s.s3, method="GET", name="up", headers={}, what="get_object", **m: web.request(method, link(s3, what, key, arn=arn(name), **m), headers=headers)

        r = do("create", name="up", url=p.url)
        p.secret = r["secret"]
        assert r["arn"] == arn() and do("test", name="up")["reached"]
        r = get(headers={"X-Mine": "1", "Cookie": "a=b"})
        assert r.status == 200 and r.data == TEXT.upper(), (r.status, r.data[:300])
        assert r.headers["Content-Security-Policy"] == "sandbox" and r.headers["Cache-Control"] == "private"
        d = p.asked[-1]
        assert d["protocolVersion"] == "1.0" and d["userIdentity"] == {"type": "IAMUser", "principalId": s.key, "accessKeyId": s.key}
        assert d["userRequest"]["headers"]["X-Mine"] == ["1"] and "Cookie" not in d["userRequest"]["headers"]
        assert d["userRequest"]["url"] == f"http://127.0.0.1:{s.s3_port}/box/a?lambdaArn=" + arn().replace(":", "%3A"), d["userRequest"]["url"]
        assert get("strange ü+&.txt").data == b"STRANGE"
        p.how = "chunked"
        r = get()
        assert r.status == 200 and r.data == TEXT.upper() and "Content-Length" not in r.headers
        p.how = "headers"
        r = get()
        assert r.data == TEXT.upper() and r.headers["Content-Type"] == "text/plain" and r.headers["x-amz-meta-by"] == "me" and r.headers["ETag"] == '"1"'
        assert "Set-Cookie" not in r.headers and "Access-Control-Allow-Origin" not in r.headers and r.headers["Content-Security-Policy"] == "sandbox"
        p.how = "part"
        r = get(headers={"Range": "bytes=0-3"})
        assert r.status == 206 and r.data == b"HUSH" and r.headers["Content-Range"] == f"bytes 0-3/{len(TEXT)}"
        p.how = "upper"
        assert get(headers={"Range": "bytes=0-3"}).data == TEXT.upper(), "a program that knows nothing of ranges gives all"
        assert get(ResponseContentDisposition="attachment").headers["Content-Disposition"] == "attachment"
        print("the reader gets what the program makes of the file")

        p.how = "refuses"
        r = get()
        assert r.status == 403 and b"<Code>NotForYou</Code>" in r.data and b"&lt;no&gt;" in r.data
        for how, status, code in [("forged", 400, "LambdaInvalidResponse"), ("bare", 400, "LambdaInvalidResponse"), ("breaks", 400, "LambdaRuntimeError"), ("redirects", 400, "LambdaInvalidResponse")]:
            p.how = how
            r = get()
            assert r.status == status and code.encode() in r.data and b"hush" not in r.data, (how, r.status, r.data)
        p.how = "cut"
        try:
            r = get()
            raise AssertionError(f"what was cut off passed for whole: {len(r.data)}")
        except urllib3.exceptions.HTTPError:
            pass
        p.how = "upper"

        # ---- no way to the file itself ----
        small = lambda r: r.data[:4].lower() != b"hush" and r.status >= 400
        assert small(get(name="none")) and get(name="none").status == 404
        assert get("none").status == 404
        n = len(p.asked)
        assert get(method="HEAD", what="head_object").status == 501
        assert small(get(PartNumber=1)) and small(get(what="list_objects_v2", key=None)) and small(get(what="put_object", method="PUT"))
        for other in ["lambdaarn", "LambdaArn"]:
            u = link(s.s3, arn=arn())
            assert web.request("GET", u.replace("lambdaArn", other)).status == 403
            assert web.request("GET", u.replace("&lambdaArn=", "&x=").replace("?lambdaArn=", "?x=")).status == 403
        s.s3.put_bucket_policy(Bucket="box", Policy=json.dumps({"Version": "2012-10-17", "Statement": [{"Effect": "Allow", "Principal": "*", "Action": "s3:GetObject", "Resource": "arn:aws:s3:::box/*"}]}))
        at = f"http://127.0.0.1:{s.s3_port}/box/a"
        assert web.request("GET", at).status == 200 and web.request("GET", f"{at}?lambdaArn={arn()}").status == 403 and web.request("GET", f"{at}?lambdaarn").status == 403
        s.s3.create_bucket(Bucket="other")
        assert small(get(s3=s.client(*s.new_key([{"bucket": "other", "level": "manage"}]))))
        for access in [{"bucket": "box", "folder": "strange/", "level": "read"}, {"bucket": "box", "can": ["upload"]}]:
            assert get(s3=s.client(*s.new_key([access]))).status == 403
        assert len(p.asked) == n, "the program was asked although nobody may"
        reader = s.client(*s.new_key([{"bucket": "box", "level": "read"}]))
        assert get(s3=reader).data == TEXT.upper()
        print("nobody gets the unchanged file, or has a program asked in vain")

        # ---- versions ----
        s.s3.put_bucket_versioning(Bucket="box", VersioningConfiguration={"Status": "Enabled"})
        v = [s.s3.put_object(Bucket="box", Key="v", Body=b)["VersionId"] for b in (b"one", b"two")]
        assert get("v").data == b"TWO" and get("v", VersionId=v[0]).data == b"ONE"

        # ---- many at a time: they need places for their links, too ----
        def again(_):
            for i in range(200):
                r = get("v")
                if r.status == 200:
                    return i, r.data
                assert r.status == 503, r.data
                time.sleep(0.05)
            raise AssertionError("no answer for 10 seconds")
        with ThreadPoolExecutor(90) as pool:
            all = list(pool.map(again, range(600)))
        assert {d for _, d in all} == {b"TWO"}
        print(f"90 readers at a time: 600 answers, of which {sum(i > 0 for i, _ in all)} after a word to come again")

        # ---- who sets them ----
        admin.command("createUser", "files", pwd="x", roles=["readWriteAnyDatabase"])
        other = pymongo.MongoClient("127.0.0.1", s.port, username="files", password="x", directConnection=True).admin
        for what in ["create", "update", "renew", "delete", "test"]:
            refused(lambda: other.command("manageFileFunctions", what, name="up"), 13)
        refused(lambda: other.command("manageFileFunctions", "list"), 13)
        refused(lambda: other.client.kalkidb_files.functions.insert_one({"_id": "x"}), 13)
        for m in [{"name": "x"}, {"name": "x", "url": "http://10.0.0.1/"}, {"name": "x", "url": "http://169.254.169.254/latest"}, {"name": "a b", "url": p.url}, {"name": "x", "url": p.url, "token": "1"}, {"name": "x", "url": p.url, "server": "no"}]:
            refused(lambda: do("create", **m), 2)
        refused(lambda: do("create", name="up", url=p.url), 11000)
        refused(lambda: do("delete", name="none"), 4)
        l = do("list")["functions"]
        assert l == [{"name": "up", "arn": arn(), "url": p.url, "on": True}], l
        assert p.secret not in str(list(s.db.kalkidb_files.functions.find()))

        p.secret = do("renew", name="up")["secret"]
        assert get().status == 200
        do("update", name="up", server=f"http://localhost:{s.s3_port}/")
        assert get().data == TEXT.upper() and f"http://localhost:{s.s3_port}/box/a?" in p.asked[-1]["getObjectContext"]["inputS3Url"]
        do("update", name="up", on=False)
        assert get().status == 404
        do("update", name="up", on=True)
        do("create", name="away", url=f"http://127.0.0.1:{free_port()}/")
        assert get(name="away").status == 503 and not do("test", name="away")["reached"]
        s.stop()
        s.start()
        assert get().data == TEXT.upper(), "after a restart"
        do("delete", name="up")
        assert get().status == 404 and [f["name"] for f in do("list")["functions"]] == ["away"]
        print("only an administrator sets them, and they are there after a restart")
    with Server() as s:
        refused(lambda: s.db.admin.command("manageFileFunctions", "create", name="x", url="http://127.0.0.1:9/"), 2)
    print("fine")

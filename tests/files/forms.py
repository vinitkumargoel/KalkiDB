"""Uploads by forms of web pages with a signed policy, and buckets in the name of the host. Uses Amazon's kit for JavaScript and Chromium
where they can be had. Run: python3 tests/files/forms.py"""
import base64, datetime, hashlib, http.client, http.server, json, os, random, shutil, socket, ssl, subprocess, tempfile, threading, time, urllib.parse, urllib.request
import boto3
from botocore.config import Config
from lab import code_of, kit, memory, refused, sign, until
from server import Server, free_port

DOMAIN = "s3.localhost"
BOUNDARY = "----FormOfATest7d1"


def body(fields, content, name="cat.jpg", boundary=BOUNDARY, after=b"", end=True, file="file"):
    """A form as a browser sends it. `fields`: pairs or a dictionary."""
    o = b"".join(f'--{boundary}\r\nContent-Disposition: form-data; name="{k}"\r\n\r\n{v}\r\n'.encode() for k, v in (fields.items() if isinstance(fields, dict) else fields))
    if content is not None:
        o += f'--{boundary}\r\nContent-Disposition: form-data; name="{file}"; filename="{name}"\r\nContent-Type: image/jpeg\r\n\r\n'.encode() + content + b"\r\n"
    return o + after + (f"--{boundary}--\r\n".encode() if end else b"")


class Forms:
    def __init__(self, s):
        self.s, self.s3 = s, s.s3

    def post(self, all, kind=f"multipart/form-data; boundary={BOUNDARY}", path="/box", headers=None, step=None):
        """Status, headers and body. `step`: sent in bits of so many bytes."""
        c = http.client.HTTPConnection("127.0.0.1", self.s.s3_port, timeout=30)
        try:
            c.putrequest("POST", path, skip_host="Host" in (headers or {}))
            for k, v in {"Content-Type": kind, "Content-Length": str(len(all)), **(headers or {})}.items():
                c.putheader(k, v)
            c.endheaders()
            if step:
                c.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            for i in range(0, len(all), step or len(all) or 1):
                c.send(all[i : i + (step or len(all))])
            r = c.getresponse()
            return r.status, r.headers, r.read().decode()
        finally:
            c.close()

    def made(self, key="a", fields=None, conditions=(), client=None, **more):
        """The fields of a form that boto3 has signed."""
        return (client or self.s3).generate_presigned_post("box", key, Fields=dict(fields or {}), Conditions=[*[{k: v} for k, v in (fields or {}).items()], *conditions], **more)["fields"]

    def signed(self, policy, key="a"):
        """The same with any policy."""
        now = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
        import hmac
        k = ("AWS4" + self.s.secret).encode()
        for p in (now[:8], "us-east-1", "s3", "aws4_request"):
            k = hmac.new(k, p.encode(), "sha256").digest()
        text = base64.b64encode(policy.encode()).decode()
        return {"key": key, "x-amz-algorithm": "AWS4-HMAC-SHA256", "x-amz-credential": f"{self.s.key}/{now[:8]}/us-east-1/s3/aws4_request", "x-amz-date": now, "policy": text,
                "x-amz-signature": hmac.new(k, text.encode(), "sha256").hexdigest()}

    def no(self, want, *a, **more):
        status, _, text = self.post(*a, **more)
        assert f"<Code>{want}</Code>" in text and status >= 400, (want, status, text)
        return text

    def content(self, key="a"):
        return self.s3.get_object(Bucket="box", Key=key)["Body"].read()

    def nothing(self):
        """No file, and no content that belongs to none."""
        assert "Contents" not in self.s3.list_objects_v2(Bucket="box")
        until(lambda: self.s.db.admin.command("serverStatus")["files"]["blobs"] == self.live, 5, "the content of refused forms goes")


def right(f):
    near = b"\r\n--" + BOUNDARY[:-1].encode()   # nearly the boundary
    for content in [b"", b"x", near * 3 + b"\r", os.urandom(200_000) + near, b"\r\n" * 70_000, b"-" * 65_536]:
        for step in (None, 7001) if len(content) > 1000 else (None, 1, 13):
            status, h, text = f.post(body(f.made(), content), step=step)
            assert status == 204 and text == "" and h["ETag"] == f'"{hashlib.md5(content).hexdigest()}"' and f.content() == content, (status, text)
    assert h["Location"] == f"http://127.0.0.1:{f.s.s3_port}/box/a"
    # what the fields say of the file
    more = {"Content-Type": "text/x-a", "Cache-Control": "no-store", "Content-Disposition": "attachment", "x-amz-meta-by": "ü me", "acl": "private", "x-amz-storage-class": "STANDARD"}
    assert f.post(body(f.made(fields=more), b"1"))[0] == 204
    a = f.s3.get_object(Bucket="box", Key="a")
    assert (a["ContentType"], a["CacheControl"], a["ContentDisposition"]) == ("text/x-a", "no-store", "attachment") and "by" in a["Metadata"], a
    # (without one it is that of S3, and not what the part of the file says, which nobody has signed)
    assert f.post(body(f.made(), b"1"))[0] == 204 and f.s3.head_object(Bucket="box", Key="a")["ContentType"] == "binary/octet-stream"
    # the name of the file
    for name, key in [("cat.jpg", "u/cat.jpg"), ("C:\\my\\ü %22a%22.png", 'u/ü "a".png'), ("../../x", "u/x"), ("", "u/")]:
        assert f.post(body(f.made("u/${filename}"), b"n", name))[0] == 204 and f.content(key) == b"n"
    # the answer
    for wanted, status in [("200", 200), ("201", 201), ("204", 204), ("404", 204)]:
        got, h, text = f.post(body(f.made("a b&ü", {"success_action_status": wanted}), b"x"))
        assert got == status and ("<PostResponse>" in text) == (status == 201)
        if text:
            assert "<Bucket>box</Bucket><Key>a b&amp;ü</Key><ETag>&quot;9dd4e461268c8034f5c8564e155c67a6&quot;</ETag>" in text and "/box/a%20b%26%C3%BC</Location>" in text, text
    got, h, _ = f.post(body(f.made("a b", {"success_action_redirect": "https://a.com/done?x=1", "success_action_status": "201"}), b"x"))
    assert got == 303 and h["Location"] == "https://a.com/done?x=1&bucket=box&key=a%20b&etag=%229dd4e461268c8034f5c8564e155c67a6%22", h["Location"]
    assert f.post(body(f.made(fields={"success_action_redirect": "nowhere", "success_action_status": "201"}), b"x"))[0] == 201
    # checksums
    sha = lambda b: base64.b64encode(hashlib.sha256(b).digest()).decode()
    assert f.post(body(f.made(fields={"x-amz-checksum-sha256": sha(b"good")}), b"good"))[0] == 204
    assert f.s3.head_object(Bucket="box", Key="a", ChecksumMode="ENABLED")["ChecksumSHA256"] == sha(b"good")
    f.no("BadDigest", body(f.made(fields={"x-amz-checksum-sha256": sha(b"good")}), b"bad!"))
    assert f.content() == b"good"
    # what comes after the file means nothing, as the button in Amazon's examples; and names in capitals are the same ones
    button = f'--{BOUNDARY}\r\nContent-Disposition: form-data; name="submit"\r\n\r\nSend\r\n'.encode()
    assert f.post(body({k.upper(): v for k, v in f.made().items()}, b"button", after=button))[0] == 204 and f.content() == b"button"
    assert f.post(body(f.made(), b"quoted", boundary="a b=c"), kind='multipart/form-data; charset=utf-8; boundary="a b=c"')[0] == 204 and f.content() == b"quoted"
    assert f.post(b"a word before\r\n" + body(f.made(), b"around") + b"and after", headers={"Expect": "100-continue"})[0] == 204 and f.content() == b"around"
    # the connection stays, and the next request on it is read right
    c = http.client.HTTPConnection("127.0.0.1", f.s.s3_port, timeout=30)
    for i in range(20):
        c.request("POST", "/box/", body(f.made(f"k{i % 2}"), b"%d" % i), {"Content-Type": f"multipart/form-data; boundary={BOUNDARY}"})
        r = c.getresponse()
        assert r.status == 204 and r.headers["Connection"] == "keep-alive", r.headers
        r.read()
    assert f.content("k1") == b"19"
    # a file only if there is none
    once = lambda: f.post(body(f.made("once", {"If-None-Match": "*"}), b"1"))[0]
    assert (once(), once()) == (204, 412)
    print("right forms ok")


def refusals(f):
    good = f.made()
    # who has signed it
    f.no("AccessDenied", body({"key": "a"}, b"x"))
    f.no("InvalidAccessKeyId", body({**good, "x-amz-credential": good["x-amz-credential"].replace(f.s.key, "KALKINOBODY")}, b"x"))
    f.no("SignatureDoesNotMatch", body({**good, "x-amz-signature": "0" * 64}, b"x"))
    f.no("SignatureDoesNotMatch", body({**good, "policy": f.made("b")["policy"]}, b"x"))
    f.no("InvalidRequest", body({**good, "x-amz-algorithm": "AWS4-ECDSA-P256-SHA256"}, b"x"))
    old = f.s.client(signature_version="s3").generate_presigned_post("box", "a")["fields"]
    assert "s3v4" in f.no("InvalidRequest", body(old, b"x"))
    for name in ("x-amz-credential", "x-amz-date", "x-amz-signature", "key"):
        f.no("InvalidArgument", body({k: v for k, v in good.items() if k != name}, b"x"))
    reader = f.s.client(*f.s.new_key([{"bucket": "box", "level": "read"}]))
    other = f.s.client(*f.s.new_key([{"bucket": "other", "level": "manage"}]))
    for c in (reader, other):
        f.no("AccessDenied", body(f.made(client=c), b"x"))
    ended = f.s.new_key()
    c = f.s.client(*ended)
    f.s.db.admin.command("manageS3Keys", "update", id=ended[0], stopped=True)
    f.no("InvalidAccessKeyId" if "InvalidAccessKeyId" == code_of(c.list_buckets) else code_of(c.list_buckets), body(f.made(client=c), b"x"))
    # another bucket than the one that was signed, though the key may write there
    f.s3.create_bucket(Bucket="other")
    f.no("AccessDenied", body(good, b"x"), path="/other")
    f.no("NoSuchBucket", body(f.s3.generate_presigned_post("nobucket", "a")["fields"], b"x"), path="/nobucket")
    # the policy
    f.no("AccessDenied", body({**good, "key": "b"}, b"x"))
    f.no("AccessDenied", body(f.made("u/${filename}") | {"key": "v/${filename}"}, b"x"))
    assert "Extra input fields: content-type" in f.no("AccessDenied", body({**good, "Content-Type": "text/html"}, b"x"))
    f.no("AccessDenied", body(f.made(conditions=[["starts-with", "$Content-Type", "image/"]]) | {"Content-Type": "text/html"}, b"x"))
    assert "Policy expired" in f.no("AccessDenied", body(f.made(ExpiresIn=-1), b"x"))
    until_2099 = '{"expiration": "2099-01-01T00:00:00Z", "conditions": [%s]}'
    f.no("AccessDenied", body(f.signed(until_2099 % '{"key": "a"}'), b"x"))   # it names no bucket
    for bad in ["", "[]", "{", until_2099 % "1", '{"expiration": "2099-01-01T00:00:00Z"}', '{"conditions": []}', "[" * 5000]:
        f.no("InvalidPolicyDocument", body(f.signed(bad), b"x"))
    # how long the file is
    ranged = lambda: f.made(conditions=[["content-length-range", 10, 100_000]])
    f.no("EntityTooSmall", body(ranged(), b"x" * 9))
    f.no("EntityTooLarge", body(ranged(), b"x" * 100_001))
    f.nothing()
    for n in (10, 100_000):
        assert f.post(body(ranged(), b"x" * n))[0] == 204
    f.s3.delete_object(Bucket="box", Key="a")
    # what we don't have
    for k, v in {"acl": "public-read", "x-amz-server-side-encryption": "aws:kms", "x-amz-bypass-governance-retention": "true", "x-amz-copy-source": "/box/a"}.items():
        f.no("NotImplemented", body(f.made(fields={k: v}), b"x"))
    f.no("KeyTooLongError", body(f.made("k" * 1025), b"x"))
    f.no("UserKeyMustBeSpecified", body(f.made("${filename}"), b"x", ""))
    f.nothing()
    print("refusals ok")


def broken(f):
    good = f.made()
    whole = body(good, b"x" * 1000)
    f.no("IncorrectNumberOfFilesInPostRequest", body(good, None))
    f.no("IncorrectNumberOfFilesInPostRequest", body(good, b"1", after=body({}, b"2", end=False)))
    f.no("IncorrectNumberOfFilesInPostRequest", body(good, b"1", after=body({}, b"2" * 5_000_000, end=False, file="more")))
    f.no("InvalidArgument", body([*good.items(), ("Key", "b")], b"1"))
    f.no("IncompleteBody", body(good, b"1", end=False))
    f.no("IncompleteBody", whole[:-4])
    f.no("IncompleteBody", whole.replace(b"--" + BOUNDARY.encode() + b"--", b"--another--"))
    f.no("MalformedPOSTRequest", whole.replace(BOUNDARY.encode() + b"--", BOUNDARY.encode() + b"9"))
    f.no("MaxPostPreDataLengthExceeded", body(f.made(fields={"x-amz-meta-a": "x" * 30_000}), b"1"))
    f.no("MaxPostPreDataLengthExceeded", body({**good, "x-ignore-a": "x" * 5_000_000}, b"1"))
    f.no("MaxPostPreDataLengthExceeded", body(good, b"1", after=body({"b": "x" * 30_000}, None, end=False)))
    f.no("MaxPostPreDataLengthExceeded", body([(f"x-ignore-{i}", "") for i in range(2000)], b"1"))
    f.no("InvalidArgument", body(f.made(fields={"x-amz-meta-a": "1\r\nx-amz-meta-b: 2"}), b"1"))
    f.no("MalformedPOSTRequest", whole, kind="multipart/form-data")
    f.no("MalformedPOSTRequest", whole, kind="multipart/form-data; boundary=" + "a" * 71)
    f.no("AccessDenied", whole, kind="application/x-www-form-urlencoded")
    f.no("IncompleteBody", b"")
    # in HTTP's own chunks, which S3 doesn't take either; and one who hangs up in the middle
    with socket.create_connection(("127.0.0.1", f.s.s3_port), 10) as c:
        c.sendall(f"POST /box HTTP/1.1\r\nHost: a\r\nContent-Type: multipart/form-data; boundary={BOUNDARY}\r\nTransfer-Encoding: chunked\r\n\r\n".encode())
        assert b" 411 " in c.recv(1000)
    for n in (50, len(whole) - 500, len(whole) - 1):
        with socket.create_connection(("127.0.0.1", f.s.s3_port), 10) as c:
            c.sendall(f"POST /box HTTP/1.1\r\nHost: a\r\nContent-Type: multipart/form-data; boundary={BOUNDARY}\r\nContent-Length: {len(whole)}\r\n\r\n".encode() + whole[:n])
    f.nothing()
    # anything changed, cut or doubled anywhere: an answer, and either the whole file or none
    rnd = random.Random(int(os.environ.get("SEED", "1")))
    for i in range(1500):
        b = bytearray(whole)
        for _ in range(rnd.randint(1, 3)):
            at = rnd.randrange(len(b))
            match rnd.randrange(4):
                case 0:
                    b[at] = rnd.randrange(256)
                case 1:
                    del b[at : at + rnd.randint(1, 40)]
                case 2:
                    b[at:at] = b[at : at + rnd.randint(1, 60)]
                case 3:
                    b[at:at] = rnd.choice([b"\r\n", b"\r", b"--", b'"', b"\xff", b"\0", b";", f"\r\n--{BOUNDARY}".encode(), f"\r\n--{BOUNDARY}--\r\n".encode()])
        status, _, text = f.post(bytes(b), step=rnd.choice([None, None, 700]))
        assert status == 204 or 400 <= status < 500 or status == 501, (i, status, text)
        assert f.s.process.poll() is None, i
    f.s3.delete_object(Bucket="box", Key="a")
    f.nothing()
    print("broken forms ok")


def large(f):
    """It never lies in memory, and one that is too long ends early."""
    mb = b"\r\n--" + os.urandom((1 << 20) - 4)
    n = 300

    def send(fields, sum=None):
        start, end = body(fields, b"").split(b"\r\n\r\n\r\n--")   # around the content of the file
        start, end = start + b"\r\n\r\n", b"\r\n--" + end
        c = http.client.HTTPConnection("127.0.0.1", f.s.s3_port, timeout=60)
        c.putrequest("POST", "/box")
        c.putheader("Content-Type", f"multipart/form-data; boundary={BOUNDARY}")
        c.putheader("Content-Length", str(len(start) + n * len(mb) + len(end)))
        c.endheaders()
        c.send(start)
        sent, most = 0, 0
        try:
            for _ in range(n):
                c.send(mb)
                sent += 1
                most = max(most, memory(f.s.process.pid)) if sent % 20 == 0 else most
            c.send(end)
        except OSError:
            pass
        try:
            return c.getresponse().status, sent, most
        except OSError:
            return 0, sent, most

    before, begun = memory(f.s.process.pid), time.monotonic()
    status, _, most = send(f.made("large"))
    speed = n / (time.monotonic() - begun)
    assert status == 204 and f.s3.head_object(Bucket="box", Key="large")["ContentLength"] == n << 20
    sum = hashlib.md5()
    for b in f.s3.get_object(Bucket="box", Key="large")["Body"].iter_chunks(1 << 20):
        sum.update(b)
    want = hashlib.md5()
    for _ in range(n):
        want.update(mb)
    assert sum.digest() == want.digest()
    assert most < before + 60, (before, most)
    f.s3.delete_object(Bucket="box", Key="large")
    status, sent, _ = send(f.made("large", conditions=[["content-length-range", 0, 1 << 20]]))
    assert status in (400, 0) and code_of(lambda: f.s3.head_object(Bucket="box", Key="large")) == "404", status
    f.nothing()
    print(f"large forms ok: {speed:.0f} MB/s, {most - before:.0f} MB more memory")


def hosts(f):
    """Buckets in the name of the host. Names below localhost mean this machine, but not to every system: so we say it."""
    s = f.s
    look = socket.getaddrinfo
    socket.getaddrinfo = lambda host, *a, **k: look("127.0.0.1" if str(host).endswith("localhost") else host, *a, **k)
    at = f"http://{DOMAIN}:{s.s3_port}"
    client = lambda style, url=at: boto3.client("s3", endpoint_url=url, aws_access_key_id=s.key, aws_secret_access_key=s.secret, region_name="us-east-1",
                                                config=Config(signature_version="s3v4", s3={"addressing_style": style}, retries={"total_max_attempts": 1}))
    c, path = client("virtual"), client("path")
    seen = []
    c.meta.events.register("before-send.s3", lambda request, **_: seen.append(request.url))
    c.create_bucket(Bucket="hosted")
    assert seen[-1].startswith(f"http://hosted.{DOMAIN}:"), seen
    for key in ["cat.jpg", "dir/a+b c%2Fd ü(1)*'!~&=?#;,@$.txt", "a//b/../c", "/lead", "hosted/x", "%"]:
        c.put_object(Bucket="hosted", Key=key, Body=key.encode())
        assert path.get_object(Bucket="hosted", Key=key)["Body"].read() == key.encode() == c.get_object(Bucket="hosted", Key=key)["Body"].read()
        for one in (c, path):
            assert urllib.request.urlopen(one.generate_presigned_url("get_object", Params={"Bucket": "hosted", "Key": key})).read() == key.encode()
    assert c.list_objects_v2(Bucket="hosted")["KeyCount"] == 6 and "hosted" in [b["Name"] for b in c.list_buckets()["Buckets"]]
    c.copy_object(Bucket="hosted", Key="copy", CopySource={"Bucket": "hosted", "Key": "cat.jpg"})
    up = c.create_multipart_upload(Bucket="hosted", Key="parts")["UploadId"]
    e = c.upload_part(Bucket="hosted", Key="parts", UploadId=up, PartNumber=1, Body=b"1")["ETag"]
    done = c.complete_multipart_upload(Bucket="hosted", Key="parts", UploadId=up, MultipartUpload={"Parts": [{"PartNumber": 1, "ETag": e}]})
    assert done["Location"] == f"http://hosted.{DOMAIN}:{s.s3_port}/parts", done["Location"]
    c.delete_objects(Bucket="hosted", Delete={"Objects": [{"Key": "copy"}, {"Key": "parts"}]})
    refused(lambda: c.get_object(Bucket="nobucket", Key="a"), "NoSuchBucket")
    # a key for one bucket gets into no other by another host, and a signature for one host holds at no other
    one = s.new_key([{"bucket": "hosted", "level": "read"}])
    for host, path_, want in [(f"hosted.{DOMAIN}", "/cat.jpg", 200), (f"HOSTED.{DOMAIN}", "/cat.jpg", 200), (f"box.{DOMAIN}", "/hosted/cat.jpg", 403), (f"hosted.{DOMAIN}", "/box/a", 404),
                              ("hosted.files.example.com", "/cat.jpg", 200), ("hosted.example.com", "/cat.jpg", 200), ("files.example.com", "/hosted/cat.jpg", 200)]:
        h, place = sign(one, "GET", host, path_)
        for as_host, status in [(host, want), (f"other.{DOMAIN}", 403)]:
            r = http.client.HTTPConnection("127.0.0.1", s.s3_port, timeout=10)
            r.request("GET", place, headers={**h, "host": as_host})
            assert r.getresponse().status == status, (host, as_host, path_)
    # rules for pages of other addresses, and a form, sent to the bucket's own name
    c.put_bucket_cors(Bucket="hosted", CORSConfiguration={"CORSRules": [{"AllowedOrigins": ["http://a.com"], "AllowedMethods": ["POST"], "AllowedHeaders": ["*"]}]})
    r = http.client.HTTPConnection("127.0.0.1", s.s3_port, timeout=10)
    r.request("OPTIONS", "/", headers={"Host": f"hosted.{DOMAIN}", "Origin": "http://a.com", "Access-Control-Request-Method": "POST"})
    assert r.getresponse().status == 200
    p = c.generate_presigned_post("hosted", "form")
    assert p["url"].startswith(f"http://hosted.{DOMAIN}:"), p["url"]
    for host, to in [(f"hosted.{DOMAIN}", "/"), ("127.0.0.1", "/hosted")]:
        status, h, _ = f.post(body(p["fields"], b"by form"), path=to, headers={"Host": host, "Origin": "http://a.com"})
        assert status == 204 and h["Access-Control-Allow-Origin"] == "http://a.com" and h["Location"] == f"http://{host}{to.rstrip('/')}/form", (status, h)
    f.no("AccessDenied", body(p["fields"], b"x"), path="/", headers={"Host": f"box.{DOMAIN}"})
    socket.getaddrinfo = look
    print("hosts ok")


def options():
    from server import EXE
    for given, word in [(["--s3Domain", "a.com"], "--s3Domain goes with --s3"), (["--auth", "--s3", "0", "--s3Domain", "*.a.com"], "without *.")]:
        with tempfile.TemporaryDirectory() as d:
            r = subprocess.run([EXE, "--dbpath", d, "--port", str(free_port()), "--dashboard", "off", *given], capture_output=True, text=True, timeout=20)
            assert r.returncode != 0 and word in r.stderr + r.stdout, r


def encrypted():
    """The same over TLS, where the bytes come in another way."""
    if not shutil.which("openssl"):
        return print("no openssl: not tested")
    with tempfile.TemporaryDirectory() as d:
        key, crt, pem = (os.path.join(d, n) for n in ("key", "crt", "pem"))
        subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", key, "-out", crt, "-days", "2", "-subj", "/CN=localhost", "-addext", f"subjectAltName=IP:127.0.0.1,DNS:*.{DOMAIN}"], check=True, stderr=subprocess.DEVNULL)
        with open(pem, "wb") as o:
            o.write(open(crt, "rb").read() + open(key, "rb").read())
        with Server("--tlsMode", "allowTLS", "--tlsCertificateKeyFile", pem, "--tlsCAFile", crt, "--tlsAllowConnectionsWithoutCertificates", "--s3Domain", DOMAIN) as s:
            s.s3.create_bucket(Bucket="box")
            trust = ssl.create_default_context(cafile=crt)
            for n in (0, 10, 16_384, 3_000_000):
                all, content = Forms(s).made(), os.urandom(n)
                raw = socket.create_connection(("127.0.0.1", s.s3_port), 10)
                with trust.wrap_socket(raw, server_hostname=f"box.{DOMAIN}") as c:   # (the name has to fit the certificate)
                    b = body(all, content)
                    c.sendall(f"POST / HTTP/1.1\r\nHost: box.{DOMAIN}\r\nConnection: close\r\nContent-Type: multipart/form-data; boundary={BOUNDARY}\r\nContent-Length: {len(b)}\r\n\r\n".encode() + b)
                    answer = c.recv(4000).decode()
                assert answer.startswith("HTTP/1.1 204") and f"Location: https://box.{DOMAIN}/a" in answer, answer
                assert s.s3.get_object(Bucket="box", Key="a")["Body"].read() == content
    print("TLS ok")


def javascript(f):
    here = kit()
    if not here or not os.path.exists(f"{here}/node_modules/@aws-sdk/s3-presigned-post"):
        return print("no kit for JavaScript: not tested")
    script = """const {S3Client, PutObjectCommand, GetObjectCommand} = require("@aws-sdk/client-s3"), {createPresignedPost} = require("@aws-sdk/s3-presigned-post");
        const dns = require("dns"), look = dns.lookup;   // names below localhost, as above
        dns.lookup = (host, ...a) => look(host.endsWith("localhost") ? "127.0.0.1" : host, ...a);
        (async () => {
            for (const [endpoint, forcePathStyle] of [[process.argv[1], true], [process.argv[2], false]]) {
                const c = new S3Client({endpoint, forcePathStyle, region: "us-east-1"});
                const {url, fields} = await createPresignedPost(c, {Bucket: "box", Key: "js/${filename}", Fields: {success_action_status: "201", "Content-Type": "text/plain"}, Conditions: [["content-length-range", 1, 1000]], Expires: 60});
                const send = async n => { const d = new FormData(); Object.entries(fields).forEach(f => d.append(...f)); d.append("file", new Blob(["x".repeat(n)]), "ü 1.txt");
                    const r = await fetch(url, {method: "POST", body: d}); return [r.status, await r.text()]; };
                console.log(JSON.stringify([url, await send(1000), await send(1001)]));
            }
        })().catch(e => { console.error(e); process.exit(1) })"""
    env = {**os.environ, "AWS_ACCESS_KEY_ID": f.s.key, "AWS_SECRET_ACCESS_KEY": f.s.secret, "NODE_PATH": f"{here}/node_modules", "no_proxy": "*"}
    r = subprocess.run(["node", "-e", script, f"http://127.0.0.1:{f.s.s3_port}", f"http://{DOMAIN}:{f.s.s3_port}"], env=env, capture_output=True, text=True, timeout=60)
    assert r.returncode == 0, r.stderr
    first, second = map(json.loads, r.stdout.splitlines())
    for url, good, much in (first, second):
        assert good[0] == 201 and "<Key>js/ü 1.txt</Key>" in good[1] and much[0] == 400 and "EntityTooLarge" in much[1], (url, good, much)
    assert second[0].startswith(f"http://box.{DOMAIN}:"), second
    assert f.content("js/ü 1.txt") == b"x" * 1000
    print("JavaScript ok")


def browser(f):
    """A real form in Chromium, to the name of the bucket, that leads back to the page; and a script that sends one."""
    pages = {}

    class Page(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.end_headers()
            self.wfile.write(pages.get(self.path.split("?")[0], "<!doctype html><title>done</title>").encode())

        def log_message(self, *_):
            pass

    port = free_port()
    threading.Thread(target=http.server.HTTPServer(("127.0.0.1", port), Page).serve_forever, daemon=True).start()
    here = f"http://127.0.0.1:{port}"
    p = f.made("page/${filename}", {"success_action_redirect": f"{here}/done", "Content-Type": "image/png"}, [["content-length-range", 0, 1_000_000]])
    hidden = "".join(f"<input type=hidden name='{k}' value='{v}'>" for k, v in p.items())
    pages["/form"] = f"<!doctype html><meta charset=utf-8><form method=post enctype=multipart/form-data action='http://box.{DOMAIN}:{f.s.s3_port}/'>{hidden}<input type=file name=file><input type=submit name=submit value=Send></form>"
    f.s3.put_bucket_cors(Bucket="box", CORSConfiguration={"CORSRules": [{"AllowedOrigins": [here], "AllowedMethods": ["POST"], "AllowedHeaders": ["*"], "ExposeHeaders": ["ETag"]}]})
    script = """let chromium;
        try { ({ chromium } = require('playwright')); } catch { console.log('none'); process.exit(0); }
        (async () => {
            const [page, file, to, fields] = process.argv.slice(1);
            const b = await chromium.launch(), p = await b.newPage();
            await p.goto(page);
            await p.setInputFiles('input[type=file]', file);
            await Promise.all([p.waitForURL('**/done*'), p.click('input[type=submit]')]);
            const by = await p.evaluate(async ([to, fields]) => {
                const send = async n => { const d = new FormData(); Object.entries(JSON.parse(fields)).forEach(f => d.append(...f)); d.append('file', new File(['y'.repeat(n)], 'script "1".txt'));
                    try { const r = await fetch(to, {method: 'POST', body: d}); return [r.status, r.headers.get('etag'), await r.text()]; } catch (e) { return String(e); } };
                return [await send(5), await send(1001)];
            }, [to, fields]);
            console.log(JSON.stringify([p.url(), by]));
            await b.close();
        })().catch(e => { console.error(e); process.exit(1) })"""
    d = tempfile.mkdtemp()
    try:
        content = os.urandom(700_000)
        with open(f"{d}/ü 1.png", "wb") as o:
            o.write(content)
        fields = f.made("page/${filename}", conditions=[["content-length-range", 0, 1000]])
        r = subprocess.run(["node", "-e", script, f"{here}/form", f"{d}/ü 1.png", f"http://127.0.0.1:{f.s.s3_port}/box", json.dumps(fields)], capture_output=True, text=True, timeout=90)
        assert r.returncode == 0, r.stderr
        if r.stdout.strip() == "none":
            return print("no playwright: not tested")
        url, (small, much) = json.loads(r.stdout)
        q = dict(urllib.parse.parse_qsl(url.split("?")[1]))
        assert q == {"bucket": "box", "key": "page/ü 1.png", "etag": f'"{hashlib.md5(content).hexdigest()}"'}, url
        a = f.s3.get_object(Bucket="box", Key="page/ü 1.png")
        assert a["Body"].read() == content and a["ContentType"] == "image/png"
        assert small[:2] == [204, f'"{hashlib.md5(b"yyyyy").hexdigest()}"'] and f.content('page/script "1".txt') == b"yyyyy", small
        assert much[0] == 400 and "EntityTooLarge" in much[2], much
    finally:
        shutil.rmtree(d)
    print("Chromium ok")


with Server("--s3Domain", f"example.com,files.example.com,{DOMAIN}") as s:
    f = Forms(s)
    s.s3.create_bucket(Bucket="box")
    f.live = s.db.admin.command("serverStatus")["files"]["blobs"]
    refusals(f)
    broken(f)
    large(f)
    right(f)
    hosts(f)
    javascript(f)
    browser(f)
encrypted()
options()
print("ok")

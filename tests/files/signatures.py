"""Signatures and checksums in all the forms in which programs send them, and bodies that are not what they say. Uses the commands aws and
s3cmd and Amazon's kit for JavaScript where they can be had. Run: python3 tests/files/signatures.py"""
import base64, datetime, hashlib, hmac, os, random, shutil, socket, subprocess, tempfile, time, urllib.error, urllib.request, zlib
from botocore.exceptions import ClientError
from lab import kit
from server import Server

EMPTY = hashlib.sha256(b"").hexdigest()


def mac(key, text):
    return hmac.new(key, text.encode(), "sha256")


def crc32(b):
    return base64.b64encode(zlib.crc32(b).to_bytes(4, "big")).decode()


class Raw:
    """Requests put together by hand, so that anything about them can be wrong."""

    def __init__(self, s):
        self.port, self.id, self.secret = s.s3_port, s.key, s.secret

    def head(self, path, payload, headers, method="PUT"):
        self.time = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
        self.scope = f"{self.time[:8]}/us-east-1/s3/aws4_request"
        h = {"host": f"127.0.0.1:{self.port}", "x-amz-date": self.time, "x-amz-content-sha256": payload, **headers}
        names = ";".join(sorted(h))
        text = f"{method}\n{path}\n\n" + "".join(f"{k}:{h[k]}\n" for k in sorted(h)) + f"\n{names}\n{payload}"
        self.key = f"AWS4{self.secret}".encode()
        for part in self.scope.split("/"):
            self.key = mac(self.key, part).digest()
        self.last = mac(self.key, f"AWS4-HMAC-SHA256\n{self.time}\n{self.scope}\n{hashlib.sha256(text.encode()).hexdigest()}").hexdigest()
        h["authorization"] = f"AWS4-HMAC-SHA256 Credential={self.id}/{self.scope}, SignedHeaders={names}, Signature={self.last}"
        return h

    def sign(self, kind, rest):
        self.last = mac(self.key, f"AWS4-HMAC-SHA256-{kind}\n{self.time}\n{self.scope}\n{self.last}\n{rest}").hexdigest()
        return self.last

    def pieces(self, content, size, signed, trailers):
        o = bytearray()
        for i in [*range(0, len(content), size), None]:
            p = b"" if i is None else content[i : i + size]
            s = ";chunk-signature=" + self.sign("PAYLOAD", f"{EMPTY}\n{hashlib.sha256(p).hexdigest()}") if signed else ""
            o += f"{len(p):x}{s}\r\n".encode() + p + (b"" if i is None else b"\r\n")
        o += "".join(f"{k}:{v}\r\n" for k, v in trailers.items()).encode()
        if signed and trailers:
            text = "".join(f"{k}:{v}\n" for k, v in trailers.items())
            o += f"x-amz-trailer-signature:{self.sign('TRAILER', hashlib.sha256(text.encode()).hexdigest())}\r\n".encode()
        return bytes(o) + b"\r\n"

    def send(self, path, headers, body, method="PUT", chunks=0):
        """Gives the status and the code of the refusal. `chunks`: in HTTP's own chunks of this size."""
        h = {**headers, "connection": "close"}
        if chunks:
            h["transfer-encoding"] = "chunked"
            body = b"".join(b"%x\r\n%s\r\n" % (len(p), p) for p in (body[i : i + chunks] for i in range(0, len(body), chunks))) + b"0\r\n\r\n"
        else:
            h["content-length"] = str(len(body))
        return self.bytes(f"{method} {path} HTTP/1.1\r\n".encode() + "".join(f"{k}: {v}\r\n" for k, v in h.items()).encode() + b"\r\n" + body)

    def bytes(self, all):
        with socket.create_connection(("127.0.0.1", self.port), 10) as s:
            answer = b""
            try:
                s.sendall(all)
                s.shutdown(socket.SHUT_WR)
                while b := s.recv(65536):
                    answer += b
            except OSError:
                pass  # it was refused before all of it had been sent
        code = answer.split(b"<Code>")[1].split(b"</Code>")[0].decode() if b"<Code>" in answer else ""
        return int(answer.split(b" ")[1]) if answer else 0, code

    def put(self, content, signed=True, trailer=True, size=65536, chunks=0, change=lambda b: b, **more):
        kind = {(False, True): "STREAMING-UNSIGNED-PAYLOAD-TRAILER", (True, False): "STREAMING-AWS4-HMAC-SHA256-PAYLOAD", (True, True): "STREAMING-AWS4-HMAC-SHA256-PAYLOAD-TRAILER"}[signed, trailer]
        h = {"content-encoding": "aws-chunked", "x-amz-decoded-content-length": str(len(content))}
        if trailer:
            h["x-amz-trailer"] = "x-amz-checksum-crc32"
        h.update({k.replace("_", "-"): v for k, v in more.items()})
        h = self.head("/box/raw", kind, {k: v for k, v in h.items() if v is not None})
        return self.send("/box/raw", h, change(self.pieces(content, size, signed, {"x-amz-checksum-crc32": crc32(content)} if trailer else {})), chunks=chunks)


def code(f):
    try:
        f()
    except ClientError as e:
        return e.response["Error"]["Code"]
    except urllib.error.HTTPError as e:
        return e.read().decode()
    return "ok"


def raw(s):
    r = Raw(s)
    get = lambda: s.s3.get_object(Bucket="box", Key="raw")
    for signed, trailer in [(False, True), (True, False), (True, True)]:
        for n, size, chunks in [(0, 1, 0), (1, 1, 1), (3000, 7, 0), (200_000, 65536, 0), (200_000, 65536, 10_000), (3_000_000, 1 << 20, 100_000)]:
            content = os.urandom(n)
            assert r.put(content, signed, trailer, size, chunks) == (200, ""), (signed, trailer, n)
            a = get()
            assert a["Body"].read() == content and "aws-chunked" not in a.get("ContentEncoding", "")
            card = s.db.kalkidb_files.objects.find_one({"b": "box", "k": "raw"})
            assert not trailer or crc32(content) in str(card["s"]), card
        kept, content = get()["Body"].read(), b"x" * 100_000
        bad = {
            "a changed byte": dict(change=lambda b: b[:50_000] + b"y" + b[50_001:]),
            "cut": dict(change=lambda b: b[:-300]),
            "more after the end": dict(change=lambda b: b + b"more"),
            "too short": dict(x_amz_decoded_content_length="100001"),
            "too long": dict(x_amz_decoded_content_length="99999"),
            "no length": dict(x_amz_decoded_content_length=None),
            "a length that is none": dict(x_amz_decoded_content_length="-1"),
        }
        if trailer:
            bad["a wrong checksum"] = dict(change=lambda b: b.replace(crc32(content).encode(), b"AAAAAA=="))
            bad["one that was not announced"] = dict(x_amz_trailer=None)
            bad["another than announced"] = dict(x_amz_trailer="x-amz-checksum-sha256")
        for why, how in bad.items():
            status, word = r.put(content, signed, trailer, **how)
            assert status in (400, 403, 411) or status == 0, (why, status, word)
        assert get()["Body"].read() == kept
    assert r.put(b"abc", False, change=lambda b: b.replace(crc32(b"abc").encode(), b"AAAAAA==")) == (400, "BadDigest")
    assert r.put(b"abc", True, change=lambda b: b.replace(b"abc", b"abd")) == (403, "SignatureDoesNotMatch")
    # a header that nobody signed
    h = r.head("/box/raw", "UNSIGNED-PAYLOAD", {})
    assert r.send("/box/raw", {**h, "x-amz-meta-by": "someone"}, b"x") == (403, "AccessDenied")
    # the content that was signed, and another one
    h = r.head("/box/raw", hashlib.sha256(b"x").hexdigest(), {})
    assert r.send("/box/raw", h, b"y") == (400, "XAmzContentSHA256Mismatch") and r.send("/box/raw", h, b"x") == (200, "")


def noise(s, seed=int(os.environ.get("SEED", "1"))):
    """Right requests with some bytes changed, cut or doubled: the server has to answer or hang up, and to live on."""
    r, rnd = Raw(s), random.Random(seed)
    for i in range(1500):
        all = []
        r.bytes = lambda b: all.append(b) or (0, "")
        r.put(os.urandom(300), i % 3 > 0, i % 3 < 2, size=100, chunks=i % 2 * 50)
        del r.bytes
        b = bytearray(all[0])
        for _ in range(rnd.randint(1, 4)):
            at = rnd.randrange(len(b))
            match rnd.randrange(4):
                case 0:
                    b[at] = rnd.randrange(256)
                case 1:
                    del b[at : at + rnd.randint(1, 40)]
                case 2:
                    b[at:at] = b[at : at + rnd.randint(1, 40)]
                case 3:
                    b[at:at] = rnd.choice([b"\r\n", b"%", b"0", b"\xff", b"ffffffffffffffff", b";", b":", b"\0"])
        status, _ = r.bytes(bytes(b))
        assert status in (0, 200) or 400 <= status < 500 or status == 501, (seed, i, status, bytes(b))
        assert s.process.poll() is None, (seed, i)


def boto(s):
    content = os.urandom(300_000)
    s3 = s.client()
    for key in ["plain", "dir/a+b c%2Fd ü(1)*'!~&=?#;,@$.txt", "a//b/../c", "%"]:
        s3.put_object(Bucket="box", Key=key, Body=content, Metadata={"note": "two   spaces, a comma"})
        a = s3.get_object(Bucket="box", Key=key)
        assert a["Body"].read() == content and a["Metadata"] == {"note": "two   spaces, a comma"}
        assert urllib.request.urlopen(s3.generate_presigned_url("get_object", Params={"Bucket": "box", "Key": key})).read() == content
    sums = {"CRC32": crc32(content), "SHA1": base64.b64encode(hashlib.sha1(content).digest()).decode(), "SHA256": base64.b64encode(hashlib.sha256(content).digest()).decode()}
    sums["SHA512"] = base64.b64encode(hashlib.sha512(content).digest()).decode()
    for name, value in sums.items():
        s3.put_object(Bucket="box", Key="sum", Body=content, ChecksumAlgorithm=name)
        assert s.db.kalkidb_files.objects.find_one({"b": "box", "k": "sum"})["s"] is not None
        s3.put_object(Bucket="box", Key="sum", Body=content, **{f"Checksum{name}": value})
        assert code(lambda: s3.put_object(Bucket="box", Key="sum", Body=content + b"x", **{f"Checksum{name}": value})) == "BadDigest"
        assert code(lambda: s3.put_object(Bucket="box", Key="sum", Body=content, **{f"Checksum{name}": "AAA="})) == "InvalidArgument"
    for name, value in {"CRC32C": "4waSgw==", "CRC64NVME": "rosUhgp5mIg="}.items():
        s3.put_object(Bucket="box", Key="sum", Body=b"123456789", **{f"Checksum{name}": value})
        assert code(lambda: s3.put_object(Bucket="box", Key="sum", Body=b"12345678", **{f"Checksum{name}": value})) == "BadDigest"
    md5 = lambda b: base64.b64encode(hashlib.md5(b).digest()).decode()
    s3.put_object(Bucket="box", Key="sum", Body=content, ContentMD5=md5(content))
    assert code(lambda: s3.put_object(Bucket="box", Key="sum", Body=content, ContentMD5=md5(b""))) == "BadDigest"
    assert code(lambda: s3.put_object(Bucket="box", Key="sum", Body=content, ContentMD5="x")) == "InvalidDigest"
    # links: to store something, with more signed headers, expired, and of version 2
    link = lambda what, seconds=60, client=s3, **p: client.generate_presigned_url(what, Params={"Bucket": "box", "Key": "link", **p}, ExpiresIn=seconds)
    put = lambda url, **h: urllib.request.urlopen(urllib.request.Request(url, b"by link", {k.replace("_", "-"): v for k, v in h.items()}, method="PUT"))
    put(link("put_object"))
    url = link("put_object", ContentType="text/x-a", Metadata={"by": "me"})
    put(url, Content_Type="text/x-a", x_amz_meta_by="me")
    assert s3.head_object(Bucket="box", Key="link")["Metadata"] == {"by": "me"}
    assert "SignatureDoesNotMatch" in code(lambda: put(url, Content_Type="text/x-b", x_amz_meta_by="me"))
    assert "AccessDenied" in code(lambda: put(link("put_object"), x_amz_meta_by="me"))
    # a space in a link may come as a plus sign, as aws4fetch writes it, and a plus sign as %2B
    s3.put_object(Bucket="box", Key="link", Body=b"by link")
    named = link("get_object", ResponseContentDisposition='attachment; filename="My a+b plan.pdf"').replace("%20", "+")
    assert "My+a%2Bb+plan" in named
    r = urllib.request.urlopen(named)
    assert (r.read(), r.headers["content-disposition"]) == (b"by link", 'attachment; filename="My a+b plan.pdf"')
    url = link("get_object", 1)
    time.sleep(2.1)
    assert "expired" in code(lambda: urllib.request.urlopen(url))
    old = s.client(signature_version="s3")
    assert "s3v4" in code(lambda: urllib.request.urlopen(link("get_object", client=old)))
    assert code(lambda: old.list_buckets()) == "InvalidRequest"
    assert code(lambda: s.client(signature_version="s3v4", secret="no").list_buckets()) == "SignatureDoesNotMatch"


def programs(s, url, more=()):
    """The programs with nothing set but the key and the address."""
    d = tempfile.mkdtemp()
    try:
        name, back = os.path.join(d, "a ü+b"), os.path.join(d, "back")
        with open(name, "wb") as f:
            f.write(os.urandom(5_000_000))
        env = {**os.environ, "AWS_ACCESS_KEY_ID": s.key, "AWS_SECRET_ACCESS_KEY": s.secret, "AWS_DEFAULT_REGION": "us-east-1", "HOME": d, "PYTHONWARNINGS": "ignore", "no_proxy": "127.0.0.1,localhost", "S3_URL": url, **dict(more)}

        def run(*a):
            subprocess.run(a, env=env, check=True, stdout=subprocess.DEVNULL, timeout=60)

        def same(what):
            assert open(name, "rb").read() == open(back, "rb").read(), what
            os.remove(back)
            print(what, "ok")

        if shutil.which("aws"):
            aws = ["aws", "--endpoint-url", url, "s3", "cp", "--quiet"]
            run(*aws, name, "s3://box/aws/a ü+b")
            run(*aws, "s3://box/aws/a ü+b", back)
            same("aws")
        if shutil.which("s3cmd"):
            host = url.split("//")[1]
            tls = [f"--ca-certs={env['AWS_CA_BUNDLE']}", "--ssl"] if url.startswith("https") else ["--no-ssl"]
            s3cmd = ["s3cmd", "-q", *tls, f"--host={host}", f"--host-bucket={host}", f"--access_key={s.key}", f"--secret_key={s.secret}"]
            run(*s3cmd, "put", name, "s3://box/s3cmd/a ü+b")
            run(*s3cmd, "get", "s3://box/s3cmd/a ü+b", back)
            same("s3cmd")
        if here := kit():
            env["NODE_PATH"] = f"{here}/node_modules"
            script = """const {S3Client, PutObjectCommand, GetObjectCommand} = require("@aws-sdk/client-s3"), fs = require("fs");
                const c = new S3Client({endpoint: process.env.S3_URL, region: "us-east-1", forcePathStyle: true}), to = {Bucket: "box", Key: "js/a ü+b"}, [from, back] = process.argv.slice(1);
                (async () => {
                    await c.send(new PutObjectCommand({...to, Body: fs.createReadStream(from), ContentLength: fs.statSync(from).size}));
                    fs.writeFileSync(back, await (await c.send(new GetObjectCommand(to))).Body.transformToByteArray());
                })().catch(e => { console.error(e); process.exit(1) })"""
            run("node", "-e", script, name, back)
            same("JavaScript")
    finally:
        shutil.rmtree(d)


def encrypted():
    """Over TLS the programs send other forms: the checksum follows the body, which has no signature."""
    d = tempfile.mkdtemp()
    try:
        pem, crt = os.path.join(d, "both.pem"), os.path.join(d, "crt.pem")
        subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", pem, "-out", crt, "-days", "2", "-subj", "/CN=localhost", "-addext", "subjectAltName=IP:127.0.0.1"], check=True, stderr=subprocess.DEVNULL)
        with open(pem, "a") as f:
            f.write(open(crt).read())
        with Server("--tlsMode", "allowTLS", "--tlsCertificateKeyFile", pem, "--tlsCAFile", crt, "--tlsAllowConnectionsWithoutCertificates") as s:
            import boto3

            url = f"https://127.0.0.1:{s.s3_port}"
            s3 = boto3.client("s3", endpoint_url=url, aws_access_key_id=s.key, aws_secret_access_key=s.secret, region_name="us-east-1", verify=crt)
            s3.create_bucket(Bucket="box")
            for n in [0, 1, 3_000_000]:
                content = os.urandom(n)
                s3.put_object(Bucket="box", Key="a", Body=content)
                assert s3.get_object(Bucket="box", Key="a")["Body"].read() == content
                assert crc32(content) in str(s.db.kalkidb_files.objects.find_one({"b": "box", "k": "a"})["s"])
            programs(s, url, {"AWS_CA_BUNDLE": crt, "NODE_EXTRA_CA_CERTS": crt})
    finally:
        shutil.rmtree(d)


if __name__ == "__main__":
    with Server() as s:
        s.s3.create_bucket(Bucket="box")
        raw(s)
        boto(s)
        programs(s, f"http://127.0.0.1:{s.s3_port}")
        noise(s)
        s.s3.head_object(Bucket="box", Key="raw")
    encrypted()
    print("ok")

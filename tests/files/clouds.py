"""Places for tiers.py and jobs.py to move files to, each run by the test itself: another KalkiDB, MinIO and Azurite if they are here, and a stand-in
for Google that checks what Google does: the letter of the service account, the pass, and the MD5 of what comes. None of them is the real service."""
import base64, collections, hashlib, http.server, json, os, re, shutil, socket, subprocess, tempfile, threading, time, urllib.parse
from server import Server, free_port

LOCAL = ("--fileEventsTo", "127.0.0.1")


def wait_for(port):
    for _ in range(300):
        try:
            return socket.create_connection(("127.0.0.1", port), 1).close()
        except OSError:
            time.sleep(0.1)
    raise SystemExit(f"nothing listens at {port}")


class Kalki:
    """Another KalkiDB."""
    kind = "s3"

    def __init__(self):
        self.s = Server()
        self.s.s3.create_bucket(Bucket="far")
        self.tier = dict(kind="s3", endpoint=f"http://127.0.0.1:{self.s.s3_port}", bucket="far", prefix="moved/here", id=self.s.key, secret=self.s.secret)
        self.calls = lambda: None

    def names(self):
        return {o["Key"]: o["Size"] for p in self.s.s3.get_paginator("list_objects_v2").paginate(Bucket="far") for o in p.get("Contents", [])}

    def off(self):
        self.s.stop()

    def on(self):
        self.s.start()

    def end(self):
        self.s.stop()
        shutil.rmtree(self.s.dir)


class Program:
    """A program that is started, with its data in a directory of its own."""

    def __init__(self, port, args, env=None):
        self.port, self.args, self.env, self.dir = port, args, {**os.environ, **(env or {})}, tempfile.mkdtemp(prefix="kalkidb-cloud-")
        self.args = [a.replace("DIR", self.dir) for a in args]
        self.on()

    def on(self):
        self.p = subprocess.Popen(self.args, env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, cwd=self.dir)
        wait_for(self.port)

    def off(self):
        self.p.terminate()
        self.p.wait(30)

    def end(self):
        self.off()
        shutil.rmtree(self.dir)


class Minio(Program):
    kind = "s3"
    exe = os.environ.get("MINIO") or shutil.which("minio")

    def __init__(self):
        import boto3
        port = free_port()
        super().__init__(port, [self.exe, "server", "DIR", "--address", f"127.0.0.1:{port}", "--console-address", f"127.0.0.1:{free_port()}"], {"MINIO_ROOT_USER": "minioadmin", "MINIO_ROOT_PASSWORD": "minioadmin", "CI": "1"})
        self.c = boto3.client("s3", endpoint_url=f"http://127.0.0.1:{port}", aws_access_key_id="minioadmin", aws_secret_access_key="minioadmin", region_name="us-east-1")
        for _ in range(100):
            try:
                self.c.create_bucket(Bucket="far")
                break
            except Exception:
                time.sleep(0.1)
        self.tier = dict(kind="s3", endpoint=f"http://127.0.0.1:{port}", bucket="far", id="minioadmin", secret="minioadmin")

    def names(self):
        return {o["Key"]: o["Size"] for p in self.c.get_paginator("list_objects_v2").paginate(Bucket="far") for o in p.get("Contents", [])}


class Azurite(Program):
    kind = "azure"
    exe = os.environ.get("AZURITE") or shutil.which("azurite-blob")
    key = "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw=="

    def __init__(self):
        port = free_port()
        super().__init__(port, [self.exe, "--blobHost", "127.0.0.1", "--blobPort", str(port), "--location", "DIR", "--silent", "--disableTelemetry"])
        self.tier = dict(kind="azure", endpoint=f"http://127.0.0.1:{port}/devstoreaccount1", bucket="far", id="devstoreaccount1", secret=self.key)
        self.ask("PUT", "?restype=container")

    def ask(self, method, query):
        """A signed request of this test's own, so that it doesn't rest on what is tested."""
        import hmac, http.client
        from email.utils import formatdate
        at = formatdate(usegmt=True)
        q = "".join(f"\n{k}:{v}" for k, v in sorted(urllib.parse.parse_qsl(query[1:])))
        text = f"{method}{chr(10) * 12}x-ms-date:{at}\nx-ms-version:2023-11-03\n/devstoreaccount1/devstoreaccount1/far{q}"
        sign = base64.b64encode(hmac.digest(base64.b64decode(self.key), text.encode(), "sha256")).decode()
        c = http.client.HTTPConnection("127.0.0.1", self.port)
        c.request(method, f"/devstoreaccount1/far{query}", headers={"x-ms-date": at, "x-ms-version": "2023-11-03", "Authorization": f"SharedKey devstoreaccount1:{sign}", "Content-Length": "0"})
        r = c.getresponse()
        text = r.read().decode()
        assert r.status < 300, (r.status, text)
        return text

    def names(self):
        text = self.ask("GET", "?restype=container&comp=list")
        return {n: int(s) for n, s in re.findall(r"<Blob><Name>(.*?)</Name>.*?<Content-Length>(\d+)</Content-Length>", text)}


class Google:
    """What of Google's service is needed here."""
    kind = "google"

    def __init__(self):
        from cryptography.hazmat.primitives import hashes, serialization
        from cryptography.hazmat.primitives.asymmetric import padding, rsa
        key = rsa.generate_private_key(65537, 2048)
        pem = key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()).decode()
        self.port, self.all, self.uploads, self.passes, self.classes = free_port(), {}, {}, set(), collections.Counter()
        me, at = self, f"http://127.0.0.1:{self.port}"
        unb64 = lambda s: base64.urlsafe_b64decode(s + "=" * (-len(s) % 4))

        class Door(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"
            log_message = lambda *_: None

            def say(self, code, body=b"", **headers):
                self.send_response(code)
                [self.send_header(k.replace("_", "-"), v) for k, v in headers.items()]
                if "Content_Length" not in headers:
                    self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                if self.command != "HEAD":
                    self.wfile.write(body)

            def no(self, code, word):
                self.say(code, f"<?xml version='1.0'?><Error><Code>{word}</Code><Message>{word} it is.</Message></Error>".encode())

            def work(self):
                url = urllib.parse.urlsplit(self.path)
                q, body = dict(urllib.parse.parse_qsl(url.query, keep_blank_values=True)), self.rfile.read(int(self.headers.get("content-length", 0)))
                if url.path == "/token":
                    f = dict(urllib.parse.parse_qsl(body.decode()))
                    head, claims, sum = f["assertion"].split(".")
                    key.public_key().verify(unb64(sum), f"{head}.{claims}".encode(), padding.PKCS1v15(), hashes.SHA256())
                    c, h = json.loads(unb64(claims)), json.loads(unb64(head))
                    good = h == {"alg": "RS256", "typ": "JWT"} and c["iss"] == "me@example.com" and c["aud"] == at + "/token" and abs(c["iat"] - time.time()) < 60 and c["exp"] == c["iat"] + 3600 and "devstorage" in c["scope"]
                    if not good or f["grant_type"] != "urn:ietf:params:oauth:grant-type:jwt-bearer":
                        return self.say(400, b'{"error":"invalid_grant"}')
                    p = base64.b64encode(os.urandom(12)).decode()
                    me.passes.add(p)
                    return self.say(200, json.dumps({"access_token": p, "expires_in": 3599, "token_type": "Bearer"}).encode(), Content_Type="application/json")
                if self.headers.get("authorization", "")[7:] not in me.passes:
                    return self.no(401, "AuthenticationRequired")
                bucket, _, name = urllib.parse.unquote(url.path[1:]).partition("/")
                if bucket != "far":
                    return self.no(404, "NoSuchBucket")
                md5 = self.headers.get("content-md5")
                if self.command == "PUT" and md5 != base64.b64encode(hashlib.md5(body).digest()).decode():
                    return self.no(400, "BadDigest")
                if self.command == "POST" and "uploads" in q:
                    id = os.urandom(8).hex()
                    me.uploads[id] = {}
                    me.classes[self.headers.get("x-goog-storage-class")] += 1
                    return self.say(200, f"<InitiateMultipartUploadResult><UploadId>{id}</UploadId></InitiateMultipartUploadResult>".encode())
                if "uploadId" in q:
                    parts = me.uploads.get(q["uploadId"])
                    if parts is None:
                        return self.no(404, "NoSuchUpload")
                    if self.command == "PUT":
                        parts[int(q["partNumber"])] = body
                        return self.say(200, ETag=f'"{hashlib.md5(body).hexdigest()}"')
                    if self.command == "POST":
                        want = [(int(n), e) for n, e in re.findall(rb"<PartNumber>(\d+)</PartNumber><ETag>&quot;(\w+)&quot;", body)]
                        if want != [(n, hashlib.md5(b).hexdigest().encode()) for n, b in sorted(parts.items())]:
                            return self.no(400, "InvalidPart")
                        me.all[name] = b"".join(b for _, b in sorted(parts.items()))
                        del me.uploads[q["uploadId"]]
                        return self.say(200, b"<CompleteMultipartUploadResult></CompleteMultipartUploadResult>")
                    del me.uploads[q["uploadId"]]
                    return self.say(204)
                if self.command == "PUT":
                    me.all[name] = body
                    me.classes[self.headers.get("x-goog-storage-class")] += 1
                    return self.say(200, ETag=f'"{hashlib.md5(body).hexdigest()}"')
                if name not in me.all:
                    return self.no(404, "NoSuchKey")
                b = me.all[name]
                if self.command == "HEAD":
                    return self.say(200, Content_Length=str(len(b)))
                if self.command == "DELETE":
                    del me.all[name]
                    return self.say(204)
                r = re.fullmatch(r"bytes=(\d+)-(\d+)", self.headers.get("range", ""))
                a, z = (int(r[1]), min(int(r[2]), len(b) - 1)) if r else (0, len(b) - 1)
                self.say(206 if r else 200, b[a:z + 1], Content_Range=f"bytes {a}-{z}/{len(b)}", ETag=f'"{hashlib.md5(b).hexdigest()}"')

            do_GET = do_PUT = do_POST = do_DELETE = do_HEAD = work

        self.door = Door
        self.file = json.dumps({"type": "service_account", "client_email": "me@example.com", "private_key": pem, "token_uri": at + "/token"})
        self.tier = dict(kind="google", endpoint=at, bucket="far", prefix="x", secret=self.file)
        self.on()

    def names(self):
        return {n: len(b) for n, b in self.all.items()}

    def on(self):
        self.srv = http.server.ThreadingHTTPServer(("127.0.0.1", self.port), self.door)
        self.srv.daemon_threads = True
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()

    def off(self):
        self.srv.shutdown()
        self.srv.server_close()

    end = off


HERE = [Kalki, Google] + [c for c in [Minio, Azurite] if c.exe]

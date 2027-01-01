"""A server that never finishes an answer holds up only what goes to it: not the copies of other buckets, not their settings, not a start."""
import http.server
from lab import *
try:
    import boto3
    from botocore.config import Config
except ImportError:
    skip("needs: pip install boto3")

endless, seen = threading.Event(), []


def serve(conn):
    b = b""
    try:
        while True:
            while b"\r\n\r\n" not in b:
                d = conn.recv(65536)
                if not d:
                    return
                b += d
            head, _, b = b.partition(b"\r\n\r\n")
            lines = head.decode("latin1").split("\r\n")
            n = next((int(x.split(":")[1]) for x in lines if x.lower().startswith("content-length:")), 0)
            while len(b) < n:
                b += conn.recv(65536)
            b = b[n:]
            seen.append(lines[0])
            if endless.is_set():
                while True:
                    conn.sendall(b"HTTP/1.1 100 Continue\r\n\r\n")
                    time.sleep(1)
            body = b"<ListBucketResult><IsTruncated>false</IsTruncated></ListBucketResult>" if "list-type" in lines[0] else b""
            conn.sendall(b'HTTP/1.1 200 OK\r\nETag: "x"\r\nContent-Length: %d\r\n\r\n' % len(body) + body)
    except OSError:
        pass


def listen():
    l = socket.socket()
    l.bind(("127.0.0.1", 0))
    l.listen(100)
    def take():
        while True:
            threading.Thread(target=serve, args=(l.accept()[0],), daemon=True).start()
    threading.Thread(target=take, daemon=True).start()
    return f"http://127.0.0.1:{l.getsockname()[1]}"


class Good(http.server.BaseHTTPRequestHandler):
    protocol_version, got = "HTTP/1.1", []

    def any(self):
        self.rfile.read(int(self.headers.get("content-length") or 0))
        Good.got.append((self.command, self.path))
        body = b"<ListBucketResult><IsTruncated>false</IsTruncated></ListBucketResult>" if "list-type" in self.path else b""
        self.send_response(200)
        self.send_header("ETag", '"x"')
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body if self.command != "HEAD" else b"")
    do_GET = do_PUT = do_POST = do_DELETE = do_HEAD = any
    log_message = lambda *_: None


good = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Good)
threading.Thread(target=good.serve_forever, daemon=True).start()
fine, stuck = f"http://127.0.0.1:{good.server_port}", listen()

s3, bad = port(), []
s = Server("--auth", "--s3", f"127.0.0.1:{s3}", "--bucketCopiesTo", "127.0.0.1", "--fileEventsTo", "127.0.0.1")
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
boss = lambda: pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True).admin
a = boss()
k = a.command({"manageS3Keys": "create", "label": "all", "access": [{"bucket": None, "level": "manage"}]})
b = boto3.client("s3", endpoint_url=f"http://127.0.0.1:{s3}", aws_access_key_id=k["id"], aws_secret_access_key=k["secret"], region_name="us-east-1", config=Config(retries={"total_max_attempts": 1}, s3={"addressing_style": "path"}))
copy = lambda bucket, url, by=None: (a if by is None else by).command("manageBucketCopies", "create", bucket=bucket, url=url, to="there", accessKey="AK", secretKey="SK")
for i in range(4):
    b.create_bucket(Bucket=f"stuck{i}")
    copy(f"stuck{i}", stuck)
b.create_bucket(Bucket="fine")
copy("fine", fine)
endless.set()
for i in range(4):
    for j in range(8):
        b.put_object(Bucket=f"stuck{i}", Key=f"k{j}", Body=b"x")
time.sleep(2)
before = len(Good.got)
b.put_object(Bucket="fine", Key="mine", Body=b"y")
if not until(lambda: any(c == "PUT" and "mine" in p for c, p in Good.got[before:]), 45):
    bad.append("the copies of another bucket stand still")
print("another bucket's copy:", Good.got[before:][:3])

# settings: a trial of the address takes its time, and nobody else waits for it
late = []
t0 = time.time()
trial = threading.Thread(target=lambda: late.append((attempt(copy, "fine", stuck, boss()), time.time() - t0)), daemon=True)
trial.start()
time.sleep(1)
at = time.time()
said = attempt(a.command, "manageBucketCopies", "delete", bucket="stuck0", id=a.command("manageBucketCopies", "list", bucket="stuck0")["copies"][0]["id"])
took = time.time() - at
trial.join(60)
print("another setting meanwhile:", said if isinstance(said, str) else "ok", f"{took:.1f} s; the trial:", late)
if took > 15:
    bad.append(f"another setting waits {took:.0f} s")
if not late:
    bad.append("the trial of the address never ends")

# backups: the start doesn't wait for the store
t = Server("--backupTo", "s3://there/x", start=False)
t.env = {"AWS_ENDPOINT_URL_S3": stuck, "AWS_ACCESS_KEY_ID": "a", "AWS_SECRET_ACCESS_KEY": "b"}
at = time.time()
up = t.start(60)
print("the start:", up, f"{time.time() - at:.0f} s")
if not up:
    bad.append("the server does not start")
verdict(bool(bad), "; ".join(bad) if bad else "nobody else waits", dead_ok=True)

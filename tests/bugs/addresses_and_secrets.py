"""Alerts take no address of a cloud's own services, however it is written. A tier's secret stays with the address that it was given for, and who
only reads doesn't see the password in the address of a webhook."""
import http.server
from lab import *

s = Server("--auth", "--s3", f"127.0.0.1:{port()}", "--fileEventsTo", "127.0.0.1")
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
a = pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True).admin
bad = []
for u in ("http://169.254.169.254/", "http://[64:ff9b::a9fe:a9fe]/", "http://[fd00:ec2::254]/", "http://[fd00:ec2::23]/", "http://100.100.100.200/", "http://[::a9fe:a9fe]/", "http://[::ffff:169.254.169.254]/", "http://192.0.0.192/"):
    said = attempt(a.command, "manageAlerts", "setChannel", channel={"kind": "webhook", "url": u})
    print(u, said if isinstance(said, str) else "taken")
    if not isinstance(said, str):
        bad.append(f"alerts take {u}")


class Store(http.server.BaseHTTPRequestHandler):
    protocol_version, has = "HTTP/1.1", {}

    def any(self):
        b = self.rfile.read(int(self.headers.get("content-length") or 0))
        code, out = 200, b""
        if self.command == "PUT":
            self.has[self.path] = b
        elif self.command == "DELETE":
            self.has.pop(self.path, None)
        elif self.path in self.has:
            out = self.has[self.path]
            if r := self.headers.get("range"):
                code, out = 206, out[int(r[6:].split("-")[0]):]
        else:
            code = 404
        self.send_response(code)
        self.send_header("ETag", '"x"')
        if code == 206:
            self.send_header("Content-Range", f"bytes {r[6:].split('-')[0]}-{len(self.has[self.path]) - 1}/{len(self.has[self.path])}")
        self.send_header("Content-Length", str(len(out)))
        self.end_headers()
        self.wfile.write(out if self.command != "HEAD" else b"")
    do_GET = do_PUT = do_DELETE = do_HEAD = do_POST = any
    log_message = lambda *_: None


class Other(Store):
    has, seen = {}, []

    def any(self):
        self.seen.append(self.path)
        super().any()
    do_GET = do_PUT = do_DELETE = do_HEAD = do_POST = any


own, other = (http.server.ThreadingHTTPServer(("127.0.0.1", 0), h) for h in (Store, Other))
[threading.Thread(target=h.serve_forever, daemon=True).start() for h in (own, other)]
at = lambda h: f"http://127.0.0.1:{h.server_port}"
said = attempt(a.command, "manageFileTiers", "create", name="COLD", kind="s3", endpoint=at(own), bucket="old", id="ID", secret="hidden")
if isinstance(said, str):
    setup(said)
said = attempt(a.command, "manageFileTiers", "update", name="COLD", endpoint=at(other))
print("another address without the secret:", said, Other.seen)
if Other.seen or not isinstance(said, str):
    bad.append("a tier's secret goes to another address")
said = attempt(a.command, "manageFileTiers", "update", name="COLD", endpoint=at(other), secret="hidden")
if isinstance(said, str):
    bad.append(f"with the secret: {said}")

k = a.command({"manageS3Keys": "create", "label": "all", "access": [{"bucket": None, "level": "manage"}]})
try:
    import boto3
    boto3.client("s3", endpoint_url=f"http://127.0.0.1:{s.more[s.more.index('--s3') + 1].split(':')[1]}", aws_access_key_id=k["id"], aws_secret_access_key=k["secret"], region_name="us-east-1").create_bucket(Bucket="bkt")
    a.command("manageFileEvents", "create", bucket="bkt", url=at(own) + "/hook?token=hidden")
    a.command("createUser", "reads", pwd="pw", roles=[{"role": "read", "db": "kalkidb_files"}])
    reads = pymongo.MongoClient("127.0.0.1", s.port, username="reads", password="pw", directConnection=True).admin
    for who, sees in ((a, True), (reads, False)):
        got = str(attempt(who.command, "manageFileEvents", "list", bucket="bkt"))
        print(got[:300])
        if ("token=hidden" in got) != sees:
            bad.append("who reads sees the password" if not sees else "who sets it doesn't see it")
except ImportError:
    pass
verdict(bool(bad), "; ".join(bad) if bad else "all as it should be")

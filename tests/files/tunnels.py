"""The server behind a tunnel: who may make the first user, where connections and requests come from, signatures over a header that Cloudflare
replaces, what caches may keep, and a backup that passes Cloudflare Access. No tunnel is needed: what one does is done here.
Run: python3 tests/files/tunnels.py [part of a test's name]"""
import datetime, hashlib, http.client, http.server, json, os, shutil, socket, struct, subprocess, sys, tempfile, threading, time, urllib.parse
import bson, pymongo
import backup, server
from server import EXE, Server, free_port

TESTS = []
ME = "127.0.0.1"


def test(f):
    TESTS.append(f)
    return f


def one(ip, port=4321):
    return f"PROXY TCP4 {ip} {ME} {port} 27017\r\n".encode()


def two(ip, port=4321, more=b""):
    said = socket.inet_aton(ip) + socket.inet_aton(ME) + struct.pack(">HH", port, 27017) + more
    return b"\r\n\r\n\0\r\nQUIT\n\x21\x11" + struct.pack(">H", len(said)) + said


class Tunnel:
    """Passes on connections to a port, and writes `head` before each. With slow=True byte by byte."""

    def __init__(self, to, head=b"", slow=False):
        self.to, self.head, self.slow = to, head, slow
        self.l = socket.create_server((ME, 0))
        self.port = self.l.getsockname()[1]
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        while True:
            a, _ = self.l.accept()
            try:
                b = socket.create_connection((ME, self.to))
            except OSError:   # the server has gone, and a driver still tries
                a.close()
                continue
            b.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            for c in [self.head[i : i + 1] for i in range(len(self.head))] if self.slow else [self.head]:
                b.sendall(c)
                time.sleep(0.002 * self.slow)
            for x, y in (a, b), (b, a):
                threading.Thread(target=self.carry, args=(x, y), daemon=True).start()

    def carry(self, x, y):
        try:
            while b := x.recv(1 << 16):
                y.sendall(b)
        except OSError:
            pass
        for s in x, y:
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass


def until(f, seconds=20):
    backup.until(f, seconds)


def refused(f, code):
    try:
        f()
    except pymongo.errors.OperationFailure as e:
        assert e.code == code, e
    else:
        raise AssertionError("it was let in")


def db(port, user="root", pwd="root", **more):
    return pymongo.MongoClient(ME, port, username=user, password=pwd, directConnection=True, serverSelectionTimeoutMS=15000, **more)


@test
def drivers_by_their_own_address():
    with Server("--proxy", ME, "--setParameter", "enableLocalhostAuthBypass=true") as s:
        s.db.admin.command("createUser", "near", pwd="pw", roles=[{"role": "readWriteAnyDatabase", "db": "admin"}], authenticationRestrictions=[{"clientSource": ["100.64.0.0/10"]}])
        refused_by = lambda port: refused(lambda: db(port, "near", "pw").t.c.insert_one({}), 18)
        for head in one("100.64.0.7"), two("100.64.0.7"), two("100.64.0.7", more=b"\x04\0\x03abc"):
            for slow in False, True:
                c = db(Tunnel(s.port, head, slow).port, "near", "pw")
                c.t.c.insert_one({})
                at = c.admin.command("whatsmyuri")["you"]
                assert at == "100.64.0.7:4321", at
        refused_by(Tunnel(s.port, one("203.0.113.9")).port)
        refused_by(Tunnel(s.port, two("203.0.113.9")).port)
        # nothing said, or that it is the tunnel's own connection: then it has the tunnel's address
        for head in b"", b"PROXY UNKNOWN\r\n", b"\r\n\r\n\0\r\nQUIT\n\x20\0\0\0":
            refused_by(Tunnel(s.port, head).port)
            assert db(Tunnel(s.port, head).port).admin.command("whatsmyuri")["you"].startswith(ME + ":")
        # what is broken ends the connection, and the server goes on
        for head in b"PROXY TCP4 x y 1 2\r\n", b"PROXY " + b"x" * 300, b"\r\n\r\n\0\r\nQUIT\n\x21\x11\xff\xff":
            with socket.create_connection((ME, s.port), 5) as k:
                k.sendall(head)
                assert k.recv(10) == b"", head
        # the operations that run show it too
        c = db(Tunnel(s.port, two("100.64.0.8")).port)
        mine = [o["client"] for o in c.admin.aggregate([{"$currentOp": {}}]) if "client" in o]
        assert "100.64.0.8:4321" in mine, mine


@test
def nobody_else_is_believed():
    with Server() as s:
        for head in one("100.64.0.7"), two("100.64.0.7"):
            with socket.create_connection((ME, s.port), 5) as k:
                k.sendall(head + b"\0" * 30)
                assert k.recv(10) == b"", "a header was taken from someone who wasn't named"


@test
def guessers_hold_up_only_themselves():
    with Server("--proxy", ME, "--setParameter", "enableLocalhostAuthBypass=true") as s:
        bad, good = Tunnel(s.port, two("203.0.113.66")).port, Tunnel(s.port, two("100.64.0.9")).port
        over = threading.Event()

        def guess():
            while not over.is_set():
                try:
                    db(bad, "root", "wrong").admin.command("ping")
                except pymongo.errors.PyMongoError:
                    pass
        all = [threading.Thread(target=guess, daemon=True) for _ in range(6)]
        [t.start() for t in all]
        time.sleep(4)
        t = time.time()
        db(good).t.c.count_documents({})
        took = time.time() - t
        over.set()
        assert took < 1, f"the right password took {took:.1f} s"


@test
def no_first_user_through_a_tunnel():
    """A program with the name of a tunnel runs, or --proxy names this machine."""
    where = tempfile.mkdtemp(prefix="tunnel-")
    program = shutil.copy(shutil.which("sleep"), os.path.join(where, "cloudflared"))

    def first(*options, dash=False, **env):
        d, p, at = tempfile.mkdtemp(prefix="kalkidb-first-"), free_port(), free_port()
        with open(os.path.join(d, "out.log"), "wb") as log:
            s = subprocess.Popen([EXE, "--dbpath", d, "--port", str(p), "--auth", "--dashboard", f"{ME}:{at}", *options], env={**os.environ, **env}, stdout=log, stderr=log)
        try:
            until(lambda: socket.socket().connect_ex((ME, at)) == 0)
            time.sleep(0.2)
            got = []
            h = http.client.HTTPConnection(ME, at, timeout=10)
            own = {"Host": f"localhost:{at}", "Origin": f"http://localhost:{at}", "Sec-Fetch-Site": "same-origin", "Content-Type": "application/bson"}
            if dash:
                h.request("POST", "/api/first", bson.encode({"user": "evil", "pwd": "x"}), own)
                r = h.getresponse()
                got.append((r.status, r.read().decode(errors="replace")))
            try:
                pymongo.MongoClient(ME, p, directConnection=True).admin.command("createUser", "evil", pwd="x", roles=["root"])
                got.append("made")
            except pymongo.errors.OperationFailure as e:
                got.append(e.code)
            return got, open(os.path.join(d, "out.log")).read()
        finally:
            s.kill()
            s.wait()
            shutil.rmtree(d)
    assert first()[0] == ["made"], "without a tunnel it is as in MongoDB"
    got, log = first("--proxy", ME)
    assert got == [13] and "--proxy names an address" in log, (got, log)
    assert first("--dashboardProxy", ME, dash=True)[0][0][0] == 403
    t = subprocess.Popen([program, "100"])
    try:
        got, log = first(dash=True)
        assert got[0][0] == 403 and "cloudflared runs on this machine" in got[0][1] and got[1] == 13 and log.count("cloudflared runs on this machine") == 1, (got, log)
        assert first("--setParameter", "enableLocalhostAuthBypass=true")[0] == ["made"]
        got, log = first(KALKIDB_ROOT_USERNAME="boss", KALKIDB_ROOT_PASSWORD="pw")
        assert got == [13] and "cloudflared" not in log, (got, log)
    finally:
        t.kill()
        t.wait()
        shutil.rmtree(where)


@test
def sftp_by_its_own_address():
    try:
        import paramiko
    except ImportError:
        return print("sftp is left out: pip install paramiko")
    import logging
    logging.getLogger("paramiko").setLevel(logging.CRITICAL)
    at = free_port()
    with Server("--sftp", str(at), "--sftpProxy", ME) as s:
        key = s.new_key(**{"from": ["100.64.0.0/10"]})

        def enter(port, who=key):
            t = paramiko.Transport((ME, port))
            try:
                t.connect(username=who[0], password=who[1])
                return paramiko.SFTPClient.from_transport(t).listdir("/") is not None
            except paramiko.AuthenticationException:
                return "refused"
            except (paramiko.SSHException, EOFError, OSError):
                return "closed"
            finally:
                t.close()
        for head in one("100.64.0.7"), two("100.64.0.7"):
            assert enter(Tunnel(at, head).port) is True and enter(Tunnel(at, head, True).port) is True
        assert enter(Tunnel(at, two("203.0.113.9")).port) == "refused"
        assert enter(Tunnel(at, two("203.0.113.9")).port, s.new_key()) is True
        # one that says nothing is misconfigured, and must not pass for someone it isn't
        assert enter(at, s.new_key()) == "closed"
        with socket.create_connection((ME, at), 10) as k:
            k.settimeout(8)
            assert k.recv(10) == b""


@test
def agents_and_metrics_by_their_own_address():
    mcp, metrics = free_port(), free_port()
    with Server("--mcp", str(mcp), "--mcpProxy", ME, "--metrics", str(metrics), "--metricsProxy", ME) as s:
        def ask(port, path, via, body=None, **h):
            c = http.client.HTTPConnection(ME, port, timeout=10)
            c.request("POST" if body else "GET", path, body, {**h, **({"X-Forwarded-For": via} if via else {})})
            r = c.getresponse()
            r.read()
            return r.status
        import base64
        s.db.admin.command("createUser", "near", pwd="pw", roles=["clusterMonitor"], authenticationRestrictions=[{"clientSource": ["100.64.0.7"]}])
        basic = {"Authorization": "Basic " + base64.b64encode(b"near:pw").decode()}
        got = [ask(metrics, "/metrics", via, **basic) for via in ("100.64.0.7", "203.0.113.9", "100.64.0.7, 203.0.113.9", None)]
        assert got == [200, 401, 401, 401], got
        # a wrong key is refused before its address counts, so agents need a real one: the dashboard makes them, tests/security/agents.py does too
        assert ask(mcp, "/mcp", "100.64.0.7", b"{}", Authorization="Bearer x", **{"Content-Type": "application/json"}) == 401
        until(lambda: "the last one from 100.64.0.7" in open(s.log.name).read(), 5)


@test
def options_that_need_a_door():
    for o, door in ("--mcpProxy", "--mcp"), ("--sftpProxy", "--sftp"), ("--metricsProxy", "--metrics"), ("--httpProxy", "--http"):
        r = subprocess.run([EXE, "--auth", "--dbpath", "/nonexistent/x", o, ME], capture_output=True, text=True, timeout=20)
        assert r.returncode and f"{o} goes with {door}" in r.stderr + r.stdout, r
    r = subprocess.run([EXE, "--dbpath", "/nonexistent/x", "--proxy", "nonsense"], capture_output=True, text=True, timeout=20)
    assert r.returncode and "--proxy: nonsense is no address" in r.stderr + r.stdout, r


def signed(s, method, path, signed_as, sent, body=b""):
    """A request whose signature covers Accept-Encoding, which has another value when it comes."""
    import hmac
    now, host = datetime.datetime.now(datetime.timezone.utc), f"{ME}:{s.s3_port}"
    time_, day = now.strftime("%Y%m%dT%H%M%SZ"), now.strftime("%Y%m%d")
    sum_ = hashlib.sha256(body).hexdigest()
    names = "accept-encoding;host;x-amz-content-sha256;x-amz-date"
    text = f"{method}\n{path}\n\naccept-encoding:{signed_as}\nhost:{host}\nx-amz-content-sha256:{sum_}\nx-amz-date:{time_}\n\n{names}\n{sum_}"
    scope = f"{day}/us-east-1/s3/aws4_request"
    k = ("AWS4" + s.secret).encode()
    for w in day, "us-east-1", "s3", "aws4_request":
        k = hmac.digest(k, w.encode(), "sha256")
    proof = hmac.digest(k, f"AWS4-HMAC-SHA256\n{time_}\n{scope}\n{hashlib.sha256(text.encode()).hexdigest()}".encode(), "sha256").hex()
    c = http.client.HTTPConnection(ME, s.s3_port, timeout=10)
    c.putrequest(method, path, skip_accept_encoding=True)
    for h, v in {"Accept-Encoding": sent, "x-amz-date": time_, "x-amz-content-sha256": sum_, "Content-Length": len(body), "Authorization": f"AWS4-HMAC-SHA256 Credential={s.key}/{scope}, SignedHeaders={names}, Signature={proof}"}.items():
        c.putheader(h, v)
    c.endheaders(body)
    r = c.getresponse()
    return r.status, r.read()


@test
def a_header_that_cloudflare_replaces():
    with Server() as s:
        s.s3.create_bucket(Bucket="box")
        for was in "identity", "gzip":
            for sent in was, "br, gzip", "gzip, br":
                assert signed(s, "PUT", "/box/a", was, sent, was.encode())[0] == 200, (was, sent)
                assert signed(s, "GET", "/box/a", was, sent) == (200, was.encode()), (was, sent)
        status, body = signed(s, "GET", "/box/a", "something", "br, gzip")
        assert status == 403 and b"SignatureDoesNotMatch" in body


@test
def what_caches_keep():
    with Server() as s:
        s.s3.create_bucket(Bucket="box")
        s.s3.put_object(Bucket="box", Key="cat.jpg", Body=b"cat", ContentType="image/jpeg")
        s.s3.put_object(Bucket="box", Key="dog.jpg", Body=b"dog", ContentType="image/jpeg", CacheControl="public, max-age=600")
        s.s3.put_object(Bucket="box", Key="old.jpg", Body=b"old", ContentType="image/jpeg", Expires=datetime.datetime(2030, 1, 1))
        s.s3.put_bucket_policy(Bucket="box", Policy=json.dumps({"Version": "2012-10-17", "Statement": [{"Effect": "Allow", "Principal": "*", "Action": "s3:GetObject", "Resource": "arn:aws:s3:::box/*"}]}))

        def ask(path, **h):
            c = http.client.HTTPConnection(ME, s.s3_port, timeout=10)
            c.request("GET", path, headers=h)
            r = c.getresponse()
            r.read()
            return r.status, r.headers["Cache-Control"], r.headers["CDN-Cache-Control"], r.headers["ETag"]
        status, kept, far, tag = ask("/box/cat.jpg")
        assert (status, kept, far) == (200, "no-cache", None)
        assert ask("/box/cat.jpg", **{"If-None-Match": tag})[:2] == (304, "no-cache") and ask("/box/cat.jpg", Range="bytes=0-0")[:2] == (206, "no-cache")
        assert ask("/box/none.jpg")[:2] == (404, "no-cache") and ask("/other/x.jpg")[:2] == (403, "no-cache")
        assert ask("/box/dog.jpg")[:3] == (200, "public, max-age=600", None) and ask("/box/old.jpg")[:2] == (200, None)
        # what was signed for is for no cache that others use, and programs still see the file's own headers
        h = s.s3.head_object(Bucket="box", Key="cat.jpg")
        assert "CacheControl" not in h and h["ResponseMetadata"]["HTTPHeaders"]["cdn-cache-control"] == "no-store"
        link = urllib.parse.urlsplit(s.s3.generate_presigned_url("get_object", {"Bucket": "box", "Key": "cat.jpg"}))
        assert ask(f"{link.path}?{link.query}")[:3] == (200, "private", "no-store")


@test
def a_backup_through_cloudflare_access():
    """Something before the other server lets in only who shows a service token, and takes that out."""
    class Access(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def go(self):
            body = self.rfile.read(int(self.headers["Content-Length"] or 0))
            if (self.headers["CF-Access-Client-Id"], self.headers["CF-Access-Client-Secret"]) != ("id.access", "secret"):
                answer = 403, [("Server", "cloudflare")], b"<html>Forbidden</html>"
            else:
                c = http.client.HTTPConnection(ME, far.s3_port, timeout=20)
                c.putrequest(self.command, self.path, skip_host=True, skip_accept_encoding=True)
                [c.putheader(k, v) for k, v in self.headers.items() if not k.lower().startswith("cf-access")]
                c.endheaders(body)
                r = c.getresponse()
                answer = r.status, [x for x in r.getheaders() if x[0].lower() not in ("content-length", "connection", "transfer-encoding")], r.read()
            self.send_response_only(answer[0])
            [self.send_header(k, v) for k, v in answer[1]]
            self.send_header("Content-Length", str(len(answer[2])))
            self.end_headers()
            self.wfile.write(answer[2])
        do_GET = do_PUT = do_POST = do_DELETE = go
        log_message = lambda *_: None
    with Server() as far:
        far.s3.create_bucket(Bucket="backups")
        web = http.server.ThreadingHTTPServer((ME, 0), Access)
        threading.Thread(target=web.serve_forever, daemon=True).start()
        env = {"AWS_ENDPOINT_URL_S3": f"http://{ME}:{web.server_port}", "AWS_ACCESS_KEY_ID": far.key, "AWS_SECRET_ACCESS_KEY": far.secret}
        token = {"CF_ACCESS_CLIENT_ID": "id.access", "CF_ACCESS_CLIENT_SECRET": "secret"}
        o = ("--replSet", "rs0", "--backupTo", "s3://backups/x", "--backupEvery", "1")
        with backup.Set(*o, env={**env, **token}) as s:
            s.db.t.c.insert_many([{"_id": i} for i in range(100)])
            backup.settled(s)
        assert "id.access" not in open(s.log.name).read() if os.path.exists(s.log.name) else True
        backup.tool("backup", "verify", "--from", "s3://backups/x", env={**env, **token})
        r = subprocess.run([EXE, "backup", "list", "--from", "s3://backups/x"], capture_output=True, text=True, env={**os.environ, **env})
        assert r.returncode and "CF_ACCESS_CLIENT_ID" in r.stdout + r.stderr, r
        r = subprocess.run([EXE, "backup", "list", "--from", "s3://backups/x"], capture_output=True, text=True, env={**os.environ, **env, "CF_ACCESS_CLIENT_ID": "x"})
        assert r.returncode and "set together" in r.stdout + r.stderr, r
        web.shutdown()


if __name__ == "__main__":
    import concurrent.futures, traceback
    wanted = [t for t in TESTS if not sys.argv[1:] or any(w in t.__name__ for w in sys.argv[1:])]
    bad = []

    def run(t):
        try:
            t()
            print("ok:", t.__name__, flush=True)
        except BaseException:
            bad.append(t.__name__)
            print("FAILED:", t.__name__, traceback.format_exc(), flush=True)
    # (a program with the name of a tunnel keeps all servers that start meanwhile from getting a first user)
    alone = [t for t in wanted if t is no_first_user_through_a_tunnel]
    [run(t) for t in alone]
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        list(pool.map(run, [t for t in wanted if t not in alone]))
    print(f"failed: {', '.join(bad)}" if bad else f"all {len(wanted)} tests are fine")
    os._exit(bool(bad))

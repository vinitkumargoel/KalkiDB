"""Large files on their way through the web server: memory, encryption, refusals while a file still comes, one connection for many
requests, and slow lines. Needs `cryptography` too. Run: python3 tests/files/stream.py   (about 70 s; --slow adds 3 min for a bad line)"""
import concurrent.futures, contextlib, hashlib, http.client, os, socket, ssl, sys, tempfile, time, urllib.parse
from server import Server

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "../security"))
import certs

MB = 1 << 20


def link(s, op, key, **more):
    """The path of a signed URL."""
    u = urllib.parse.urlsplit(s.s3.generate_presigned_url(op, Params={"Bucket": "files", "Key": key, **more}, ExpiresIn=3600))
    return f"{u.path}?{u.query}"


def dial(s, small=False):
    c = socket.socket()
    if small:
        c.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4096)
    c.settimeout(100)
    c.connect(("127.0.0.1", s.s3_port))
    return c


def rest(c):
    o = b""
    with contextlib.suppress(ConnectionResetError):
        while b := c.recv(65536):
            o += b
    return o


def peak(s):
    return next(int(l.split()[1]) >> 10 for l in open(f"/proc/{s.process.pid}/status") if l.startswith("VmHWM"))


def large(s):
    """A file goes in and out bit by bit: the server never has all of it in memory."""
    before, block, n = peak(s), os.urandom(MB), 300
    c = http.client.HTTPConnection("127.0.0.1", s.s3_port, timeout=60)
    for chunked in (False, True):
        c.request("PUT", link(s, "put_object", "large"), (block for _ in range(n)), {} if chunked else {"Content-Length": str(n * MB)}, encode_chunked=chunked)
        r = c.getresponse()
        assert r.status == 200 and not r.will_close, r.read()
        r.read()
        sock = c.sock
        c.request("GET", link(s, "get_object", "large"))
        r = c.getresponse()
        got = hashlib.md5()
        while b := r.read(MB):
            got.update(b)
        assert r.status == 200 and got.hexdigest() == r.headers["ETag"].strip('"') == hashlib.md5(block * n).hexdigest()
        c.request("HEAD", link(s, "head_object", "large"))
        r = c.getresponse()
        assert int(r.headers["Content-Length"]) == n * MB and r.read() == b"" and c.sock is sock, "not one connection"
    grown = peak(s) - before
    assert grown < 150, f"{grown} MB more memory for a file of {n} MB"


def small(s):
    """The head and the content of a small file come together: no 40 ms between them."""
    s.s3.put_object(Bucket="files", Key="small", Body=b"x" * 100)
    c, times = http.client.HTTPConnection("127.0.0.1", s.s3_port), []
    for _ in range(100):
        t = time.perf_counter()
        c.request("GET", link(s, "get_object", "small"))
        assert c.getresponse().read() == b"x" * 100
        times.append(time.perf_counter() - t)
    assert sorted(times)[50] < 0.02, f"{sorted(times)[50] * 1000:.1f} ms for a small file"


def refused(s):
    """Whoever still sends when the server refuses gets to read why. With Expect, nothing of the file is sent."""
    for path in ("/files/x", "/none/x?X-Amz-Signature=1"):
        c = dial(s)
        c.sendall(f"PUT {path} HTTP/1.1\r\nHost: a\r\nContent-Length: {1 << 40}\r\n\r\n".encode())
        for _ in range(32):
            c.sendall(b"x" * MB)
        assert b"<Error>" in rest(c), path
    c, t = dial(s), time.time()
    c.sendall(f"PUT /files/x HTTP/1.1\r\nHost: a\r\nExpect: 100-continue\r\nContent-Length: {1 << 30}\r\n\r\n".encode())
    r = rest(c)
    assert r.startswith(b"HTTP/1.1 4") and b"<Error>" in r and time.time() - t < 1, r


def broken(s):
    """A sender that leaves in the middle leaves nothing behind."""
    c = dial(s)
    c.sendall(f"PUT {link(s, 'put_object', 'cut')} HTTP/1.1\r\nHost: 127.0.0.1:{s.s3_port}\r\nContent-Length: 1000000\r\n\r\n".encode() + b"x" * 5000)
    c.shutdown(socket.SHUT_WR)
    assert b" 200 " not in rest(c)
    assert s.db.kalkidb_files.objects.count_documents({"k": "cut"}) == 0


def drip(s):
    """One byte a second doesn't hold a place for ever."""
    c, t = dial(s), time.time()
    c.sendall(f"PUT {link(s, 'put_object', 'drip')} HTTP/1.1\r\nHost: 127.0.0.1:{s.s3_port}\r\nContent-Length: 1000000\r\n\r\n".encode())
    c.settimeout(1)
    while time.time() - t < 90:
        try:
            r = c.recv(9999)
            break
        except TimeoutError:
            c.sendall(b"x")
    assert b"RequestTimeout" in r and 55 < time.time() - t < 75, (time.time() - t, r)


def bad_line(s, seconds=60, rate=8192):
    """One who takes 8 KB a second is not sent away, though the system says nothing for long: it has megabytes on their way."""
    c, t, n = dial(s, small=True), time.time(), 0
    c.sendall(f"GET {link(s, 'get_object', 'large')} HTTP/1.1\r\nHost: 127.0.0.1:{s.s3_port}\r\n\r\n".encode())
    while time.time() - t < seconds:
        b = c.recv(rate // 4)
        assert b, f"ended after {time.time() - t:.0f} s"
        n += len(b)
        time.sleep(max(0, t + n / rate - time.time()))
    c.settimeout(20)
    for _ in range(20 * MB // 65536):  # what is in the buffers of both sides is not enough for this
        assert c.recv(65536), "ended while the line was slow"


def encrypted():
    with tempfile.TemporaryDirectory() as d:
        c = certs.everything(d)
        with Server("--tlsMode", "allowTLS", "--tlsCertificateKeyFile", c.files["server"], "--tlsCAFile", c.files["ca"], "--tlsAllowConnectionsWithoutCertificates") as s:
            s.s3.create_bucket(Bucket="files")
            context = ssl.create_default_context()
            context.check_hostname, context.verify_mode = False, ssl.CERT_NONE
            h, body = http.client.HTTPSConnection("127.0.0.1", s.s3_port, context=context, timeout=60), os.urandom(50 * MB + 7)
            for chunked in (False, True):
                h.request("PUT", link(s, "put_object", "k"), (body[i : i + 99_999] for i in range(0, len(body), 99_999)), {} if chunked else {"Content-Length": str(len(body))}, encode_chunked=chunked)
                r = h.getresponse()
                assert r.status == 200, r.read()
                r.read()
                h.request("GET", link(s, "get_object", "k"))
                assert h.getresponse().read() == body
            h.request("PUT", "/files/x", (body for _ in range(1)), {"Content-Length": str(len(body))})
            assert b"<Error>" in h.getresponse().read()


with Server() as s, concurrent.futures.ThreadPoolExecutor() as pool:
    s.s3.create_bucket(Bucket="files")
    waits = [pool.submit(drip, s), pool.submit(encrypted)]
    large(s)
    waits.append(pool.submit(bad_line, s, 240 if "--slow" in sys.argv else 60))
    small(s)
    refused(s)
    broken(s)
    for w in waits:
        w.result()
print("ok")

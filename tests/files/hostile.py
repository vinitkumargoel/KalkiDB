"""Broken requests, wrong signatures, strange names, huge heads and slow senders. The server must answer or hang up, never fall, keep serving
others, store nothing that wasn't whole, and tell nobody what is not theirs. Run: python3 tests/files/hostile.py [seconds of random ones] [seed]"""
import datetime, os, random, re, socket, sys, threading, time, urllib.parse
from lab import LONG, code_of, keys_of, memory, refused, secret, sha, sign
from server import Server

SECONDS = float(sys.argv[1]) if len(sys.argv) > 1 else 600 if LONG else 15
SEED = int(sys.argv[2]) if len(sys.argv) > 2 else random.randrange(10**6)
R = random.Random(SEED)
print("seed", SEED, flush=True)
EMPTY = sha(b"")
PROBES = [0]


def raw(s, data, wait=10):
    """What comes back for these bytes, up to the end of the connection or of the first answer."""
    PROBES[0] += 1
    got = b""
    with socket.create_connection(("127.0.0.1", s.s3_port), 5) as c:
        c.settimeout(wait)
        try:
            c.sendall(data)
            c.shutdown(socket.SHUT_WR)
            while x := c.recv(65536):
                got += x
        except TimeoutError:
            raise AssertionError(f"silence for {wait} s after {data[:200]!r}")
        except OSError:
            pass   # it has hung up, perhaps before all was sent
    assert SECRET.encode() not in got, "an answer holds the secret"
    assert b"panicked" not in got and b"src/" not in got and s.dir.encode() not in got, got
    return got


def status(answer):
    return int(answer[9:12]) if answer.startswith(b"HTTP/1.1 ") else 0


def request(s, method, path, query=None, headers=None, body=b"", said="UNSIGNED-PAYLOAD", change=None, length=None, **more):
    """A signed request as bytes. `change` gets the headers after they were signed."""
    h, address = sign(WHO, method, f"127.0.0.1:{s.s3_port}", path, query, headers, said, **more)
    if "transfer-encoding" not in h:
        h["content-length"] = str(len(body) if length is None else length)
    if change:
        change(h)
    return f"{method} {address} HTTP/1.1\r\n".encode() + b"".join(f"{k}: {v}\r\n".encode() for k, v in h.items()) + b"connection: close\r\n\r\n" + body


def check(s, name, data, *allowed):
    """0 stands for: hung up without a word."""
    got = raw(s, data)
    assert status(got) in allowed, f"{name}: {got[:400]!r}, not one of {allowed}"
    return got


def heads(s):
    """What isn't HTTP, or could be read in two ways."""
    good = request(s, "GET", "/box/a").decode()
    for name, data in {
        "nothing": b"", "noise": os.urandom(5000), "tls": b"\x16\x03\x01\x02\x00\x01\x00\x01\xfc\x03\x03" + os.urandom(500), "mongo": b"\x3a\0\0\0\1\0\0\0\0\0\0\0\xdd\x07\0\0" + bytes(42),
        "no path": b"GET\r\n\r\n", "no slash": b"GET b/a HTTP/1.1\r\nHost: x\r\n\r\n", "old": b"GET /box/a HTTP/0.9\r\n\r\n", "strange method": good.replace("GET", "BREW", 1).encode(),
        "huge line": b"GET /box/" + b"a" * 200_000 + b" HTTP/1.1\r\nHost: x\r\n\r\n", "huge header": good.replace("connection:", "x-long: " + "a" * 200_000 + "\r\nconnection:").encode(),
        "many headers": good.replace("connection:", "".join(f"x-{i}: 1\r\n" for i in range(20_000)) + "connection:").encode(),
        "NUL in a header": good.replace("connection:", "x-nul: a\0b\r\nconnection:").encode(), "folded header": good.replace("connection:", "x-a: 1\r\n  2\r\nconnection:").encode(),
        "bare line ends": good.replace("\r\n", "\n").encode(), "space before colon": good.replace("connection:", "content-length : 5\r\nconnection:").encode(),
        "two lengths": good.replace("connection:", "content-length: 5\r\nconnection:").encode(),
        "length and chunks": good.replace("connection:", "transfer-encoding: chunked\r\nconnection:").encode(),
        "negative length": good.replace("content-length: 0", "content-length: -1").encode(), "endless length": good.replace("content-length: 0", "content-length: 99999999999999999999999").encode(),
        "length with a sign": good.replace("content-length: 0", "content-length: +0").encode(), "strange encoding": good.replace("content-length: 0", "transfer-encoding: gzip, chunked").encode(),
    }.items():
        got = raw(s, data)
        assert status(got) in (0, *range(400, 502), 505), f"{name}: {got[:300]!r}"


def signatures(s):
    now = datetime.datetime.now(datetime.timezone.utc)
    day = datetime.timedelta(days=1)
    ask = lambda **k: request(s, "GET", "/box/a", **k)
    check(s, "the good one", ask(), 200)
    def swap(name, a, b):
        def f(h):
            assert a in h[name], (a, h[name])
            h[name] = h[name].replace(a, b, 1)
        return f
    for name, change in {
        "none": lambda h: h.pop("authorization"), "empty": lambda h: h.update(authorization=""), "basic": lambda h: h.update(authorization="Basic cm9vdDpyb290"),
        "version 2": lambda h: h.update(authorization=f"AWS {WHO[0]}:frJIUN8DYpKDtOLCwo//yllqDzg="), "no signature": lambda h: h.update(authorization=h["authorization"].split(", Signature")[0]),
        "a short one": lambda h: h.update(authorization=h["authorization"][:-1]), "a changed one": lambda h: h.update(authorization=h["authorization"][:-2] + ("00" if h["authorization"][-2:] != "00" else "11")),
        "another key": swap("authorization", WHO[0], "KALKINOBODYNOBODY000"), "odd id": swap("authorization", WHO[0], "../../a\u00e9$where"), "another service": swap("authorization", "/s3/", "/ec2/"),
        "another region": swap("authorization", "us-east-1", "eu-west-1"), "host not signed": swap("authorization", "SignedHeaders=host;", "SignedHeaders="), "no headers": lambda h: h.update(authorization=re.sub("SignedHeaders=[^,]*", "SignedHeaders=", h["authorization"])),
        "scope of accents": swap("authorization", now.strftime("%Y%m%d"), "\u00e9\u00e9\u00e9\u00e9"), "another host": lambda h: h.update(host="elsewhere"), "another sum": lambda h: h.update({"x-amz-content-sha256": EMPTY}),
        "date of accents": lambda h: h.update({"x-amz-date": "\u00e9" * 8}), "empty date": lambda h: h.update({"x-amz-date": ""}), "another date": lambda h: h.update({"x-amz-date": (now - day / 100).strftime("%Y%m%dT%H%M%SZ")}),
        "month 99": lambda h: h.update({"x-amz-date": h["x-amz-date"][:4] + "99" + h["x-amz-date"][6:]}), "a header that isn't signed": lambda h: h.update({"x-amz-security-token": "x"}),
    }.items():
        check(s, "signature: " + name, ask(change=change), 400, 403)
    check(s, "yesterday's", ask(at=now - day), 403)
    check(s, "tomorrow's", ask(at=now + day), 403)
    # a header that changes what is done, slipped in after signing
    check(s, "a source slipped in", request(s, "PUT", "/box/slipped", body=b"x", change=lambda h: h.update({"x-amz-copy-source": "/box/a"})), 400, 403)
    get = ask().split(b"\r\n", 1)[1]
    for line in b"DELETE /box/a", b"GET /box/other", b"GET /box/a?uploadId=1", b"HEAD /box/a", b"GET /box/a/", b"GET /box//a":
        check(s, f"signed for another request: {line}", line + b" HTTP/1.1\r\n" + get, 403)
    link = s.s3.generate_presigned_url("get_object", Params={"Bucket": "box", "Key": "a"}, ExpiresIn=60).split(str(s.s3_port), 1)[1]
    def follow(address, *allowed):
        check(s, f"link {address}", f"GET {address} HTTP/1.1\r\nHost: 127.0.0.1:{s.s3_port}\r\nConnection: close\r\n\r\n".encode(), *allowed)
    follow(link, 200)
    for expires in "-1", "0", "604801", "99999999999999999999", "x", "":
        follow(link.replace("Expires=60", "Expires=" + expires), 400, 403)
    follow(link.replace("Expires=60", "Expires=61"), 403)
    follow(link + "&response-content-type=text/html", 403)
    follow(link + "&X-Amz-Expires=600", 400, 403)
    follow(re.sub("Signature=.*", "Signature=", link), 400, 403)
    refused(lambda: s.client(secret="wrong").get_object(Bucket="box", Key="a"), "SignatureDoesNotMatch")


def names(s):
    """Names are only names: none leads to a file of the machine, and each is given back as it was."""
    around = os.path.dirname(s.dir)
    was = set(os.listdir(around)), set(os.listdir(s.dir))
    odd = ["../../etc/passwd", "../../../../../../tmp/kalkidb-was-here", "..", ".", "./a", "/etc/passwd", "a/../../box", "..\\..\\x", "C:\\x", "$where", "{\"$gt\": \"\"}", "a.b.$c", "%00", "%2e%2e%2f", "\n", "\r\nX-Evil: 1", "\u202egnp", "\x01\x7f", "<script>", "'; drop", "\u00e9", "e\u0301"]
    for n in odd:
        got = check(s, f"put {n!r}", request(s, "PUT", "/box/" + n, body=n.encode()), 200, 400)
        if status(got) == 200:
            got = check(s, f"get {n!r}", request(s, "GET", "/box/" + n), 200)
            assert got.endswith(b"\r\n\r\n" + n.encode()) and b"\r\nX-Evil" not in got.split(b"\r\n\r\n")[0], got
            check(s, f"delete {n!r}", request(s, "DELETE", "/box/" + n), 204, 200)
        assert b"root:" not in got
    assert not os.path.exists("/tmp/kalkidb-was-here")
    assert set(os.listdir(s.dir)) - was[1] <= {"files"}, "a name made a file"
    check(s, "NUL", request(s, "PUT", "/box/a\0b", body=b"x"), 400)
    check(s, "too long", request(s, "PUT", "/box/" + "k" * 1025, body=b"x"), 400)
    for address in "/box/%", "/box/%zz", "/box/%ff%fe", "/%ff", "/box/a?%ff=1", "//", "//box/a", "/../../etc/passwd", "/box/../../../etc/passwd":
        got = raw(s, request(s, "GET", "/box/a").replace(b"/box/a", address.encode(), 1))
        assert status(got) in (0, 400, 403, 404), (address, got)
    for b in "..", ".b", "A", "a", "a" * 64, "a_b", "kalkidb_files", "a/../box", "\u00e9\u00e9\u00e9", "$cmd", "":
        got = raw(s, request(s, "PUT", "/" + urllib.parse.quote(b, safe=""), headers={}))
        assert 400 <= status(got) < 500, (b, got)


def bodies(s):
    """What isn't whole or isn't what was signed is never stored."""
    there = keys_of(s.s3, "box")
    put = lambda name, **k: check(s, name, request(s, "PUT", "/box/never", **k), 0, 400, 403, 411, 413, 501)
    put("cut short", body=b"x" * 1000, length=100_000)
    put("cut short, over a piece", body=b"x" * 3_000_000, length=5_000_000)
    put("another sum", body=b"x", said=sha(b"y"))
    put("sum that is none", body=b"x", said="nonsense")
    put("larger than S3 takes", body=b"x", length=6 << 40)
    put("wrong md5", body=b"x", headers={"content-md5": "1B2M2Y8AsgTpgAmY7PhCfg=="})
    put("md5 that is none", body=b"x", headers={"content-md5": "\u00e9"})
    put("wrong crc32", body=b"x", headers={"x-amz-checksum-crc32": "AAAAAA=="})
    chunked = {"content-encoding": "aws-chunked", "x-amz-decoded-content-length": "5"}
    trailing = "STREAMING-UNSIGNED-PAYLOAD-TRAILER"
    for name, body in {"no pieces": b"", "no end": b"5\r\nhello\r\n", "endless piece": b"ffffffffffffffff\r\nhello", "negative piece": b"-5\r\nhello\r\n0\r\n\r\n", "larger than said": b"6\r\nhello!\r\n0\r\n\r\n",
                       "smaller than said": b"4\r\nhell\r\n0\r\n\r\n", "no line end": b"5\r\nhelloXX0\r\n\r\n", "endless line": b"5;" + b"a" * 300_000, "wrong trailer": b"5\r\nhello\r\n0\r\nx-amz-checksum-crc32:AAAAAA==\r\n\r\n",
                       "endless trailers": b"5\r\nhello\r\n0\r\n" + b"x-a: b\r\n" * 50_000, "noise": os.urandom(3000)}.items():
        put("pieces: " + name, body=body, said=trailing, headers={**chunked, "x-amz-trailer": "x-amz-checksum-crc32"})
        put("signed pieces: " + name, body=body, said="STREAMING-AWS4-HMAC-SHA256-PAYLOAD", headers=chunked)
    for length in "-1", "x", "99999999999999999999999", "":
        put(f"decoded length {length}", body=b"5\r\nhello\r\n0\r\n\r\n", said=trailing, headers={**chunked, "x-amz-decoded-content-length": length})
    bomb = b'<?xml version="1.0"?><!DOCTYPE x [<!ENTITY a "aaaaaaaaaa">' + b"".join(b'<!ENTITY %c "%s">' % (98 + i, b"&%c;" % (97 + i) * 10) for i in range(9)) + b"]>"
    outside = b'<?xml version="1.0"?><!DOCTYPE x [<!ENTITY a SYSTEM "file:///etc/passwd">]>'
    one = b"<Delete><Object><Key>&a;</Key></Object></Delete>"
    for name, xml in {"none": b"", "no xml": b"hello", "bomb": bomb + one.replace(b"&a;", b"&j;"), "outside": outside + one, "deep": b"<a>" * 100_000, "not closed": b"<Delete><Object><Key>a", "noise": os.urandom(2000),
                      "too many": b"<Delete>" + b"<Object><Key>x</Key></Object>" * 1001 + b"</Delete>", "huge": b"<Delete><Object><Key>" + b"x" * 20_000_000 + b"</Key></Object></Delete>"}.items():
        for query in {"delete": ""}, {"uploadId": "0" * 24}, {"cors": ""}:
            path, method = ("/box", "PUT" if "cors" in query else "POST") if "uploadId" not in query else ("/box/never", "POST")
            got = raw(s, request(s, method, path, query, body=xml, said=sha(xml)), 30)
            assert b"root:" not in got and (status(got) in (0, *range(400, 502)) or b"<Error>" in got or name in ("none", "outside", "bomb", "not closed")), (name, query, got[:300])
    for query in {"uploadId": "../x", "partNumber": "1"}, {"uploadId": "0" * 24, "partNumber": "-1"}, {"uploadId": "0" * 24, "partNumber": "10001"}, {"uploadId": '{"$gt":""}', "partNumber": "1"}:
        check(s, f"part {query}", request(s, "PUT", "/box/never", query, body=b"x"), 400, 404)
    for query in {"max-keys": "-1"}, {"max-keys": "9" * 30}, {"continuation-token": "\u00e9x"}, {"list-type": "7"}, {"prefix": "\0"}, {"delimiter": "x" * 5000}:
        assert status(raw(s, request(s, "GET", "/box", {"list-type": "2", **query}))) in (200, 400, 414, 431), query
    assert keys_of(s.s3, "box") == there, "something of this was stored"


def answers(s):
    """What people send can't break out of its place in an answer."""
    for what in "response-content-disposition", "response-content-type", "response-cache-control", "response-content-language", "response-expires":
        for evil in "a\r\nX-Evil: 1", "a\nX-Evil: 1", "a\0b", "\u00e9\u4e2d":
            got = check(s, what, request(s, "GET", "/box/a", {what: evil}), 200, 400)
            assert b"X-Evil" not in got.split(b"\r\n\r\n")[0].replace(b"%0D%0A", b"").replace(b"a X-Evil", b""), got
    got = raw(s, request(s, "GET", "/box/<script>&\"'", {}))
    assert status(got) == 404 and b"<script>" not in got, got
    for range_ in "bytes=-", "bytes=5-1", "bytes=99999999999999999999-", "bytes=0-99999999999999999999", "bytes=-99999999999999999999", "bytes=a-b", "x=1-2", "bytes=" + "0-1," * 1000, "bytes=-0", "bytes=\u00e9":
        got = check(s, "range " + range_[:40], request(s, "GET", "/box/a", headers={"range": range_}), 200, 206, 400, 416, 431)


def slow(s):
    """Crowds that send nothing, or a byte now and then, must not keep others out."""
    a = memory(s.process.pid)
    all, big = [], request(s, "PUT", "/box/never", body=b"x" * 10, length=1 << 40)
    for i in range(150):
        c = socket.create_connection(("127.0.0.1", s.s3_port), 5)
        c.sendall([b"", b"GET /box/a HT", big][i % 3])
        all.append(c)
    worst, end = 0, time.monotonic() + 8
    while time.monotonic() < end:
        t = time.monotonic()
        assert code_of(lambda: s.s3.head_object(Bucket="box", Key="a")) is None, "slow senders keep others out"
        worst = max(worst, time.monotonic() - t)
        for c in all[2::3]:
            try:
                c.send(b"x")
            except OSError:
                pass
        time.sleep(.3)
    more = memory(s.process.pid) - a
    [c.close() for c in all]
    assert worst < 2, f"another had to wait {worst:.1f} s"
    assert more < 200, f"150 slow senders take {more:.0f} MB"
    # who asks for much and reads nothing
    s.s3.put_object(Bucket="box", Key="big", Body=bytes(50 << 20))
    a, all = memory(s.process.pid), []
    for _ in range(100):
        c = socket.create_connection(("127.0.0.1", s.s3_port), 5)
        c.sendall(request(s, "GET", "/box/big"))
        all.append(c)
    time.sleep(3)
    assert code_of(lambda: s.s3.head_object(Bucket="box", Key="a")) is None
    more = memory(s.process.pid) - a
    [c.close() for c in all]
    assert more < 400, f"100 readers that don't read take {more:.0f} MB"
    s.s3.delete_object(Bucket="box", Key="big")


def noise(s, until, seed):
    """Good requests with random changes."""
    r = random.Random(seed)
    while time.monotonic() < until:
        path = r.choice(["/box/a", "/box", "/", "/box/noise", "/none/x"])
        query = {k: r.choice(["", "1", "2", "\u00e9", "x" * r.randrange(100), "0" * 24]) for k in r.sample(["uploads", "uploadId", "partNumber", "delete", "list-type", "prefix", "delimiter", "marker", "cors", "acl", "tagging", "versioning", "location", "max-keys", "continuation-token", "encoding-type", "x"], r.choice([0, 0, 1, 2, 3]))}
        heads_ = {k: r.choice(["", "*", "/box/a", "bytes=0-1", '"x"', "Wed, 21 Oct 2015 07:28:00 GMT", "\u00e9", "0"]) for k in r.sample(["range", "if-match", "if-none-match", "if-modified-since", "x-amz-copy-source", "x-amz-copy-source-range", "x-amz-metadata-directive", "x-amz-meta-a", "content-type", "origin", "x-amz-checksum-mode", "expires"], r.choice([0, 0, 1, 2]))}
        body = r.choice([b"", b"x", r.randbytes(3000), b"<Delete><Object><Key>noise</Key></Object></Delete>", b"5\r\nhello\r\n0\r\n\r\n"])
        # (what isn't Latin-1 goes as UTF-8, as programs send it)
        data = bytearray(request(s, r.choice(["GET", "HEAD", "PUT", "POST", "DELETE", "OPTIONS"]), path, query, heads_, body, r.choice(["UNSIGNED-PAYLOAD", sha(body), "STREAMING-UNSIGNED-PAYLOAD-TRAILER", "STREAMING-AWS4-HMAC-SHA256-PAYLOAD"])))
        for _ in range(r.choice([0, 0, 1, 1, 3, 20])):
            i = r.randrange(len(data))
            how = r.random()
            if how < .5:
                data[i] = r.randrange(256)
            elif how < .75:
                del data[i:i + r.randrange(1, 40)]
            else:
                data[i:i] = r.choice([b"\0", b"\r\n", b"%", b"\xff", b"9" * 30, bytes(data[i:i + 50])])
            if not data:
                break
        got = raw(s, bytes(data), 30)
        assert status(got) in (0, *range(200, 208), 304, *range(400, 502), 503, 505), (bytes(data[:600]), got[:400])


with Server() as s:
    WHO = secret(s)
    SECRET = WHO[1]
    s.s3.create_bucket(Bucket="box")
    s.s3.put_object(Bucket="box", Key="a", Body=b"hello")
    failed = []
    def run(f, *a):
        """Goes on after a failure, so that one run tells of all."""
        try:
            f(*a)
        except Exception as e:
            failed.append(f"{getattr(f, '__name__', f)}: {type(e).__name__} {e}")
            print("FAILED", failed[-1][:1500], flush=True)
        if s.process.poll() is not None:
            sys.exit(f"the server fell in {f.__name__}: {open(s.log.name).read()[-2000:]}")
    for f in heads, signatures, names, bodies, answers, slow:
        run(f, s)
        print("done:", f.__name__, flush=True)
    s.s3.put_object(Bucket="box", Key="a", Body=b"hello")
    s.s3.put_object(Bucket="box", Key="stays", Body=b"hello")  # or some of the good requests could delete the bucket
    before = memory(s.process.pid)
    all = [threading.Thread(target=run, args=(noise, s, time.monotonic() + SECONDS, SEED * 10 + i)) for i in range(4)]
    [t.start() for t in all]
    [t.join() for t in all]
    more = memory(s.process.pid) - before
    s.s3.put_object(Bucket="box", Key="end", Body=b"still here")
    assert s.s3.get_object(Bucket="box", Key="end")["Body"].read() == b"still here"
    assert more < 300, f"it kept {more:.0f} MB"
    s.stop()
    log = open(s.log.name, errors="replace").read()
    assert "panicked" not in log, log[-3000:]
    assert SECRET not in log, "the secret is in the log"
    assert not failed, f"{len(failed)} parts failed"
print(f"ok: {PROBES[0]} hostile requests")

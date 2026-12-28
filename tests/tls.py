#!/usr/bin/env python3
"""Encrypted connections: who gets in, large messages both ways, slow and broken clients, and certificate sign-in.
usage: tls.py <server binary>     needs pymongo and the openssl command"""
import atexit, os, re, shutil, socket, ssl, struct, subprocess, sys, tempfile, threading, time
import bson, pymongo

d = tempfile.mkdtemp(prefix="tls-")
f = lambda n: f"{d}/{n}"
sh = lambda *a: subprocess.run(a, check=True, capture_output=True, cwd=d)
def authority(n):
    sh("openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "30", "-keyout", f"{n}.key", "-out", f"{n}.pem", "-subj", f"/CN={n}", "-addext", "keyUsage=critical,keyCertSign,cRLSign")
def cert(n, subject, by="ca", kind=("rsa:2048",), ext="extendedKeyUsage=serverAuth,clientAuth\nsubjectAltName=DNS:localhost", days=30):
    sh("openssl", "req", "-utf8", "-newkey", *kind, "-nodes", "-keyout", f"{n}.key", "-out", f"{n}.csr", "-subj", subject)
    open(f("ext"), "w").write(ext)
    sh("openssl", "x509", "-req", "-in", f"{n}.csr", "-CA", f"{by}.pem", "-CAkey", f"{by}.key", "-CAcreateserial", "-days", str(days), "-extfile", "ext", "-out", f"{n}.crt")
    open(f(n), "w").write(open(f(f"{n}.crt")).read() + open(f(f"{n}.key")).read())
authority("ca"); authority("other")
ROLES = "extendedKeyUsage=clientAuth\n1.3.6.1.4.1.34601.2.1.1=ASN1:SET:roles\n[roles]\na=SEQUENCE:one\n[one]\nr=UTF8:readWrite\nd=UTF8:t\n"   # how MongoDB writes roles into a certificate
cert("server", "/O=Srv/CN=localhost"); cert("server2", "/O=Srv/CN=second", kind=("ec", "-pkeyopt", "ec_paramgen_curve:P-256"))
cert("holder", "/CN=holder", ext=ROLES); cert("forged", "/CN=forged", by="other", ext=ROLES); cert("old", "/CN=old", days=-1); cert("srv", "/DC=x/O=Srv/OU=db/CN=localhost")
sh("openssl", "pkcs8", "-topk8", "-in", "server.key", "-out", "locked.key", "-passout", "pass:sesame")
open(f("locked"), "w").write(open(f("server.crt")).read() + open(f("locked.key")).read())
cert("client", '/C=DE/ST=B, x/L=Köln/O=a"b\\\\c/CN=#app'); cert("stranger", "/CN=stranger", by="other")
DN = 'CN=\\#app,O=a\\"b\\\\c,L=K\\C3\\B6ln,ST=B\\, x,C=DE'

procs, bad, done = [], 0, False
def end():
    for p in procs: p.kill()
    for p in procs: p.wait()
    if done and not bad: shutil.rmtree(d, ignore_errors=True)   # else the files stay, to look into
    else: print("the files are in", d)
atexit.register(end)
def serve(*a):
    s = socket.socket(); s.bind(("127.0.0.1", 0)); port = s.getsockname()[1]; s.close()
    procs.append(subprocess.Popen([sys.argv[1], "--dbpath", f(f"db{port}"), "--port", str(port), "--tlsCertificateKeyFile", f("server"), "--tlsCAFile", f("ca.pem"), *a], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
    for _ in range(100):
        try: socket.create_connection(("127.0.0.1", port)).close(); return port
        except OSError: time.sleep(0.05)
    sys.exit("the server did not start")
def client(port, cert=None, tls=True, **k):
    if tls: k |= {"tls": True, "tlsCAFile": f("ca.pem")}
    if cert: k["tlsCertificateKeyFile"] = f(cert)
    return pymongo.MongoClient("localhost", port, directConnection=True, serverSelectionTimeoutMS=1500, **k)
def check(what, want, run):
    global bad
    try: got = run()
    except pymongo.errors.OperationFailure as e: got = e.code
    except pymongo.errors.PyMongoError as e: got = "refused"
    if got != want: bad += 1
    print("ok  " if got == want else "BAD ", what, "" if got == want else f"\n     wanted {want}\n     got    {got}")
def code(run):
    try: run(); return 0
    except pymongo.errors.OperationFailure as e: return e.code
ping = lambda c: lambda: c.admin.command("ping")["ok"]

need, prefer, lax = serve("--tlsMode", "requireTLS", "--auth"), serve("--tlsMode", "preferTLS", "--tlsAllowConnectionsWithoutCertificates"), serve("--tlsMode=requireTLS", "--tlsAllowInvalidCertificates", "--auth")
check("required: plain", "refused", ping(client(need, tls=False)))
check("required: no certificate", "refused", ping(client(need)))
check("required: a stranger's certificate", "refused", ping(client(need, "stranger")))
check("required: a good certificate", 1.0, ping(client(need, "client")))
check("preferred: plain", 1.0, ping(client(prefer, tls=False)))
check("preferred: no certificate", 1.0, ping(client(prefer)))
check("preferred: a stranger's certificate", "refused", ping(client(prefer, "stranger")))
check("invalid allowed: a stranger's certificate", 1.0, ping(client(lax, "stranger")))

def raw(port, version=None):
    c = ssl.create_default_context(cafile=f("ca.pem"))
    if version: c.minimum_version = c.maximum_version = version
    s = c.wrap_socket(socket.create_connection(("127.0.0.1", port)), server_hostname="localhost")
    s.settimeout(20)
    return s
def msg(doc, n=1):
    b = b"\0\0\0\0\0" + bson.encode(doc)
    return struct.pack("<iiii", 16 + len(b), n, 0, 2013) + b
def reply(s):
    h = b""
    while len(h) < 16: h += s.recv(16 - len(h)) or sys.exit("closed early")
    n, b = struct.unpack("<i", h[:4])[0] - 16, bytearray()
    while len(b) < n: b += s.recv(min(n - len(b), 1 << 20)) or sys.exit("closed early")
    return struct.unpack("<i", h[8:12])[0], bson.decode(bytes(b[5:]))
for v in (ssl.TLSVersion.TLSv1_2, ssl.TLSVersion.TLSv1_3):
    def one():
        s = raw(prefer, v); s.sendall(msg({"ping": 1, "$db": "admin"})); return s.version(), reply(s)[1]["ok"]
    check(v.name, (v.name.replace("_", "."), 1.0), one)

c = client(prefer).t.c
docs = [{"_id": i, "b": os.urandom(1 << 20)} for i in range(60)]
c.insert_many(docs)
check("60 MB there and back", True, lambda: list(c.find()) == docs)
def crowd():
    ok = []
    def run(k):
        x = client(prefer).t.crowd
        for i in range(200):
            x.insert_one({"_id": f"{k}-{i}", "b": bytes([k]) * (i * 97)})
            if x.find_one({"_id": f"{k}-{i}"})["b"] != bytes([k]) * (i * 97): return
        ok.append(k)
    t = [threading.Thread(target=run, args=(k,)) for k in range(12)]
    [x.start() for x in t]; [x.join() for x in t]
    return len(ok)
check("12 clients at once", 12, crowd)
def pipeline():
    s = raw(prefer)
    # answers of 1 MB each that are not read while the rest is still being sent
    threading.Thread(target=lambda: s.sendall(b"".join(msg({"find": "c", "filter": {"_id": i % 60}, "$db": "t"}, i) for i in range(100))), daemon=True).start()
    time.sleep(1)
    return [(n, r["cursor"]["firstBatch"] == [docs[n % 60]]) for n, r in (reply(s) for _ in range(100))] == [(i, True) for i in range(100)]
check("100 requests before the first answer is read", True, pipeline)
def gone():
    s = raw(prefer)
    s.sendall(msg({"aggregate": "crowd", "cursor": {}, "$db": "t", "comment": "gone", "pipeline": [{"$lookup": {"from": "crowd", "let": {"i": "$_id"}, "pipeline": [{"$match": {"$expr": {"$ne": [{"$concat": ["$_id", "$$i"]}, ""]}}}, {"$count": "n"}], "as": "x"}}, {"$count": "n"}]}))
    a = client(prefer).admin
    runs = lambda: sum(o.get("command", {}).get("comment") == "gone" for o in a.command("currentOp")["inprog"])
    time.sleep(0.5); before = runs(); s.close(); time.sleep(1.5)
    return before, runs()
check("a query ends when its client leaves", (1, 0), gone)
def noise():
    for p in [b"\x16", b"\x16\x03", b"\x16\x03\x01\xff\xff" + os.urandom(70000), b"\x16\x03\x03\x00\x05hello", os.urandom(500), b"\x16\x03\x01\x00\x00" * 1000]:
        s = socket.create_connection(("127.0.0.1", prefer)); s.sendall(p); s.close()
    for _ in range(50):
        s = raw(prefer); s.sendall(msg({"ping": 1, "$db": "admin"})[:9]); s.close()
    return client(prefer).admin.command("ping")["ok"]
check("broken handshakes and messages", 1.0, noise)

def greets(groups, *a, port=prefer):
    """How often a client that likes these groups, best first, has to greet, and the group that is taken."""
    o = subprocess.run(["openssl", "s_client", "-connect", f"127.0.0.1:{port}", "-CAfile", f("ca.pem"), "-groups", groups, "-msg", *a], stdin=subprocess.DEVNULL, capture_output=True, text=True).stdout
    return len(re.findall("^>>>.*ClientHello", o, re.M)), *re.findall("Temp Key: (?:ECDH, )?(.*?),", o)
for groups, got in [("X25519:P-256:P-384", "X25519"), ("P-256:P-384", "prime256v1"), ("P-384", "secp384r1"), ("P-384:X25519", "secp384r1"), ("X448:P-384", None), ("X25519", "X25519")]:
    for v in ("-tls1_3", "-tls1_2"):
        # nothing can be done about a guess that this server does not know
        check(f"greets once: {groups} {v}", (1 if got or v == "-tls1_2" else 2, got or "secp384r1"), lambda: greets(groups, v))
s = socket.socket(); s.bind(("127.0.0.1", 0)); page = s.getsockname()[1]; s.close(); serve("--tlsMode", "requireTLS", "--auth", "--dashboard", f"127.0.0.1:{page}"); time.sleep(0.3)
check("the dashboard: greets once", [(1, "X25519"), (1, "secp384r1")], lambda: [greets(g, port=page) for g in ("X25519:P-256:P-384", "P-384:X25519")])
def p384(cert=None):
    c = ssl.create_default_context(cafile=f("ca.pem")); c.set_ecdh_curve("secp384r1")
    if cert: c.load_cert_chain(f(cert))
    try: s = c.wrap_socket(socket.create_connection(("127.0.0.1", need)), server_hostname="localhost"); s.sendall(msg({"ping": 1, "$db": "admin"})); return reply(s)[1]["ok"]
    except (OSError, SystemExit): return "refused"
check("only secp384r1: certificates are required too", ["refused", "refused", 1.0], lambda: [p384(), p384("stranger"), p384("client")])
def greeting(version=None):
    c = ssl.create_default_context(cafile=f("ca.pem"))
    if version: c.maximum_version = version
    i, o = ssl.MemoryBIO(), ssl.MemoryBIO(); s = c.wrap_bio(i, o, server_hostname="localhost")
    try: s.do_handshake()
    except ssl.SSLWantReadError: return s, i, o, o.read()
def pieces(size):
    s, i, o, p = greeting()
    k = socket.create_connection(("127.0.0.1", prefer)); k.settimeout(20); k.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    for n in range(0, len(p), size): k.sendall(p[n:n + size]); time.sleep(0.002)
    while True:
        i.write(k.recv(65536) or sys.exit("closed early"))
        try: s.do_handshake(); break
        except ssl.SSLWantReadError: k.sendall(o.read())
    s.write(msg({"ping": 1, "$db": "admin"})); k.sendall(o.read())
    while True:
        try: return bson.decode(s.read(65536)[21:])["ok"]
        except ssl.SSLWantReadError: i.write(k.recv(65536) or sys.exit("closed early"))
check("a greeting in pieces", [1.0] * 3, lambda: [pieces(n) for n in (1, 40, 300)])
def answer(p):
    k = socket.create_connection(("127.0.0.1", prefer)); k.settimeout(20); k.sendall(p)
    return k.recv(5)[0]
check("a broken greeting gets an alert", 0x15, lambda: answer(b"\x16\3\1\0\5\1\0\0\1\0"))
def later():
    # X25519MLKEM768 is of no use to TLS 1.2, so that secp384r1 is what remains; the others mean nothing
    p = greeting(ssl.TLSVersion.TLSv1_2)[3]
    m = next(m for m in re.finditer(b"\0\x0a\0(.)\0(.)", p, re.S) if m[1][0] == m[2][0] + 2)
    return answer(p[:m.end()] + b"\x11\xec\0\x18".ljust(m[2][0], b"\x0a") + p[m.end() + m[2][0]:])
check("a post-quantum group and secp384r1 with TLS 1.2", 0x16, later)

root = client(need, "client")
root.admin.command("createUser", "root", pwd="p", roles=["root"])
root = client(need, "client", username="root", password="p")
me = lambda cert, **k: client(need, cert, authMechanism="MONGODB-X509", **k)
who = lambda c: [u["user"] for u in c.admin.command("connectionStatus")["authInfo"]["authenticatedUsers"]]
check("certificate sign-in: unknown user", 11, ping(me("client")))
check("$external users have no password", 2, lambda: root["$external"].command("createUser", DN, pwd="x", roles=[]))
check("make the user", 1.0, lambda: root["$external"].command("createUser", DN, roles=[{"role": "read", "db": "t"}])["ok"])
check("certificate sign-in", [DN], lambda: who(me("client")))
check("certificate sign-in by name", [DN], lambda: who(me("client", username=DN)))
check("another's name", 18, ping(me("client", username="CN=root")))
check("the role holds", 13, lambda: me("client").t.c.insert_one({}))
check("no password sign-in for them", 18, ping(client(need, "client", username=DN, password="x", authSource="$external", authMechanism="SCRAM-SHA-256")))
x = client(lax, "client"); x.admin.command("createUser", "root", pwd="p", roles=["root"])
client(lax, "client", username="root", password="p")["$external"].command("createUser", "CN=stranger", roles=[{"role": "root", "db": "admin"}])
check("a certificate that does not hold signs nobody in", 18, ping(client(lax, "stranger", authMechanism="MONGODB-X509")))

def seen():
    c = ssl.create_default_context(cafile=f("ca.pem")); c.load_cert_chain(f("client"))
    s = c.wrap_socket(socket.create_connection(("127.0.0.1", need)), server_hostname="localhost")
    return dict(x[0] for x in s.getpeercert()["subject"])["commonName"]
check("before the change of certificates", "localhost", seen)
os.replace(f("server2"), f("server"))
check("rotateCertificates", 1.0, lambda: root.admin.command("rotateCertificates")["ok"])
check("after it", "second", seen)
open(f("server"), "w").write("nonsense")
check("a file that does not hold", 140, lambda: root.admin.command("rotateCertificates"))
check("keeps the old one", "second", seen)

# roles inside certificates, names that members of a cluster have
check("roles in the certificate", ([], 1, 13), lambda: (lambda c: (list(c.t.c.find()), len(c.t.c.insert_one({}).inserted_id.binary) // 12, code(lambda: c.u.c.insert_one({}))))(me("holder")))
check("roles in a certificate that does not hold", 18, ping(client(lax, "forged", authMechanism="MONGODB-X509")))
def starts(*a, **files):
    """Does a server start with these options, and who can connect?"""
    a = ["--dbpath", tempfile.mkdtemp(dir=d), "--port", "0", *a]
    p = subprocess.Popen([sys.argv[1], *a], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try: p.wait(1); return False
    except subprocess.TimeoutExpired: p.kill(); return True
good = ["--tlsMode", "requireTLS", "--tlsCertificateKeyFile", f("srv"), "--tlsCAFile", f("ca.pem")]
with_key = lambda n, *a: ["--tlsMode", "requireTLS", "--tlsCertificateKeyFile", f(n), "--tlsCAFile", f("ca.pem"), *a]
open(f("empty"), "w").close()
for what, want, a in [
    ("good options", True, good), ("an expired certificate", False, with_key("old")), ("an empty list of revoked ones", False, [*good, "--tlsCRLFile", f("empty")]), ("an option given twice", False, [*good, "--tlsMode", "preferTLS"]),
    ("a locked key", True, with_key("locked", "--tlsCertificateKeyFilePassword", "sesame")), ("a locked key, a wrong password", False, with_key("locked", "--tlsCertificateKeyFilePassword", "nope")), ("a locked key, no password", False, with_key("locked")),
    ("the older names", True, ["--sslMode", "requireSSL", "--sslPEMKeyFile", f("srv"), "--sslCAFile", f("ca.pem")]), ("a protocol that does not exist", False, [*good, "--tlsDisabledProtocols", "TLS9"])]:
    check(f"start: {what}", want, lambda: starts(*a))
os.replace(f("srv"), f("server"))
steps = serve("--tlsMode", "allowTLS", "--auth", "--tlsAllowConnectionsWithoutCertificates", "--tlsCertificateKeyFilePassword", "secret")
client(steps).admin.command("createUser", "root", pwd="p", roles=["root"])
c = client(steps, username="root", password="p")
mode = lambda m: code(lambda: c.admin.command("setParameter", 1, tlsMode=m))
check("the mode becomes stricter step by step", [2, 0, 0, 2, "requireTLS"], lambda: [mode("requireTLS"), mode("preferTLS"), mode("requireTLS"), mode("allowTLS"), c.admin.command("getParameter", 1, tlsMode=1)["tlsMode"]])
check("and holds", "refused", ping(client(steps, tls=False)))
check("no password is shown", (False, True), lambda: (lambda t: ("secret" in t, "<password>" in t))(str(c.admin.command("getCmdLineOpts"))))
name = lambda n: code(lambda: c["$external"].command("createUser", n, roles=[]))
check("no user is named like a member", [2, 2, 0, 0], lambda: [name("CN=me,OU=db,O=Srv,DC=x"), name("DC=x, O=Srv, OU=db, CN=me"), name("CN=me,OU=db"), name("CN=me,OU=db,O=srv,DC=x")])
check("$external has no roles", 31, lambda: c["$external"].command("createUser", "CN=q", roles=["read"]))
check("the first user is made once only", 13, lambda: (c["$external"].command("dropAllUsersFromDatabase"), c.admin.command("dropUser", "root"), client(steps).admin.command("createUser", "x", pwd="p", roles=["root"])))
done = True
print("all good" if not bad else f"{bad} FAILED"); sys.exit(bad > 0)

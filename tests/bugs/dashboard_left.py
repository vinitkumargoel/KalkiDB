"""A dashboard command that waits is given up when its browser goes, also over TLS, where a goodbye comes before the end of the
stream: a write that waited for an fsync lock is not carried out. One whose browser stays is."""
from lab import *
import http.client, ssl

f = lambda n: f"{HOME}/{n}"
subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=localhost", "-keyout", f("key"), "-out", f("crt")], check=True, capture_output=True)
with open(f("pem"), "w") as pem:
    pem.write(open(f("key")).read() + open(f("crt")).read())
web = port()
s = Server("--dashboard", f"127.0.0.1:{web}", "--tlsMode", "preferTLS", "--tlsCertificateKeyFile", f("pem"), "--tlsCAFile", f("crt"), "--tlsAllowConnectionsWithoutCertificates")
s.c.t.c.insert_one({"_id": 0})
bad = []


def ask(i, tls, timeout):
    """Sends an insert through the dashboard."""
    more = {"context": ssl._create_unverified_context()} if tls else {}
    h = (http.client.HTTPSConnection if tls else http.client.HTTPConnection)("127.0.0.1", web, timeout=timeout, **more)
    h.request("POST", "/api/command", bson.encode({"insert": "c", "documents": [{"_id": i}], "$db": "t"}), {"Content-Type": "application/bson", "Origin": f"http{'s' if tls else ''}://127.0.0.1:{web}"})
    return h


for n, tls in ((1, False), (3, True)):
    how = "over TLS" if tls else "plain"
    s.c.admin.command("fsync", 1, lock=True)
    h = ask(n, tls, 1)
    try:
        setup(f"{how}: it did not wait: {h.getresponse().status}")
    except TimeoutError:
        pass
    if tls:
        h.sock.settimeout(1)
        try:
            h.sock.unwrap()   # says goodbye
        except (OSError, ssl.SSLError):
            pass
    h.close()
    time.sleep(1)
    s.c.admin.command("fsyncUnlock")
    time.sleep(1)
    if s.c.t.c.find_one({"_id": n}):
        bad.append(f"{how}: the write of the browser that left was carried out")
    s.c.admin.command("fsync", 1, lock=True)
    h = ask(n + 1, tls, 20)
    time.sleep(1)
    s.c.admin.command("fsyncUnlock")
    answered = h.getresponse().status
    if answered != 200 or not s.c.t.c.find_one({"_id": n + 1}):
        bad.append(f"{how}: the write of a browser that waited was lost: {answered}")
verdict(bool(bad), "; ".join(bad) or "given up when the browser goes")

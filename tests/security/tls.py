#!/usr/bin/env python3
"""Encrypted connections and certificate sign-in, on this server and on a real MongoDB with the same options and certificates.
usage: tls.py [--only text] [--show] [--binary target/release/sandpiperdb]

Every check does one thing to both servers and compares what came of it: an answer, an error code, a closed connection, a server
that doesn't start. Prints one JSON object per check and exits with 1 if one differs. Needs the Python package cryptography."""
import argparse
import concurrent.futures
import json
import os
import shutil
import signal
import socket
import ssl
import struct
import subprocess
import sys
import threading
import time
import warnings

import bson

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "../harness"))
import certs
import servers

warnings.simplefilter("ignore", DeprecationWarning)   # offering TLS 1.0 is the point
AREA, TLS, X509 = "Users and security", "TLS connections", "x.509 sign-in"
CHECKS = {}   # the options of a server: [(feature, name, function)]
STARTS = []   # (name, options)
WAIT = 6      # seconds after which a server counts as silent


class Closed(Exception):
    """The server ended the connection, or refused the handshake."""


class Link:
    """One connection. `cert`: a file with key and certificate. `versions`: lowest and highest version to offer."""
    def __init__(self, port, cert=None, plain=False, versions=None, ciphers=None, context=None, session=None, small=False):
        s = socket.create_connection(("127.0.0.1", port), WAIT)
        s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.s, self.context = s, None if plain else context or make_context(cert, versions, ciphers)
        if small:
            s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 65536)
        if not plain:
            self.s = guard(lambda: self.context.wrap_socket(s, session=session, server_hostname="localhost"))

    def send(self, db, cmd, flags=0, number=1):
        body = struct.pack("<I", flags) + b"\0" + bson.encode({**cmd, "$db": db})
        guard(lambda: self.s.sendall(struct.pack("<iiii", 16 + len(body), number, 0, 2013) + body))

    def take(self, n):
        out = bytearray()
        while len(out) < n:
            part = guard(lambda: self.s.recv(min(n - len(out), 1 << 20)))
            if not part:
                raise Closed
            out += part
        return bytes(out)

    def reply(self):
        n = struct.unpack("<i", self.take(4))[0]
        return bson.decode(self.take(n - 4)[17:])

    def ask(self, db, cmd):
        self.send(db, cmd)
        return self.reply()

    def close(self):
        self.s.close()


def guard(f):
    """Runs f with every way in which a connection can end turned into Closed."""
    try:
        return f()
    except TimeoutError:
        raise
    except (ssl.SSLError, OSError) as e:
        raise Closed(str(e)) from None


def make_context(cert=None, versions=None, ciphers=None):
    x = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    x.check_hostname, x.verify_mode = False, ssl.CERT_NONE   # the tests look at the server's certificate themselves
    if versions:
        x.set_ciphers("ALL:@SECLEVEL=0")
        x.minimum_version, x.maximum_version = versions
    if ciphers:
        x.set_ciphers(ciphers)
    if cert:
        x.load_cert_chain(cert)
    return x


def code(r):
    """What matters of a reply."""
    return "ok" if r.get("ok") == 1 else r.get("code", "error without a code")


def outcome(f):
    try:
        return f()
    except Closed:
        return "closed"
    except TimeoutError:
        return "silent"


class Server:
    """One of the two servers, as a check sees it."""
    def __init__(self, process, files):
        self.process, self.port, self.files = process, process.port, files

    def link(self, cert=None, **more):
        return Link(self.port, self.files[cert] if cert else None, **more)

    def ping(self, cert=None, **more):
        """Connects, asks for something and says how that went."""
        def go():
            k = self.link(cert, **more)
            try:
                return code(k.ask("admin", {"ping": 1}))
            finally:
                k.close()
        return outcome(go)

    def boss(self, cert="client"):
        """A connection with every right."""
        k = self.link(cert)
        sign_in(k, "boss", "pw")
        return k


def sign_in(k, user, password, db="admin"):
    """Signs a connection in with a password."""
    import wire
    w = object.__new__(wire.Wire)
    w.run = lambda cmd: k.ask(cmd["$db"], {a: b for a, b in cmd.items() if a != "$db"})
    w.close = k.close
    w.sign_in(user, password, db)


def check(name, *options, feature=TLS):
    def keep(f):
        CHECKS.setdefault(options, []).append((feature, name, f))
        return f
    return keep


# ---- options: {name} stands for the file of that name

KEY = ("--tlsCertificateKeyFile", "{server}")
CA = ("--tlsCAFile", "{ca}")
LAX, NOCERT = "--tlsAllowInvalidCertificates", "--tlsAllowConnectionsWithoutCertificates"


def mode(m, *more):
    return ("--tlsMode", m, *KEY, *more)


# ---- who may connect

CLIENTS = [None, "client", "client_ec", "client_ec384", "client_ed25519", "client_rsa4096", "client_only", "client_server_only", "client_no_usage", "client_no_hosts",
           "client_other", "client_forged", "client_self", "client_expired", "client_future", "client_revoked", "client_middle", "client_no_middle", "client_by_client",
           "client_reader", "client_member"]
VERSIONS = {"TLS 1.0": ssl.TLSVersion.TLSv1, "TLS 1.1": ssl.TLSVersion.TLSv1_1, "TLS 1.2": ssl.TLSVersion.TLSv1_2, "TLS 1.3": ssl.TLSVersion.TLSv1_3}
CONFIGS = {
    "disabled": ("--tlsMode", "disabled"),
    "allowTLS": mode("allowTLS", *CA), "preferTLS": mode("preferTLS", *CA), "requireTLS": mode("requireTLS", *CA),
    "allowTLS, certificates optional": mode("allowTLS", *CA, NOCERT),
    "requireTLS, certificates optional": mode("requireTLS", *CA, NOCERT),
    "requireTLS, bad certificates allowed": mode("requireTLS", *CA, LAX),
    "requireTLS, both allowed": mode("requireTLS", *CA, LAX, NOCERT),
    "revoked ones": mode("requireTLS", *CA, "--tlsCRLFile", "{crl}"),
    "revoked ones, bad certificates allowed": mode("requireTLS", *CA, "--tlsCRLFile", "{crl}", LAX),
    "an empty list of revoked ones": mode("requireTLS", *CA, "--tlsCRLFile", "{crl_empty}"),
    "an old list of revoked ones": mode("requireTLS", *CA, "--tlsCRLFile", "{crl_old}"),
    "another authority's list of revoked ones": mode("requireTLS", *CA, "--tlsCRLFile", "{crl_other}"),
    "two authorities": mode("requireTLS", "--tlsCAFile", "{both_ca}"),
    "an authority in between": ("--tlsMode", "requireTLS", "--tlsCertificateKeyFile", "{server_middle}", *CA),
    "elliptic curve key": ("--tlsMode", "requireTLS", "--tlsCertificateKeyFile", "{server_ec}", *CA),
}
for title, options in CONFIGS.items():
    check(f"{title}: plain", *options)(lambda s: s.ping(plain=True))
    for who in CLIENTS:
        label = (who or "no certificate").replace("client_", "client: ")
        check(f"{title}: {label}", *options)(lambda s, who=who: s.ping(who))
    for v, n in VERSIONS.items():
        check(f"{title}: {v}", *options)(lambda s, n=n: s.ping("client", versions=(n, n)))
for off in ("TLS1_2", "TLS1_3", "TLS1_0", "TLS1_1", "none", "TLS1_0,TLS1_1", "TLS1_0,TLS1_1,TLS1_2"):
    for v, n in VERSIONS.items():
        check(f"without {off}: {v}", *mode("requireTLS", *CA, "--tlsDisabledProtocols", off))(lambda s, n=n: s.ping("client", versions=(n, n)))

MAIN = mode("preferTLS", *CA, NOCERT)


def agreed(s, **more):
    k = s.link("client", **more)
    k.ask("admin", {"ping": 1})
    return k.s.version()


check("newest version is chosen", *MAIN)(agreed)
for cipher in ("ECDHE-RSA-AES256-GCM-SHA384", "ECDHE-RSA-AES128-GCM-SHA256", "ECDHE-RSA-CHACHA20-POLY1305"):
    check(f"cipher {cipher}", *MAIN)(lambda s, c=cipher: s.ping("client", versions=(ssl.TLSVersion.TLSv1_2,) * 2, ciphers=c))
check("no cipher in common", *MAIN)(lambda s: s.ping("client", versions=(ssl.TLSVersion.TLSv1_2,) * 2, ciphers="ECDHE-ECDSA-AES128-GCM-SHA256"))


@check("the certificate that the server shows", *MAIN)
def shown(s):
    from cryptography import x509
    c = x509.load_der_x509_certificate(s.link().s.getpeercert(True))
    return c.subject.rfc4514_string(), c.issuer.rfc4514_string()


@check("the whole chain is sent", *CONFIGS["an authority in between"])
def chain(s):
    x = make_context(s.files["client"])
    x.verify_mode, x.check_hostname = ssl.CERT_REQUIRED, True
    x.load_verify_locations(s.files["ca"])
    k = s.link(context=x)
    return code(k.ask("admin", {"ping": 1}))


@check("a client that checks everything", *MAIN)
def strict(s):
    x = ssl.create_default_context(cafile=s.files["ca"])
    return s.ping(context=x)


# ---- data over an encrypted connection

for v in ("TLS 1.2", "TLS 1.3"):
    n = VERSIONS[v]

    @check(f"documents of every size there and back, {v}", *MAIN)
    def sizes(s, n=n):
        k, out = s.link("client", versions=(n, n)), []
        k.ask("t", {"drop": "sizes"})
        for size in (0, 1, 100, 16000, 16383, 16384, 16385, 32768, 65535, 65536, 1 << 20, 16 * 1024 * 1024 - 100):
            body = os.urandom(size)
            r = k.ask("t", {"insert": "sizes", "documents": [{"_id": size, "b": body}]})
            back = k.ask("t", {"find": "sizes", "filter": {"_id": size}})["cursor"]["firstBatch"]
            out.append((size, code(r), len(back) == 1 and back[0]["b"] == body))
        return out

    @check(f"a message in pieces of one byte, {v}", *MAIN)
    def pieces(s, n=n):
        k = s.link("client", versions=(n, n))
        body = b"\0" * 5 + bson.encode({"ping": 1, "$db": "admin"})
        for b in struct.pack("<iiii", 16 + len(body), 1, 0, 2013) + body:
            k.s.sendall(bytes([b]))
        return code(k.reply())

    @check(f"100 commands before the first answer is read, {v}", *MAIN)
    def ahead(s, n=n):
        k = s.link("client", versions=(n, n))
        for i in range(100):
            k.send("admin", {"ping": 1} if i % 7 else {"nope": 1}, number=i)
        return [code(k.reply()) for _ in range(100)]

    @check(f"messages without an answer, {v}", *MAIN)
    def silent(s, n=n):
        k = s.link("client", versions=(n, n))
        k.ask("t", {"drop": "quiet"})
        for i in range(50):
            k.send("t", {"insert": "quiet", "documents": [{"_id": i}], "writeConcern": {"w": 0}}, flags=2)
        return k.ask("t", {"count": "quiet"})["n"]

    @check(f"a slow reader of a large answer, {v}", *MAIN)
    def slow(s, n=n):
        k = s.link("client", versions=(n, n), small=True)
        k.ask("t", {"drop": "slow"})
        for i in range(12):
            k.ask("t", {"insert": "slow", "documents": [{"_id": i, "b": bytes(1 << 20)}]})
        k.send("t", {"find": "slow"})
        time.sleep(.5)
        return s.ping("client"), len(k.reply()["cursor"]["firstBatch"])

    @check(f"a session that is taken up again, {v}", *MAIN)
    def again(s, n=n):
        x = make_context(None, (n, n))
        k = s.link(context=x)
        k.ask("admin", {"ping": 1})
        old = k.s.session
        k.close()
        return s.ping(context=x, session=old)


@check("half of the connection closed", *MAIN)
def half(s):
    k = s.link("client")
    k.send("admin", {"ping": 1})
    raw = k.s
    raw.sock_shutdown(socket.SHUT_WR) if hasattr(raw, "sock_shutdown") else socket.socket.shutdown(raw, socket.SHUT_WR)
    return s.ping("client")


@check("30 clients at once", *MAIN)
def many(s):
    def one(i):
        k = s.link("client")
        r = [code(k.ask("t", {"insert": "many", "documents": [{"i": i, "n": n}]})) for n in range(20)]
        k.close()
        return r
    s.link().ask("t", {"drop": "many"})
    with concurrent.futures.ThreadPoolExecutor(30) as pool:
        all(pool.map(one, range(30)))
    return s.link().ask("t", {"count": "many"})["n"]


@check("plain and encrypted clients see the same data", *MAIN)
def both(s):
    a, b = s.link("client"), s.link(plain=True)
    a.ask("t", {"drop": "both"})
    a.ask("t", {"insert": "both", "documents": [{"_id": 1}]})
    b.ask("t", {"insert": "both", "documents": [{"_id": 2}]})
    return a.ask("t", {"count": "both"})["n"], b.ask("t", {"count": "both"})["n"]


@check("serverStatus counts connections by version", *MAIN)
def counted(s):
    k = s.link("client")
    read = lambda: {v: int(n) for v, n in k.ask("admin", {"serverStatus": 1})["transportSecurity"].items()}
    before = read()
    for v, n in VERSIONS.items():
        for _ in range(3):
            s.ping("client", versions=(n, n))
    after = read()
    return {v: after[v] - before[v] for v in after}


@check("serverStatus shows the certificate", *MAIN)
def status(s):
    x = s.link("client").ask("admin", {"serverStatus": 1})["security"]
    return {k: str(v) for k, v in x.items() if k.startswith("SSL")}


# ---- hostile and broken handshakes

def raw(s, data, wait=.6):
    """Sends bytes to the port. Says whether the server closes, answers or waits for more."""
    with socket.create_connection(("127.0.0.1", s.port), WAIT) as k:
        k.settimeout(wait)
        answered = ""
        try:
            for part in data if isinstance(data, list) else [data]:
                k.sendall(part)
            while True:
                got = k.recv(65536)
                if not got:
                    return "closed"
                answered = "answers, then "
        except TimeoutError:
            return answered + "waits"
        except OSError:
            return "closed"


def noise(r):
    """For bytes that no client sends, closing at once and waiting for the rest are equally right. An answer is not."""
    return "no answer" if r in ("closed", "waits") else r


def client_hello():
    """The first bytes that a client sends."""
    a, b = ssl.MemoryBIO(), ssl.MemoryBIO()
    x = make_context().wrap_bio(a, b, server_hostname="localhost")
    try:
        x.do_handshake()
    except ssl.SSLWantReadError:
        pass
    return b.read()


HELLO = client_hello()
STRICT = mode("requireTLS", *CA, NOCERT)
PLAIN = b"\0" * 5 + bson.encode({"ping": 1, "$db": "admin"})
PLAIN = struct.pack("<iiii", 16 + len(PLAIN), 1, 0, 2013) + PLAIN
BROKEN = {
    "random bytes": bytes(range(200, 256)) * 20, "a web request": b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n", "a plain command": PLAIN,
    "a type of record that does not exist": b"\x99" + HELLO[1:], "application data first": b"\x17\x03\x03\x00\x20" + b"x" * 32, "an alert first": b"\x15\x03\x03\x00\x02\x02\x28",
    "a record that is too long": b"\x16\x03\x01\xff\xff" + HELLO[5:] + bytes(65535), "a record without content": b"\x16\x03\x01\x00\x00", "a hello of zeros": b"\x16\x03\x01\x02\x00" + bytes(512),
    "a hello with a length beyond it": HELLO[:6] + b"\xff\xff\xff" + HELLO[9:] + bytes(9000), "version 2 hello": b"\x80\x2e\x01\x00\x02\x00\x15\x00\x00\x00\x10" + bytes(37),
    "version 9": b"\x16\x09\x09" + HELLO[3:9] + b"\x09\x09" + HELLO[11:], "a hello, then noise": HELLO + b"\xee" * 500, "the hello twice": HELLO + HELLO, "a hello cut short": HELLO[:-20],
    "two bytes": HELLO[:2], "nothing but the head of a record": HELLO[:5], "a hello byte by byte": [HELLO[i:i + 1] for i in range(len(HELLO))],
    "50 empty records": b"\x16\x03\x01\x00\x00" * 50, "warnings without end": b"\x15\x03\x01\x00\x02\x01\x00" * 500,
}
for title, data in BROKEN.items():
    for label, options in (("requireTLS", STRICT), ("preferTLS", MAIN)):
        exact = title in ("a plain command", "a web request")   # sent by mistake rather than by malice: the client should learn at once
        check(f"{label}: {title}", *options)(lambda s, d=data, e=exact: (raw(s, d) if e else noise(raw(s, d)), s.ping()))


@check("handshakes that are left open don't hold up others", *STRICT)
def left_open(s):
    held = []
    for i in range(200):
        k = socket.create_connection(("127.0.0.1", s.port), WAIT)
        k.sendall(HELLO[:i % len(HELLO)])
        held.append(k)
    start = time.time()
    r = [s.ping() for _ in range(5)]
    quick = time.time() - start < 3
    for k in held:
        k.close()
    return r, quick, s.ping()


@check("200 clients that leave in the middle", *STRICT)
def leave(s):
    for i in range(200):
        with socket.create_connection(("127.0.0.1", s.port), WAIT) as k:
            k.sendall(HELLO[:i * 3])
            if i % 2:
                k.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
    return s.ping()


@check("encrypted data that was changed on the way", *STRICT)
def changed(s):
    a, b = ssl.MemoryBIO(), ssl.MemoryBIO()
    x = make_context().wrap_bio(a, b, server_hostname="localhost")
    with socket.create_connection(("127.0.0.1", s.port), WAIT) as k:
        while True:
            try:
                x.do_handshake()
                k.sendall(b.read())
                break
            except ssl.SSLWantReadError:
                k.sendall(b.read())
                a.write(k.recv(65536))
        x.write(PLAIN)
        data = bytearray(b.read())
        data[-1] ^= 1
        k.sendall(data)
        try:
            while True:
                got = k.recv(65536)
                if not got:
                    return "closed", s.ping()
                a.write(got)
                try:
                    return "answered " + str(len(x.read(100))), s.ping()
                except ssl.SSLWantReadError:
                    pass
        except TimeoutError:
            return "waits", s.ping()
        except (OSError, ssl.SSLError):
            return "closed", s.ping()


# ---- changing the settings while it runs

for before, after in (("allowTLS", "preferTLS"), ("preferTLS", "requireTLS"), ("allowTLS", "requireTLS"), ("requireTLS", "preferTLS"), ("preferTLS", "allowTLS"), ("preferTLS", "disabled"), ("preferTLS", "nope")):
    @check(f"from {before} to {after} while it runs", *mode(before, *CA, NOCERT, "--maxConns", "900"))
    def switch(s, before=before, after=after):
        k = s.link()
        r = k.ask("admin", {"setParameter": 1, "tlsMode": after})
        now = k.ask("admin", {"getParameter": 1, "tlsMode": 1}).get("tlsMode")
        out = code(r), now, s.ping(plain=True), s.ping(), code(k.ask("admin", {"ping": 1}))
        restart(s)
        return out


def restart(s):
    s.process.restart("clean")


@check("getCmdLineOpts shows the options", *MAIN)
def shown_options(s):
    x = s.link().ask("admin", {"getCmdLineOpts": 1})["parsed"]["net"]["tls"]
    return {k: os.path.basename(v) if isinstance(v, str) else v for k, v in x.items()}


# ---- changing the certificates while it runs

ROTATE = ("--tlsMode", "preferTLS", "--tlsCertificateKeyFile", "{own_server}", "--tlsCAFile", "{own_ca}", "--tlsCRLFile", "{own_crl}", NOCERT)
NEW = {"another certificate": {"server": "server_next"}, "an elliptic curve key": {"server": "server_ec"}, "another authority": {"ca": "other_ca"}, "another list of revoked ones": {"crl": "crl"},
       "nothing": {}, "a key that does not match": {"server": "server_wrong_key"}, "no key": {"server": "server_no_key"}, "garbage": {"server": "garbage"}, "an empty file": {"server": "empty"},
       "an expired one": {"server": "server_expired"}, "a locked key": {"server": "server_locked"}, "an authority of garbage": {"ca": "garbage"}, "a list of revoked ones that is garbage": {"crl": "garbage"},
       "a file that is gone": {"server": None}, "a server by another authority": {"server": "client_other"}}
for title, files in NEW.items():
    @check(f"rotateCertificates to {title}", *ROTATE)
    def rotate(s, files=files):
        put(s.own, s.files, server="server", ca="ca", crl="crl_empty")
        serial = lambda: outcome(lambda: serial_of(s.link()))
        k = s.link("client")
        first = code(k.ask("admin", {"rotateCertificates": 1}))
        put(s.own, s.files, **files)
        waiting = serial(), s.ping("client"), s.ping("client_other"), s.ping("client_revoked")
        r = code(k.ask("admin", {"rotateCertificates": 1, "message": "new ones"}))
        after = serial(), s.ping("client"), s.ping("client_other"), s.ping("client_revoked"), code(k.ask("admin", {"ping": 1}))
        put(s.own, s.files, server="server", ca="ca", crl="crl_empty")
        k.ask("admin", {"rotateCertificates": 1})   # back, for the next check
        return first, waiting, r, after


def serial_of(k):
    from cryptography import x509
    return x509.load_der_x509_certificate(k.s.getpeercert(True)).serial_number


def put(own, files, **new):
    """Lays files where the server looks for its own."""
    for k, v in new.items():
        if v is None:
            os.remove(own[k])
        else:
            shutil.copyfile(files[v], own[k] + ".new")
            os.replace(own[k] + ".new", own[k])


# ---- starting

FULL = ("--tlsMode", "requireTLS")
for title, options in {
    "a key without a certificate": (*FULL, "--tlsCertificateKeyFile", "{server_no_cert}", *CA), "a certificate without a key": (*FULL, "--tlsCertificateKeyFile", "{server_no_key}", *CA),
    "a key of another certificate": (*FULL, "--tlsCertificateKeyFile", "{server_wrong_key}", *CA), "certificate before key": (*FULL, "--tlsCertificateKeyFile", "{server_cert_first}", *CA),
    "words between key and certificate": (*FULL, "--tlsCertificateKeyFile", "{server_words}", *CA), "a certificate cut short": (*FULL, "--tlsCertificateKeyFile", "{server_cut}", *CA),
    "an empty key file": (*FULL, "--tlsCertificateKeyFile", "{empty}", *CA), "a key file of garbage": (*FULL, "--tlsCertificateKeyFile", "{garbage}", *CA),
    "a key file that is not there": (*FULL, "--tlsCertificateKeyFile", "/nowhere/key.pem", *CA), "a directory as key file": (*FULL, "--tlsCertificateKeyFile", "/tmp", *CA),
    "a relative path": (*FULL, "--tlsCertificateKeyFile", "server.pem", *CA),
    "a locked key without the password": (*FULL, "--tlsCertificateKeyFile", "{server_locked}", *CA), "a locked key": (*FULL, "--tlsCertificateKeyFile", "{server_locked}", "--tlsCertificateKeyFilePassword", "open sesame", *CA),
    "a locked key and a wrong password": (*FULL, "--tlsCertificateKeyFile", "{server_locked}", "--tlsCertificateKeyFilePassword", "nope", *CA),
    "a password for a key that is not locked": (*FULL, *KEY, "--tlsCertificateKeyFilePassword", "nope", *CA),
    **{f"server certificate: {k}": (*FULL, "--tlsCertificateKeyFile", "{server_%s}" % k, *CA) for k in ("ec", "ec384", "rsa4096", "ed25519", "expired", "future", "client_only", "middle", "self", "no_name")},
    "server certificate of another authority": (*FULL, "--tlsCertificateKeyFile", "{client_other}", *CA),
    "no key file": (*FULL, *CA), "no authority": (*FULL, *KEY), "no authority, bad certificates allowed": (*FULL, *KEY, LAX), "no authority, certificates optional": (*FULL, *KEY, NOCERT),
    "an authority that is not there": (*FULL, *KEY, "--tlsCAFile", "/nowhere/ca.pem"), "an empty authority": (*FULL, *KEY, "--tlsCAFile", "{empty}"), "an authority of garbage": (*FULL, *KEY, "--tlsCAFile", "{garbage}"),
    "an authority that has expired": (*FULL, *KEY, "--tlsCAFile", "{old_ca}"), "an ordinary certificate as authority": (*FULL, *KEY, "--tlsCAFile", "{client}"), "two authorities": (*FULL, *KEY, "--tlsCAFile", "{both_ca}"),
    "a list of revoked ones": (*FULL, *KEY, *CA, "--tlsCRLFile", "{crl}"), "a list of revoked ones without a number": (*FULL, *KEY, *CA, "--tlsCRLFile", "{crl_bare}"),
    "a list of revoked ones that is not there": (*FULL, *KEY, *CA, "--tlsCRLFile", "/nowhere/crl.pem"),
    "a list of revoked ones that is garbage": (*FULL, *KEY, *CA, "--tlsCRLFile", "{garbage}"), "a list of revoked ones that is empty": (*FULL, *KEY, *CA, "--tlsCRLFile", "{empty}"),
    "a list of revoked ones without an authority": (*FULL, *KEY, "--tlsCRLFile", "{crl}"),
    "a mode that does not exist": ("--tlsMode", "sometimes", *KEY, *CA), "a mode in capitals": ("--tlsMode", "REQUIRETLS", *KEY, *CA), "an empty mode": ("--tlsMode", "", *KEY, *CA), "no mode": (*KEY, *CA), "a mode without a value": ("--tlsMode",),
    "disabled with files that are not there": ("--tlsMode", "disabled", "--tlsCertificateKeyFile", "/nowhere/key.pem"), "disabled": ("--tlsMode", "disabled"), "allowTLS without files": ("--tlsMode", "allowTLS"), "preferTLS without files": ("--tlsMode", "preferTLS"),
    "a mode twice": ("--tlsMode", "requireTLS", "--tlsMode", "preferTLS", *KEY, *CA),
    "a protocol that does not exist": (*FULL, *KEY, *CA, "--tlsDisabledProtocols", "TLS9"), "an empty list of protocols": (*FULL, *KEY, *CA, "--tlsDisabledProtocols", ""),
    "protocols with spaces": (*FULL, *KEY, *CA, "--tlsDisabledProtocols", "TLS1_0, TLS1_1"), "a protocol in small letters": (*FULL, *KEY, *CA, "--tlsDisabledProtocols", "tls1_0"),
    "every protocol disabled": (*FULL, *KEY, *CA, "--tlsDisabledProtocols", "TLS1_0,TLS1_1,TLS1_2,TLS1_3"), "a protocol twice": (*FULL, *KEY, *CA, "--tlsDisabledProtocols", "TLS1_0,TLS1_0"),
    "a protocol to log": (*FULL, *KEY, *CA, "--tlsLogVersions", "TLS1_2"), "bad host names allowed": (*FULL, *KEY, *CA, "--tlsAllowInvalidHostnames"),
    "a file for members": (*FULL, *KEY, *CA, "--tlsClusterFile", "{server_next}"), "an authority for members": (*FULL, *KEY, *CA, "--tlsClusterCAFile", "{other_ca}"),
    "approved methods only": (*FULL, *KEY, *CA, "--tlsFIPSMode"), "the older option names": ("--sslMode", "requireSSL", "--sslPEMKeyFile", "{server}", "--sslCAFile", "{ca}"),
    "certificate from the store of the system": (*FULL, "--tlsCertificateSelector", "subject=x", *CA), "the authorities of the system": (*FULL, *KEY, "--setParameter", "tlsUseSystemCA=true"),
    "both ways to sign in": (*FULL, *KEY, *CA, "--auth", "--setParameter", "authenticationMechanisms=MONGODB-X509,SCRAM-SHA-256"),
}.items():
    STARTS.append((title, options))


# ---- signing in with a certificate

AUTH = mode("preferTLS", *CA, NOCERT, "--auth")
AUTH_LAX = mode("requireTLS", *CA, NOCERT, LAX, "--auth")
AUTH_ONLY = mode("requireTLS", *CA, "--auth", "--setParameter", "authenticationMechanisms=MONGODB-X509")
AUTH_SHORT = mode("requireTLS", *CA, NOCERT, "--auth", "--setParameter", "authenticationMechanisms=SCRAM-SHA-256")
CLIENT = "CN=client,OU=one,O=people"
ROLE = [{"role": "readWrite", "db": "t"}]


def person(name, *options):
    return check(name, *(options or AUTH), feature=X509)


def x509_in(k, db="$external", **more):
    return k.ask(db, {"authenticate": 1, "mechanism": "MONGODB-X509", **more})


def known(s, name=CLIENT, roles=ROLE, **more):
    """Makes the user again, so that every check starts alike."""
    k = s.boss()
    k.ask("$external", {"dropUser": name})
    r = k.ask("$external", {"createUser": name, "roles": roles, **more})
    k.close()
    return code(r)


def me(k):
    i = k.ask("admin", {"connectionStatus": 1})["authInfo"]
    return sorted(u["user"] + "@" + u["db"] for u in i["authenticatedUsers"]), sorted(r["role"] + "@" + r["db"] for r in i["authenticatedUserRoles"])


@person("signs in and has the user's rights")
def signs_in(s):
    made, k = known(s), s.link("client")
    r = x509_in(k)
    return made, {a: b for a, b in r.items()}, me(k), code(k.ask("t", {"insert": "c", "documents": [{}]})), code(k.ask("u", {"insert": "c", "documents": [{}]}))


ASKS = {"with the user's name": {"user": CLIENT}, "with another name": {"user": "CN=root"}, "with an empty name": {"user": ""}, "with a name that is a number": {"user": 1}, "with null as name": {"user": None},
        "with spaces in the name": {"user": "CN=client, OU=one, O=people"}, "with the name the other way round": {"user": "O=people,OU=one,CN=client"}, "with the name in small letters": {"user": CLIENT.lower()},
        "with a password": {"pwd": "x"}, "with an option that no command knows": {"nope": 1}, "mechanism in small letters": {"mechanism": "mongodb-x509"}, "mechanism missing": {"mechanism": None}, "mechanism of passwords": {"mechanism": "SCRAM-SHA-256"},
        "mechanism that does not exist": {"mechanism": "NOPE"}, "older mechanism": {"mechanism": "MONGODB-CR", "user": "boss", "nonce": "x", "key": "y"}}
for title, more in ASKS.items():
    @person(f"asked {title}")
    def asked(s, more=more):
        known(s)
        k = s.link("client")
        return code(x509_in(k, **more)), me(k), code(k.ask("t", {"find": "c"}))
for db in ("admin", "t", "local", "config"):
    @person(f"in the database {db}")
    def elsewhere(s, db=db):
        known(s)
        k = s.link("client")
        return code(x509_in(k, db)), me(k)


@person("by the steps of saslStart")
def by_steps(s):
    known(s)
    k = s.link("client")
    r = k.ask("$external", {"saslStart": 1, "mechanism": "MONGODB-X509", "payload": b""})
    return code(r), r.get("done"), me(k)


@person("within hello")
def within(s):
    known(s)
    k = s.link("client")
    r = k.ask("admin", {"hello": 1, "speculativeAuthenticate": {"authenticate": 1, "mechanism": "MONGODB-X509", "db": "$external"}})
    return code(r), r.get("speculativeAuthenticate"), me(k)


@person("within hello, without a user")
def within_unknown(s):
    k = s.link("client_only")
    r = k.ask("admin", {"hello": 1, "speculativeAuthenticate": {"authenticate": 1, "mechanism": "MONGODB-X509", "db": "$external"}})
    return code(r), "speculativeAuthenticate" in r, me(k), code(x509_in(k))


@person("how the user may sign in")
def ways(s):
    known(s)
    k = s.link("client")
    return k.ask("admin", {"hello": 1, "saslSupportedMechs": "$external." + CLIENT}).get("saslSupportedMechs")


@person("without a certificate")
def without(s):
    known(s)
    k = s.link()
    return code(x509_in(k)), code(x509_in(k, user=CLIENT)), me(k)


@person("over a plain connection")
def plain(s):
    known(s)
    k = s.link(plain=True)
    return code(x509_in(k)), code(x509_in(k, user=CLIENT)), me(k)


for who, name in {"client_other": CLIENT, "client_forged": CLIENT, "client_self": CLIENT, "client_expired": CLIENT, "client_future": CLIENT, "client_no_middle": "CN=middle missing", "client_by_client": "CN=signed by a client",
                  "client_server_only": "CN=server only", "client_other_root": "CN=root inside", "client": CLIENT}.items():
    @person(f"bad certificates allowed: {who}", *AUTH_LAX)
    def forged(s, who=who, name=name):
        known(s, name)
        k = s.link(who)
        return code(x509_in(k)), code(x509_in(k, user=name)), me(k), code(k.ask("t", {"find": "c"}))


@person("a user that does not exist")
def nobody(s):
    k = s.link("client_only")
    return code(x509_in(k)), code(x509_in(k)), me(k)


@person("twice on one connection")
def twice(s):
    known(s)
    k = s.link("client")
    return code(x509_in(k)), code(x509_in(k)), me(k)


@person("after signing in with a password")
def after_password(s):
    known(s)
    k = s.boss()
    return code(x509_in(k)), me(k)


@person("then with a password")
def then_password(s):
    known(s)
    k = s.link("client")
    x509_in(k)
    r = k.ask("admin", {"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": b"n,,n=boss,r=abcdefghijkl"})
    return code(r), me(k)


@person("logout")
def logout(s):
    known(s)
    k = s.link("client")
    x509_in(k)
    return code(k.ask("$external", {"logout": 1})), me(k), code(k.ask("t", {"find": "c"})), code(x509_in(k)), me(k)


@person("the user is removed while connected")
def removed(s):
    known(s)
    k = s.link("client")
    x509_in(k)
    before = code(k.ask("t", {"find": "c"}))
    s.boss().ask("$external", {"dropUser": CLIENT})
    return before, code(k.ask("t", {"find": "c"})), code(x509_in(k))


@person("rights change while connected")
def changed_rights(s):
    known(s)
    k, b = s.link("client"), s.boss()
    x509_in(k)
    out = [code(k.ask("t", {"insert": "c", "documents": [{}]}))]
    b.ask("$external", {"revokeRolesFromUser": CLIENT, "roles": ROLE})
    out.append(code(k.ask("t", {"insert": "c", "documents": [{}]})))
    b.ask("$external", {"grantRolesToUser": CLIENT, "roles": [{"role": "read", "db": "t"}]})
    return [*out, code(k.ask("t", {"find": "c"})), code(k.ask("t", {"insert": "c", "documents": [{}]}))]


for title, limits in {"from here": [{"clientSource": ["127.0.0.1"]}], "from elsewhere": [{"clientSource": ["10.1.2.3"]}], "to another address": [{"serverAddress": ["10.1.2.3"]}]}.items():
    @person(f"a user who may sign in {title}")
    def limited(s, limits=limits):
        return known(s, authenticationRestrictions=limits), code(x509_in(s.link("client")))
for title, more in {"with a password": {"pwd": "x"}, "with mechanisms": {"mechanisms": ["SCRAM-SHA-256"]}, "with data of its own": {"customData": {"a": 1}}, "without roles": {"roles": []}, "with a role of $external": {"roles": ["read"]}}.items():
    @person(f"making the user {title}")
    def making(s, more=more):
        r = known(s, **more)
        k = s.link("client")
        info = s.boss().ask("$external", {"usersInfo": CLIENT}).get("users")
        return r, [{a: b for a, b in u.items() if a != "userId"} for u in info], code(x509_in(k)), me(k)


@person("a password for the user afterwards")
def password_later(s):
    known(s)
    return code(s.boss().ask("$external", {"updateUser": CLIENT, "pwd": "x"}))


@person("the server's own certificate")
def own(s):
    k = s.link("server")
    return code(x509_in(k)), me(k), code(k.ask("t", {"find": "c"})), code(k.ask("admin", {"replSetGetStatus": 1}))


for who, name in (("client_member", "CN=a member,OU=db,O=servers"), ("server_member", "CN=member two,OU=db,O=servers"), ("server", "CN=localhost,OU=db,O=servers")):
    @person(f"a user who is named like a member: {who}")
    def member(s, who=who, name=name):
        r = known(s, name)
        k = s.link(who)
        return r, code(x509_in(k)), me(k), code(k.ask("t", {"find": "c"}))


@person("roles in the certificate")
def inside(s):
    k = s.link("client_reader")
    return code(x509_in(k)), me(k), code(k.ask("t", {"find": "c"})), code(k.ask("t", {"insert": "c", "documents": [{}]})), code(k.ask("u", {"insert": "c", "documents": [{}]}))


@person("root in the certificate")
def root_inside(s):
    k = s.link("client_root")
    return code(k.ask("t", {"find": "c"})), code(x509_in(k)), me(k), code(k.ask("admin", {"usersInfo": 1}))


@person("root in a certificate of a stranger", *AUTH_LAX)
def root_forged(s):
    k = s.link("client_other_root")
    return code(x509_in(k)), me(k), code(k.ask("admin", {"usersInfo": 1}))


def told(s, who):
    """The name in a certificate."""
    from cryptography import x509
    with open(s.files[who], "rb") as f:
        return x509.load_pem_x509_certificate(f.read()).subject


def spelled(name):
    """A certificate's name as MongoDB writes it: RFC 2253, from last to first, bytes beyond ASCII in hexadecimal."""
    short = {"commonName": "CN", "organizationName": "O", "organizationalUnitName": "OU", "countryName": "C", "localityName": "L", "stateOrProvinceName": "ST", "emailAddress": "emailAddress"}
    def escape(v):
        out = "".join("\\" + c if c in ',+"\\<>;' else c if c < "\x80" else "".join(f"\\{b:02X}" for b in c.encode()) for c in v)
        out = "\\" + out if out[:1] in ("#", " ") else out
        return out[:-1] + "\\ " if out.endswith(" ") and not out.endswith("\\ ") else out
    return ",".join(f"{short[a.oid._name]}={escape(a.value)}" for a in reversed(list(name)))


NAMES = ["comma", "plus", "quote", "backslash", "angle", "hash", "spaces", "accents", "chinese", "equals", "emoji", "long", "slash", "order", "email"]
for n in NAMES:
    @person(f"unusual name: {n}")
    def unusual(s, n=n):
        name = spelled(told(s, "name_" + n))
        r = known(s, name)
        k = s.link("name_" + n)
        return r, code(x509_in(k)), code(x509_in(k, user=name)), me(k)

for who in ("client_ec", "client_ed25519", "client_middle", "client_no_usage"):
    @person(f"certificate: {who}")
    def kinds(s, who=who):
        r = known(s, spelled(told(s, who)))
        k = s.link(who)
        return r, code(x509_in(k)), me(k)


@person("only certificates count", *AUTH_ONLY)
def only(s):
    k = s.link("client")
    r = k.ask("admin", {"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": b"n,,n=boss,r=abcdefghijkl"})
    return code(r), code(x509_in(k)), code(k.ask("admin", {"usersInfo": 1}))


@person("certificates are not a way to sign in", *AUTH_SHORT)
def switched_off(s):
    known(s)
    k = s.link("client")
    return code(x509_in(k)), me(k)


@person("20 people at once")
def crowd(s):
    known(s)

    def one(i):
        k = s.link("client")
        r = code(x509_in(k)), code(k.ask("t", {"find": "c"}))
        k.close()
        return r
    with concurrent.futures.ThreadPoolExecutor(20) as pool:
        return sorted(set(pool.map(one, range(100))))


# ---- running

class Runner:
    def __init__(self, binary):
        self.lab = servers.Lab(binary)
        self.binary, self.certs, self.lock = binary, certs.everything(self.lab.home + "/tls"), threading.Lock()

    def fill(self, options, own):
        files = {**self.certs.files, **{"own_" + k: v for k, v in own.items()}}
        return [o.format(**files) if o.startswith("{") else o for o in options]

    def own_files(self, side, n):
        """Files that one server alone uses, so that a check can change them."""
        own = {k: f"{self.lab.home}/own-{side}-{n}-{k}.pem" for k in ("server", "ca", "crl")}
        put(own, self.certs.files, server="server", ca="ca", crl="crl_empty")
        return own

    def start(self, side, options, n):
        own = self.own_files(side, n)
        options = self.fill(options, own)
        if side == "ours":
            p = self.lab.add("ours", [self.binary, "--dbpath", "{data}", "--port", "{port}", *options])
        else:
            p = self.lab.mongod("mongodb", *options)
        s = Server(p, self.certs.files)
        s.own = own
        return s

    def try_start(self, side, options, n):
        """How a start with these options ends, and who can connect then."""
        try:
            s = self.start(side, options, n)
        except SystemExit:
            return "does not start"
        out = "starts", s.ping("client"), s.ping(), s.ping(plain=True)
        self.end(s)
        return out

    def end(self, s):
        """Stops a server and frees its space: a hundred of them are started."""
        s.process.stop(signal.SIGKILL)
        shutil.rmtree(s.process.home, ignore_errors=True)

    def boss(self, s):
        """The first user, made from this machine before there is any."""
        for how in ({"cert": "client"}, {"plain": True}):
            try:
                r = s.link(**how).ask("admin", {"createUser": "boss", "pwd": "pw", "roles": ["root"]})
                if code(r) == "ok":
                    return
            except (Closed, TimeoutError):
                pass

    def group(self, n, options, checks):
        """All checks of one set of options, on both servers."""
        def side(name):
            try:
                s = self.start(name, options, n)
            except SystemExit as e:
                return [f"does not start: {str(e)[-200:]}"] * len(checks)
            if "--auth" in options:
                self.boss(s)
            out = []
            for _, _, f in checks:
                try:
                    out.append(outcome(lambda: f(s)))
                except Exception as e:   # a reply without the fields that the check looks at
                    out.append(f"{type(e).__name__}: {e}")
                if s.process.proc.poll() is not None:
                    out[-1] = f"{out[-1]}, and the server is gone: {s.process.log(3)}"
                    s.process.start()
            self.end(s)
            return out
        with concurrent.futures.ThreadPoolExecutor(2) as two:
            ours, real = two.map(side, ("ours", "mongodb"))
        return [(f, name, a, b) for (f, name, _), a, b in zip(checks, ours, real)]

    def begin(self, n, title, options):
        return [(TLS, f"starting: {title}", *(self.try_start(side, options, n) for side in ("ours", "mongodb")))]


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--binary", default=os.path.join(HERE, "../../target/release/sandpiperdb"))
    p.add_argument("--only", default="", help="only checks whose name contains this text")
    p.add_argument("--show", action="store_true", help="also show the differences on stderr")
    p.add_argument("--jobs", type=int, default=4)
    args = p.parse_args()
    run, failed, count = Runner(os.path.abspath(args.binary)), 0, 0
    groups = {o: [c for c in cs if args.only in c[1]] for o, cs in CHECKS.items()}
    try:
        with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
            jobs = [pool.submit(run.group, f"g{n}", o, cs) for n, (o, cs) in enumerate(groups.items()) if cs]
            jobs += [pool.submit(run.begin, f"s{n}", t, o) for n, (t, o) in enumerate(STARTS) if args.only in "starting: " + t]
            for j in concurrent.futures.as_completed(jobs):
                for feature, name, ours, real in j.result():
                    same = repr(ours) == repr(real)
                    count, failed = count + 1, failed + (not same)
                    print(json.dumps({"id": f"tls / {name}", "area": AREA, "feature": feature, "status": "pass" if same else "fail",
                                      "detail": "" if same else f"ours: {str(ours)[:300]}, MongoDB: {str(real)[:300]}"}, ensure_ascii=False), flush=True)
                    if args.show and not same:
                        print(f"{name}\n  ours:    {str(ours)[:400]}\n  MongoDB: {str(real)[:400]}", file=sys.stderr)
    finally:
        run.lab.close()
    print(f"{count - failed} of {count} checks agree with MongoDB", file=sys.stderr)
    sys.exit(failed > 0)


if __name__ == "__main__":
    main()

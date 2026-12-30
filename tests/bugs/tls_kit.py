"""Certificates for the tests of this folder. kit(): {name: path} of an authority, a server's certificate, a client's, and one of a stranger."""
import subprocess
from lab import *

def kit():
    d = servers.folder()
    run = lambda *a: subprocess.run(["openssl", *a], cwd=d, check=True, capture_output=True)
    for ca in ("ca", "stranger_ca"):
        run("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-keyout", ca + ".key", "-out", ca, "-subj", "/CN=" + ca, "-addext", "keyUsage=critical,keyCertSign,cRLSign")
    open(d + "/ext", "w").write("subjectAltName=DNS:localhost,IP:127.0.0.1")
    for name, ca in (("server", "ca"), ("client", "ca"), ("stranger", "stranger_ca")):
        run("req", "-newkey", "rsa:2048", "-nodes", "-keyout", name + ".key", "-out", name + ".csr", "-subj", "/CN=" + name)
        run("x509", "-req", "-in", name + ".csr", "-CA", ca, "-CAkey", ca + ".key", "-CAcreateserial", "-days", "2", "-extfile", "ext", "-out", name + ".crt")
        open(f"{d}/{name}.pem", "w").write(open(f"{d}/{name}.key").read() + open(f"{d}/{name}.crt").read())
    return {n: f"{d}/{f}" for n, f in dict(ca="ca", stranger_ca="stranger_ca", server="server.pem", client="client.pem", stranger="stranger.pem").items()}

def encrypted(k):
    return ["--tlsMode", "requireTLS", "--tlsCertificateKeyFile", k["server"], "--tlsCAFile", k["ca"]]

def starts(*options, env=None):
    """The server, or None if it refuses these options."""
    s = Server(*options, start=False)
    s.env = env or {}
    return s if s.start(20) else None

def writes(s, **how):
    """Can a client that comes like this, and signs in as nobody, write a document?"""
    c = s.client(serverSelectionTimeoutMS=3000, **how)
    return not isinstance(attempt(c.t.c.insert_one, {"a": 1}), str)

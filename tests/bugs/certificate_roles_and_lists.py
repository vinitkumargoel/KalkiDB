"""The roles in a certificate count only from the addresses that they allow, and a list of revoked certificates of the old kind is told of in words that help."""
from tls_kit import *

k = kit()
d = os.path.dirname(k["ca"])
run = lambda *a: subprocess.run(["openssl", *a], cwd=d, check=True, capture_output=True)
tlv = lambda t, v: bytes([t, len(v)]) + v
role = tlv(0x31, tlv(0x30, tlv(0x0c, b"fromFar") + tlv(0x0c, b"admin")))
open(d + "/roles", "w").write("1.3.6.1.4.1.34601.2.1.1=DER:" + ":".join(f"{b:02x}" for b in role))
run("req", "-newkey", "rsa:2048", "-nodes", "-keyout", "far.key", "-out", "far.csr", "-subj", "/O=Org/OU=people/CN=far")
run("x509", "-req", "-in", "far.csr", "-CA", "ca", "-CAkey", "ca.key", "-CAcreateserial", "-days", "2", "-extfile", "roles", "-out", "far.crt")
open(d + "/far.pem", "w").write(open(d + "/far.key").read() + open(d + "/far.crt").read())

s = Server(*encrypted(k), "--auth")
tls = {"tls": True, "tlsCAFile": k["ca"], "directConnection": True, "serverSelectionTimeoutMS": 5000}
first = pymongo.MongoClient("localhost", s.port, tlsCertificateKeyFile=k["client"], **tls)
first.admin.command("createUser", "boss", pwd="pw", roles=["root"])
boss = pymongo.MongoClient("localhost", s.port, username="boss", password="pw", tlsCertificateKeyFile=k["client"], **tls)
boss.admin.command("createRole", "fromFar", roles=["root"], privileges=[], authenticationRestrictions=[{"clientSource": ["10.9.9.9"]}])
enter = lambda: attempt(lambda: pymongo.MongoClient("localhost", s.port, authMechanism="MONGODB-X509", tlsCertificateKeyFile=d + "/far.pem", **tls).admin.command("usersInfo", 1)["ok"])
bad = []
said = enter()
print("from elsewhere:", said)
if said == 1:
    bad.append("the roles count from an address that they don't allow")
boss.admin.command("updateRole", "fromFar", authenticationRestrictions=[{"clientSource": ["127.0.0.1", "::1"]}])
said = enter()
if said != 1:
    setup(f"the roles of the certificate do not count at all: {said}")

open(d + "/index", "w").close()
open(d + "/conf", "w").write("[ca]\ndefault_ca=x\n[x]\ndatabase=index\ndefault_md=sha256\ndefault_crl_days=30\n")
run("ca", "-gencrl", "-config", "conf", "-cert", "ca", "-keyfile", "ca.key", "-out", "old.crl")
t = Server(*encrypted(k), "--tlsCRLFile", d + "/old.crl", start=False)
if not t.start(20):
    print(t.log()[-400:])
    if "version 2" not in t.log():
        bad.append("what is wrong with the list is not said")
verdict(bool(bad), "; ".join(bad) if bad else "all as it should be", dead_ok=True)

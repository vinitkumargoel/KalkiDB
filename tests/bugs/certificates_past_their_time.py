"""A certificate that was taken back is refused however many lists the file holds, an authority lets nobody in once its time is over, rotateCertificates keeps what works when the new files would not, and the log says when something is about to end."""
from lab import *
from door_lab import check, done
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(servers.__file__))), "security"))
try:
    from certs import CLIENT, Certificates
except ImportError:
    skip("needs: pip install cryptography")
import shutil

k = Certificates(f"{HOME}/certificates")
k.make("ca", [("O", "x"), ("CN", "authority")], ca=True)
k.make("old", [("O", "x"), ("CN", "old authority")], ca=True, start=-60, end=-2)
k.make("other", [("O", "y"), ("CN", "authority")], ca=True)
k.make("server", [("O", "servers"), ("OU", "db"), ("CN", "localhost")], by="ca")
for name, by in (("bob", "ca"), ("eve", "ca"), ("late", "old")):
    k.make(name, [("O", "people"), ("OU", "one"), ("CN", name)], by=by, usage=(CLIENT,))
k.make("root", [("O", "people"), ("OU", "one"), ("CN", "root")], by="old", usage=(CLIENT,), roles=[("root", "admin")])
read = lambda n: open(k.files[n], "rb").read()
k.revoke("none")
k.revoke("bobs", "bob", start=-.5)
k.revoke("stale", start=-2, end=-.5)
at = lambda n: k.path(n)
k.write("lists", read("none"))
k.write("authorities", read("ca") + read("old"))
shutil.copy(k.files["server"], at("own"))

s = Server("--auth", "--shardsvr", "--replSet", "rs0", "--keyFile", k.write("key", b"k" * 40), "--tlsMode", "requireTLS", "--tlsCertificateKeyFile", at("own"), "--tlsCAFile", at("authorities"), "--tlsCRLFile", at("lists"), "--tlsAllowConnectionsWithoutCertificates", start=False)
os.chmod(at("key"), 0o600)
if not s.start():
    setup(s.log()[-1500:])
tls = dict(tls=True, tlsCAFile=at("ca.pem"), directConnection=True, serverSelectionTimeoutMS=5000)
c = pymongo.MongoClient("localhost", s.port, **tls)
c.admin.command("replSetInitiate", {"_id": "rs0", "members": [{"_id": 0, "host": f"localhost:{s.port}"}]})
until(lambda: c.admin.command("hello")["isWritablePrimary"])
c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
boss = pymongo.MongoClient("localhost", s.port, username="boss", password="pw", **tls)
for n in ("bob", "eve", "late"):
    boss["$external"].command("createUser", f"CN={n},OU=one,O=people", roles=[{"role": "readAnyDatabase", "db": "admin"}])


def enters(name):
    c = pymongo.MongoClient("localhost", s.port, authMechanism="MONGODB-X509", tlsCertificateKeyFile=k.files[name], **tls)
    return not isinstance(attempt(lambda: c.admin.command("usersInfo", 1) if name == "root" else c.t.a.find_one()), str)


rotate = lambda: attempt(boss.admin.command, "rotateCertificates")
check(enters("bob") and enters("eve"), "certificates of an authority in its time are taken")
check(not enters("late"), "one of an authority whose time is over is not")
check(not enters("root"), "nor are the roles in one")
check("an authority" in s.log() and "has ended" in s.log(), "the log says that the time of an authority is over")

k.write("lists", read("none") + read("bobs"))
rotate()
check(not enters("bob") and enters("eve"), "the newest list counts, wherever it stands in the file")
k.write("lists", read("stale") + read("bobs"))
rotate()
check(not enters("bob") and enters("eve"), "a list whose time is over doesn't keep everybody out beside a newer one")
k.write("lists", read("stale"))
said = rotate()
check(isinstance(said, str) and enters("eve"), f"rotateCertificates doesn't take a list whose time is over: {str(said)[:120]}")
k.write("lists", read("none"))

k.make("foreign", [("O", "servers"), ("OU", "db"), ("CN", "localhost")], by="other")
k.make("half", [("O", "servers"), ("OU", "db"), ("CN", "localhost")], by="ca", usage=(CLIENT,))
for n in ("foreign", "half"):
    shutil.copy(k.files[n], at("own"))
    said = rotate()
    check(isinstance(said, str) and enters("eve"), f"nor a certificate that the others would refuse ({n}): {str(said)[:120]}")
k.make("short", [("O", "servers"), ("OU", "db"), ("CN", "localhost")], by="ca", start=-20, end=1)
shutil.copy(k.files["short"], at("own"))
said = rotate()
check(not isinstance(said, str) and "ends soon" in s.log(), f"the log says that a certificate ends soon: {str(said)[:100]}")
done()

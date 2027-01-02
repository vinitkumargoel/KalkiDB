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

# which certificates an authority's file makes count, and which lists
k.make("middle", [("O", "x"), ("CN", "in between")], by="ca", ca=True)
k.make("old middle", [("O", "x"), ("CN", "under the old one")], by="old", ca=True)
k.make("short path", [("O", "x"), ("CN", "nobody below")], ca=True, depth=0)
k.make("below", [("O", "x"), ("CN", "below all the same")], by="short path", ca=True)
k.make("person", [("O", "people"), ("CN", "a person")], by="ca", usage=(CLIENT,))
for n in ("twin one", "twin two"):
    k.make(n, [("O", "x"), ("CN", "twins")], ca=True)
for name, by in (("via middle", "middle"), ("via old middle", "old middle"), ("via below", "below"), ("via person", "person"), ("of one", "twin one"), ("of two", "twin two")):
    k.make(name, [("O", "people"), ("OU", "one"), ("CN", name)], by=by, usage=(CLIENT,), chain=(by,))
k.revoke("middle gone", "middle")
k.revoke("middle's", by="middle")
k.revoke("one's", "of one", by="twin one", start=-.5)
k.revoke("two's", by="twin two", start=-.4)
k.revoke("bob gone", "bob", start=-.1)
k.revoke("to come", start=5, end=35)
only = lambda n: k.pem(n)


def among(what, authorities, lists, **want):
    """Who gets in with these files."""
    global s
    args = ["--auth", "--tlsMode", "requireTLS", "--tlsCertificateKeyFile", k.files["server"], "--tlsCAFile", k.write("these", *[only(a) for a in authorities]), "--tlsAllowConnectionsWithoutCertificates"]
    if lists:
        args += ["--tlsCRLFile", k.write("their lists", *[read(x) for x in lists])]
    s = Server(*args, start=False)
    if not s.start():
        return check(False, f"{what}: it does not start: {s.log()[-200:]}")
    c = pymongo.MongoClient("localhost", s.port, **tls)
    c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
    own = pymongo.MongoClient("localhost", s.port, username="boss", password="pw", **tls)
    for n in want:
        n = n.replace("_", " ")
        own["$external"].command("createUser", f"CN={n},OU=one,O=people", roles=[{"role": "readAnyDatabase", "db": "admin"}])
    got = {n: enters(n.replace("_", " ")) for n in want}
    check(got == want, f"{what}: {got}")
    s.kill()


among("an authority in between that was taken back", ["ca", "middle"], ["middle gone", "middle's"], via_middle=False, eve=True)
among("one below an authority whose time is over", ["ca", "old middle", "old"], [], via_old_middle=False, eve=True)
among("one below an authority that may have none below", ["ca", "short path"], [], via_below=False, eve=True)
among("a certificate that is no authority", ["ca", "person"], [], via_person=False, eve=True)
among("two authorities of one name", ["ca", "twin one", "twin two"], ["none", "one's", "two's"], of_one=False, of_two=True, eve=True)
among("a list from the future beside one of today", ["ca"], ["bob gone", "to come"], bob=False, eve=True)

# authorities that are told apart by their keys, though they have one name
for n in ("first root", "second root"):
    k.make(n, [("O", "x"), ("CN", "the root")], ca=True)
k.make("under first", [("O", "x"), ("CN", "issues")], by="first root", ca=True)
k.make("also first", [("O", "x"), ("CN", "issues")], by="first root", ca=True)
for name, by in (("via first", "under first"), ("gone first", "under first"), ("via also", "also first")):
    k.make(name, [("O", "people"), ("OU", "one"), ("CN", name)], by=by, usage=(CLIENT,), chain=(by,))
k.revoke("root's", by="first root")
k.revoke("first's", "gone first", by="under first", start=-.5)
k.revoke("also's", by="also first", start=-.4)
among("one below a root whose key was replaced", ["ca", "second root", "under first"], [], via_first=False, eve=True)
among("one below an authority without its root", ["ca", "under first"], [], via_first=False, eve=True)
among("a list each for two authorities of one name", ["ca", "first root", "under first", "also first"], ["none", "root's", "first's", "also's"], via_first=True, gone_first=False, via_also=True, eve=True)
among("the same the other way round", ["ca", "first root", "also first", "under first"], ["also's", "first's", "root's", "none"], via_first=True, gone_first=False, via_also=True, eve=True)

# a server that starts when the only authority for clients is past its time lets in whoever needs no certificate
s = Server("--auth", "--tlsMode", "requireTLS", "--tlsCertificateKeyFile", k.files["server"], "--tlsCAFile", k.files["old"], "--tlsAllowConnectionsWithoutCertificates", start=False)
up = s.start()
check(up, f"it starts with an authority for clients whose time is over: {s.log()[-200:] if not up else ''}")
if up:
    said = attempt(pymongo.MongoClient("localhost", s.port, **tls).admin.command, "ping")
    check(not isinstance(said, str) and not enters("late"), f"and lets in only those without a certificate: {str(said)[:100]}")
done()

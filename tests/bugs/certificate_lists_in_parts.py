"""Lists of revoked certificates count for what they are about, and none in the file is passed over. An authority speaks only for the names that it may, and a key with a new password is taken without a restart."""
from door_lab import check, done
from lab import *
from cryptography import x509
from certs import Certificates, subject

K = Certificates(servers.folder())
AT = "http://lists.test/1"
place = (x509.CRLDistributionPoints([x509.DistributionPoint([x509.UniformResourceIdentifier(AT)], None, None, None)]), False)
K.make("ca", [("O", "Org"), ("CN", "ca")], ca=True)
K.make("server", [("O", "Org"), ("CN", "server")], "ca")
for n in ("good", "gone"):
    K.make(n, [("O", "Org"), ("CN", n)], "ca")
K.make("gone_there", [("O", "Org"), ("CN", "gone_there")], "ca", more=[place])
K.make("good_there", [("O", "Org"), ("CN", "good_there")], "ca", more=[place])
# one that may only speak for a part of the names
part = x509.NameConstraints([x509.DNSName("guests.test")], None)
K.make("guests", [("O", "Guests"), ("CN", "guests")], "ca", ca=True, more=[(part, True)])
K.make("guest", [("O", "Guests"), ("CN", "one.guests.test")], "guests", hosts=())
K.make("posing", [("O", "Org"), ("CN", "boss.org.test")], "guests", hosts=())
read = lambda n: open(K.files[n], "rb").read()
K.revoke("none", start=-3)
K.revoke("full", "gone", "gone_there", start=-2)
K.revoke("there", place=AT, start=-1)
K.revoke("there_gone", "good_there", place=AT, start=-1)
K.revoke("guests_none", by="guests")
both = K.write("both.pem", read("ca"), read("guests"))
lists = lambda *n, glue=b"": K.write("lists.pem", *(read(x) if not glue else read(x).rstrip() for x in n), read("guests_none"))

lists("none")
words = K.path("words")
open(words, "w").write("first")
K.write("own.pem", K.key_pem("server", b"first"), K.pem("server"))
s = Server("--tlsMode", "preferTLS", "--tlsCertificateKeyFile", K.files["own"], "--tlsCertificateKeyFilePasswordFile", words, "--tlsCAFile", both, "--tlsCRLFile", K.path("lists.pem"))


def enters(n):
    c = pymongo.MongoClient("localhost", s.port, tls=True, tlsCAFile=K.files["ca"], tlsCertificateKeyFile=K.files[n], directConnection=True, serverSelectionTimeoutMS=2500)
    r = attempt(lambda: c.admin.command("ping")["ok"])
    c.close()
    return r == 1


def turn(*n, **how):
    lists(*n, **how)
    return s.run({"rotateCertificates": 1})


check(all(map(enters, ("good", "gone", "gone_there", "good_there"))), "with an empty list all enter")
check(turn("full", "there").get("ok") == 1 and enters("good") and not enters("gone"), "a later list of a part doesn't hide the whole one")
turn("full", "there_gone")
check(not enters("good_there") and not enters("gone_there"), "both lists count for who is in the part")
turn("none")
check(enters("gone"), "back to the empty list")
r = turn("none", "full", glue=b"x")
check(r.get("ok") != 1 or not enters("gone"), "a list that is joined to the one before without a new line is read")
K.write("full.pem", b"\xef\xbb\xbf" + read("full"))
r = turn("full")
check(r.get("ok") != 1 or not enters("gone"), "and one with a mark in front")
K.write("full.pem", read("full")[40:])
check(turn("none", "full").get("ok") != 1, "one that has lost its first line is an error")
turn("none")
check(enters("good") and enters("guest"), "an authority speaks for the names it may")
check(not enters("posing"), "and not for others")
open(words, "w").write("second")
K.write("own.pem", K.key_pem("server", b"second"), K.pem("server"))
r = s.run({"rotateCertificates": 1})
check(r.get("ok") == 1, f"a key with a new password is taken: {r.get('errmsg', 'ok')[:120]}")
done()

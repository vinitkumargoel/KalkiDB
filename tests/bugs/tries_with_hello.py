"""Wrong passwords that come along with hello count like all others: a connection has few of them."""
from lab import *

s = Server("--auth")
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
import base64
n = 0
w = Wire(s.port)
try:
    for i in range(30):
        r = w.run({"hello": 1, "speculativeAuthenticate": {"saslStart": 1, "mechanism": "SCRAM-SHA-256", "db": "admin", "payload": b"n,,n=boss,r=" + base64.b64encode(os.urandom(18))}})
        said = r["speculativeAuthenticate"]
        r = w.run({"saslContinue": 1, "conversationId": said["conversationId"], "payload": b"c=biws,r=" + said["payload"].decode().split(",")[0][2:].encode() + b",p=" + base64.b64encode(os.urandom(32))})
        if r.get("code") != 18:
            break
        n += 1
except (Lost, OSError, KeyError) as e:
    print("ended:", type(e).__name__)
print(n, "tries on one connection")
verdict(n > 6, f"{n} wrong passwords on one connection")

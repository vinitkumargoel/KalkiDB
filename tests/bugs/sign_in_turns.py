"""After many wrong passwords an address waits for its turn before the next one is judged, right or wrong, however many connections bring them. Who is signed in notices nothing."""
import base64
from lab import *

s = Server("--auth")
s.c.admin.command("createUser", "root", pwd="pw", roles=["root"])
me = pymongo.MongoClient("127.0.0.1", s.port, username="root", password="pw", directConnection=True)
me.admin.command("ping")
judged, N = [], 60
go = threading.Barrier(N)

def guess():
    w = Wire(s.port, 8)
    r = w.run({"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": Binary(b"n,,n=root,r=abcdef")})
    nonce = r["payload"].decode().split(",")[0][2:]
    go.wait()
    try:
        w.run({"saslContinue": 1, "conversationId": r["conversationId"], "payload": Binary(f"c=biws,r={nonce},p=".encode() + base64.b64encode(os.urandom(32)))})
        judged.append(time.time())
    except OSError:
        pass

start = time.time()
all_ = [threading.Thread(target=guess) for _ in range(N)]
[t.start() for t in all_]
slowest = 0
while any(t.is_alive() for t in all_):
    t = time.time()
    me.admin.command("ping")
    slowest = max(slowest, time.time() - t)
    time.sleep(.05)
n = sum(t < start + 6 for t in judged)
took = []
for _ in range(3):
    c = pymongo.MongoClient("127.0.0.1", s.port, username="root", password="pw", directConnection=True, serverSelectionTimeoutMS=30000)
    t = time.time()
    c.admin.command("ping")
    took.append(round(time.time() - t, 2))
    c.close()
print("then the right one took", took, "s")
print(n, "of", N, "were judged within 6 seconds; a ping took up to", round(slowest, 2), "s")
verdict(n > 20 or slowest > 2 or min(took) < .3 or max(took) > 15, f"{n} of {N} wrong passwords sent at once were judged within 6 seconds, and the right one after them in {took} s")

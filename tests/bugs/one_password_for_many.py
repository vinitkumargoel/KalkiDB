"""One password can't be tried on very many users at full speed from one address, neither on the database's port nor on the dashboard. Who has signed in there lately notices nothing, and who has not gets in too."""
import base64
from concurrent.futures import ThreadPoolExecutor
from door_lab import *

d = Doors()
me = d.c
me.admin.command("createUser", "late", pwd="pw", roles=[])


def guess(name):
    w = Wire(d.s.port, 30)
    try:
        r = w.run({"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": Binary(f"n,,n={name},r=abcdef".encode())})
        nonce = r["payload"].decode().split(",")[0][2:]
        r = w.run({"saslContinue": 1, "conversationId": r["conversationId"], "payload": Binary(f"c=biws,r={nonce},p=".encode() + base64.b64encode(os.urandom(32)))})
        return "Too many" not in r.get("errmsg", "")
    except OSError:
        return False
    finally:
        w.close()


def sign_in(name):
    c = pymongo.MongoClient("127.0.0.1", d.s.port, username=name, password="pw", directConnection=True, serverSelectionTimeoutMS=30000)
    t = time.time()
    r = attempt(c.admin.command, "ping")
    c.close()
    return r if isinstance(r, str) else round(time.time() - t, 2)


t = time.time()
with ThreadPoolExecutor(16) as p:
    first = list(p.map(guess, [f"u{i}" for i in range(120)]))
print("   the first 120 took", round(time.time() - t, 1), "s")
over, looked = threading.Event(), []

def on(n):
    i = 0
    while not over.is_set():
        i += 1
        if guess(f"v{n}-{i}"):
            looked.append(time.time())
all_ = [threading.Thread(target=on, args=(n,)) for n in range(16)]
[t.start() for t in all_]
time.sleep(1)
a = len(looked)
time.sleep(5)
n = len(looked) - a
known, late = [sign_in("boss") for _ in range(3)], sign_in("late")
over.set()
[t.join() for t in all_]
check(n <= 30, f"one address gets {n} tries in 5 s, each for another user")
check(all(isinstance(k, float) and k < 2 for k in known), f"who has signed in there lately waits for nothing: {known}")
check(isinstance(late, float), f"who has not gets in too: {late}")
t = time.time()
said = [dashboard.Web(d.dash).sign_in(f"w{i}", "no") for i in range(50)]
took = time.time() - t
check(took > 4, f"50 users on the dashboard take {took:.1f} s: {set(said)}")
t = time.time()
said = dashboard.Web(d.dash).sign_in("boss", "pw")
check(said == "ok" and time.time() - t < 2, f"and there too, who is known comes in: {said}")
done()

"""A configuration counts once a majority has it: a member's vote counts when it has the data, what an old server of a place says doesn't count for the new one, and names may change without an election."""
import signal
from lab import *
from door_lab import check, done

say = lambda s: s.log()


def config(s, change, **more):
    now = s.run({"replSetGetConfig": 1})["config"]
    now["version"] += 1
    change(now)
    r = s.run({"replSetReconfig": now, "maxTimeMS": 15000, **more}, timeout=30)
    return r if r.get("ok") == 1 else f"{r.get('code')} {r.get('errmsg')}"


def majority(s, seconds=6):
    return s.c.t.get_collection("c", write_concern=pymongo.WriteConcern("majority", wtimeout=seconds * 1000))


def with_arbiter(**settings):
    s = [Server("--replSet", "rs0") for _ in range(3)]
    members = [{"_id": i, "host": f"127.0.0.1:{m.port}", **({"arbiterOnly": True} if i == 2 else {"priority": 2 - i})} for i, m in enumerate(s)]
    s[0].ok({"replSetInitiate": {"_id": "rs0", "members": members, "settings": settings}})
    until(lambda: primary(s[0]) and s[1].run({"hello": 1}).get("secondary"), 40) or setup("no set")
    majority(s[0]).insert_one({"_id": "start"})
    return s


def votes(n):
    def change(c):
        c["members"][1].update(votes=n, priority=n)
    return change


# a member that is behind gets its vote back
a, b, x = with_arbiter()
b.kill()
print("its vote is taken:", config(a, votes(0)) is not None)
for i in range(0, 4000, 500):
    majority(a).insert_many([{"_id": j, "p": os.urandom(10000)} for j in range(i, i + 500)])
b.start()
said = []
t = threading.Thread(target=lambda: said.append(attempt(config, a, votes(1))))
t.start()
until(lambda: "its vote counts" in say(a), 30, 0)
a.kill()
t.join()
if until(lambda: primary(b), 20):
    b._c = None
    check(b.c.t.c.count_documents({}) == 4001, f"who counts has all that was confirmed: {b.c.t.c.count_documents({})} of 4001")
else:
    print("nobody took over")
for s in (b, x):
    s.kill()

# a configuration that nobody else has
a, b, x = with_arbiter(electionTimeoutMillis=20000)
for s in (b, x):
    s.p.send_signal(signal.SIGSTOP)
t = threading.Thread(target=lambda: attempt(config, a, votes(0)))
t.start()
time.sleep(1)
said = attempt(majority(a, 3).insert_one, {"_id": "alone"})
check(isinstance(said, str), f"no write is confirmed by a configuration that one member has: {str(said)[:100]}")
for s in (b, x):
    s.p.send_signal(signal.SIGCONT)
t.join()
for s in (a, b, x):
    s.kill()

# another server takes a place, and the old one goes on speaking
a, b, d = replset(3)
majority(a).insert_one({"_id": "start"})
silent = socket.create_server(("127.0.0.1", 0))   # (nobody answers there)
def moved(c):
    c["members"][1]["host"] = f"127.0.0.1:{silent.getsockname()[1]}"
print("moved:", str(config(a, moved))[:100])
time.sleep(3)
d.p.send_signal(signal.SIGSTOP)
said = attempt(majority(a, 3).insert_one, {"_id": "one of three"})
check(isinstance(said, str), f"the old server of a place doesn't confirm for the new one: {str(said)[:100]}")
d.p.send_signal(signal.SIGCONT)
silent.close()
for s in (a, b, d):
    s.kill()

# other names for all
s = replset(3)
term = s[0].run({"replSetGetStatus": 1})["term"]
def named(c):
    for m in c["members"]:
        m["host"] = m["host"].replace("127.0.0.1", "localhost")
said = config(s[0], named)
time.sleep(3)
now = s[0].run({"replSetGetStatus": 1})
check(not isinstance(said, str) and primary(s[0]) and now["term"] == term, f"other names need no election: {str(said)[:100]}, term {term}, then {now['term']}")
done()

"""Idle connections to all doors leave files and connections to those who have signed in, also where a process may have few open."""
import resource
from lab import *

at = {n: port() for n in ("dashboard", "s3", "http", "mcp", "metrics")}
s = Server("--auth", *[x for n, p in at.items() for x in ("--" + n, f"127.0.0.1:{p}")], start=False)
s.limits = {resource.RLIMIT_NOFILE: 512}
if not s.start():
    setup(s.log()[-500:])
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
enter = lambda: pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True, retryWrites=False, serverSelectionTimeoutMS=4000, connectTimeoutMS=4000)
boss = enter()
boss.t.c.insert_one({})
held, bad = [], []
for name, p in [*at.items(), ("database", s.port)]:
    for _ in range(300):
        x = socket.socket()
        x.settimeout(1)
        try:
            x.connect(("127.0.0.1", p))
            x.sendall(b"GE" if name != "database" else b"\x10\0")
            held.append(x)
        except OSError:
            x.close()
print(len(held), "connections;", len(os.listdir(f"/proc/{s.p.pid}/fd")), "files open")
for what, f in (("a new collection", lambda: boss.t.fresh.insert_one({})), ("an index", lambda: boss.t.c.create_index("a")), ("a new client", lambda: enter().t.c.find_one())):
    for _ in range(8):   # one that comes in the middle of a crowd may have to try again
        said = attempt(f)
        if "AutoReconnect" not in str(said):
            break
        time.sleep(.3)
    print(what, said)
    if isinstance(said, str) and what != "an index" or isinstance(said, str) and "Error" in said:
        bad.append(f"{what}: {said[:100]}")
[x.close() for x in held]
verdict(bool(bad), "; ".join(bad) if bad else "those who have signed in go on")

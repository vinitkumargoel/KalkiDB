"""Who may make the first user of a cluster is decided by the server that the connection came to, and the user that a router's environment names is made though a tunnel runs beside the config servers. Connections that a tunnel brings don't take the places that are kept for this machine."""
from guarded import *
from door_lab import check, done

TUNNEL = ("--proxy", "127.0.0.1")   # (stands for a tunnel on this machine)
key = ("--keyFile", key_file())


def cluster(config=(), router=(), env=None):
    c = Server("--configsvr", "--replSet", "config", *key, *config, start=False)
    if not c.start():
        setup(c.log()[-800:])
    m = member(c)
    m.admin.command("replSetInitiate", {"_id": "config", "configsvr": True, "members": [{"_id": 0, "host": f"127.0.0.1:{c.port}"}]})
    until(lambda: m.admin.command("hello")["isWritablePrimary"])
    r = Server("--configdb", f"config/127.0.0.1:{c.port}", *key, *router, start=False)
    r.env = env or {}
    return c, r, r.start(40)


c, r, up = cluster(router=TUNNEL)
if not up:
    setup(r.log()[-800:])
said = attempt(r.c.admin.command, "createUser", "x", pwd="pw", roles=["root"])
check(isinstance(said, str), f"through a router that has a tunnel beside it nobody makes the first user: {str(said)[:100]}")
c2, r2, up = cluster(config=TUNNEL, env={"KALKIDB_ROOT_USERNAME": "root", "KALKIDB_ROOT_PASSWORD": "a long password"})
check(up and not isinstance(attempt(lambda: sign(r2, pwd="a long password").admin.command("usersInfo", 1)), str), f"a router makes the user that its environment names: {r2.log()[-200:] if not up else ''}")
for s in (c, r, c2, r2):
    s.kill()

s = Server("--maxConns", "20", *TUNNEL)
held = []
for i in range(30):
    k = socket.create_connection(("127.0.0.1", s.port))
    k.sendall(f"PROXY TCP4 198.51.100.{i + 1} 127.0.0.1 4321 27017\r\n".encode() + msg(1, "admin", {"hello": 1}))
    held.append(k)
time.sleep(1)
there = []
for k in held:
    k.settimeout(2)
    try:
        there.append(bool(k.recv(100)))
    except OSError:
        there.append(False)
check(sum(there) < 20, f"{sum(there)} of 20 places are taken by connections from elsewhere")
done()

"""lab.py with rights on: a sharded cluster and a set whose members share a key file, and users of both kinds."""
import os, sys
for p in (os.environ.get("KALKIDB_BUGS"), os.path.dirname(os.path.abspath(__file__)), "/home/user/KalkiDB/tests/bugs"):
    if p and os.path.exists(os.path.join(p, "lab.py")):
        sys.path.insert(0, p)
        break
from lab import *
import lab

SECRET = "audit" * 8


def key_file():
    path = f"{HOME}/key"
    if not os.path.exists(path):
        os.makedirs(HOME, exist_ok=True)
        with open(path, "w") as f:
            f.write(SECRET)
        os.chmod(path, 0o600)
    return path


def sign(server, user="root", pwd="pw", source="admin", **more):
    return pymongo.MongoClient("127.0.0.1", server.port, username=user, password=pwd, authSource=source, directConnection=True, retryWrites=False, serverSelectionTimeoutMS=15000, socketTimeoutMS=50000, **more)


def member(server):
    """Speaks as another server of the cluster does."""
    return sign(server, "__system", SECRET, "local", authMechanism="SCRAM-SHA-256")


class Guarded(Cluster):
    """A cluster with a key file. r: root at the first router; shard(i): root of that shard alone, connected to it directly."""

    def __enter__(self):
        key = ("--keyFile", key_file())
        plain, lab.Server = lab.Server, lambda *o, **k: Server(*o, *key, **k)
        try:
            config = self._set("config", "--configsvr")
            sets = [self._set(f"s{i}", "--shardsvr") for i in range(self.n)]
            routers = [lab.Server("--configdb", f"config/127.0.0.1:{config.port}") for _ in range(self.nr)]
        finally:
            lab.Server = plain
        for i, s in enumerate(routers):
            self.servers[f"router{i}"] = s
        routers[0].c.admin.command("createUser", "root", pwd="pw", roles=["root"])
        self.r = sign(routers[0])
        for i, s in enumerate(sets):
            self.r.admin.command("addShard", f"s{i}/127.0.0.1:{s.port}")
        return self

    def user(self, name, *roles, db="admin"):
        self.r[db].command("createUser", name, pwd="pw", roles=list(roles))
        return lambda i=0: sign(self.servers[f"router{i}"], name, source=db)

    def shard(self, i=0):
        s = self.servers[f"s{i}"]
        attempt(s.c.admin.command, "createUser", "root", pwd="pw", roles=["root"])   # the first user, from this machine
        return sign(s)


def guarded_set(n):
    servers = [Server("--replSet", "rs0", "--keyFile", key_file()) for _ in range(n)]
    initiate(servers)
    servers[0].c.admin.command("createUser", "root", pwd="pw", roles=["root"])
    return servers


def wire(server, user="root", pwd="pw", source="admin"):
    """A raw connection that has signed in, so that sessions and options go out exactly as written."""
    import base64, hashlib, hmac
    w = Wire(server.port)
    mac = lambda k, m: hmac.new(k, m, hashlib.sha256).digest()
    first = f"n={user},r={base64.b64encode(os.urandom(18)).decode()}"
    r = w.ok({"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": b"n,," + first.encode(), "options": {"skipEmptyExchange": True}}, source)
    said = r["payload"].decode()
    f = dict(x.split("=", 1) for x in said.split(","))
    salted = hashlib.pbkdf2_hmac("sha256", pwd.encode(), base64.b64decode(f["s"]), int(f["i"]))
    client, last = mac(salted, b"Client Key"), f"c=biws,r={f['r']}"
    sig = mac(hashlib.sha256(client).digest(), f"{first},{said},{last}".encode())
    proof = base64.b64encode(bytes(x ^ y for x, y in zip(client, sig))).decode()
    w.ok({"saslContinue": 1, "conversationId": r["conversationId"], "payload": f"{last},p={proof}".encode()}, source)
    return w


def member_wire(server):
    return wire(server, "__system", SECRET, "local")

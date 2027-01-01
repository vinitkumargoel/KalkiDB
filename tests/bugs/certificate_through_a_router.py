"""Somebody whose certificate says which roles they have may do through a router what these roles allow, also what the config servers do for it, and nothing more."""
from tls_kit import *
from guarded import key_file

k = kit()
d = os.path.dirname(k["ca"])
run = lambda *a: subprocess.run(["openssl", *a], cwd=d, check=True, capture_output=True)
tlv = lambda t, v: bytes([t, len(v)]) + v
for name, role in (("chief", b"root"), ("low", b"readAnyDatabase")):
    x = tlv(0x31, tlv(0x30, tlv(0x0c, role) + tlv(0x0c, b"admin")))
    open(d + "/roles", "w").write("1.3.6.1.4.1.34601.2.1.1=DER:" + ":".join(f"{b:02x}" for b in x))
    run("req", "-newkey", "rsa:2048", "-nodes", "-keyout", name + ".key", "-out", name + ".csr", "-subj", f"/O=Org/OU=people/CN={name}")
    run("x509", "-req", "-in", name + ".csr", "-CA", "ca", "-CAkey", "ca.key", "-CAcreateserial", "-days", "2", "-extfile", "roles", "-out", name + ".crt")
    open(f"{d}/{name}.pem", "w").write(open(f"{d}/{name}.key").read() + open(f"{d}/{name}.crt").read())
tls = {"tls": True, "tlsCAFile": k["ca"], "directConnection": True, "serverSelectionTimeoutMS": 15000}
client = lambda s, **more: pymongo.MongoClient("localhost", s.port, **{"tlsCertificateKeyFile": k["client"], **tls, **more})
all_ = [*encrypted(k), "--keyFile", key_file()]
sets = []
for name, role in (("config", "--configsvr"), ("s0", "--shardsvr")):
    s = Server(role, "--replSet", name, *all_)
    client(s).admin.command("replSetInitiate", {"_id": name, "members": [{"_id": 0, "host": f"localhost:{s.port}"}], **({"configsvr": True} if name == "config" else {})})
    sets.append(s)
time.sleep(1)
r = Server("--configdb", f"config/localhost:{sets[0].port}", *all_)
attempt(lambda: until(lambda: not isinstance(attempt(lambda: client(r).admin.command("createUser", "root", pwd="pw", roles=["root"])), str), 20))
boss = client(r, username="root", password="pw")
if isinstance(x := attempt(lambda: boss.admin.command("addShard", f"s0/localhost:{sets[1].port}")), str):
    setup(f"no cluster: {x}")
chief, low = (client(r, authMechanism="MONGODB-X509", tlsCertificateKeyFile=f"{d}/{n}.pem") for n in ("chief", "low"))
bad = []
may = [{"listShards": 1}, {"createUser": "x", "pwd": "pw", "roles": []}, {"usersInfo": 1}, {"balancerStatus": 1}, {"enableSharding": "app"}]
for c in may:
    if isinstance(x := attempt(lambda: chief.admin.command(c)), str):
        bad.append(f"{next(iter(c))}: {x}"[:150])
    if not isinstance(attempt(lambda: low.admin.command({**c, **({"createUser": "y"} if "createUser" in c else {})})), str):
        bad.append(f"{next(iter(c))} is allowed with a role that may only read")
if isinstance(x := attempt(lambda: low.app.c.find_one()), str):
    bad.append(f"reading: {x}"[:150])
verdict(bool(bad), "; ".join(bad) or "as the roles say")

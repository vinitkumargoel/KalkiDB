"""Runs one program against KalkiDB and MongoDB 9.0.9 (one-member replica sets of their own) and shows both results side by side.
    show(f): f(client) returns a dictionary of lines."""
import os, subprocess, sys
ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "../../../.."))
sys.path.insert(0, ROOT + "/tests")
from common import servers          # noqa: E402
from harness import mongodb        # noqa: E402
KALKIDB = os.environ.get("KALKIDB", ROOT + "/target/release/kalkidb")


def start(kind, *options, port=None, folder=None):
    """A process and a client. Members are started by hand, as MongoDB needs its own loader."""
    import pymongo, time
    port = port or servers.free_port(); folder = folder or servers.folder()
    program = [KALKIDB, "--dashboard", "off"] if kind == "kalkidb" else mongodb.program("mongod")
    p = subprocess.Popen([*program, "--replSet", "rs", "--port", str(port), "--dbpath", folder, "--bind_ip", "127.0.0.1", "--setParameter", "enableTestCommands=1", *options], stdout=open(folder + ".log", "a"), stderr=subprocess.STDOUT)
    c = pymongo.MongoClient(port=port, directConnection=True, serverSelectionTimeoutMS=20000)
    try: c.admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": 0, "host": f"127.0.0.1:{port}"}]})
    except pymongo.errors.OperationFailure as e:
        if e.code != 23: raise       # it is a set already
    while not c.admin.command("hello")["isWritablePrimary"]: time.sleep(.05)
    c.close(); p.port, p.folder = port, folder
    return p, pymongo.MongoClient(port=port, replicaSet="rs", serverSelectionTimeoutMS=20000)


def show(f, *options):
    rows = []
    for kind in ("kalkidb", "mongodb"):
        p, c = start(kind, *options)
        try: rows.append(f(c))
        finally: p.kill(); p.wait()
    differ = 0
    for k in rows[0]:
        a, b = rows[0][k], rows[1].get(k); differ += a != b
        print(f"{'  ' if a == b else '!!'} {k}\n     KalkiDB: {a}\n     MongoDB: {b}")
    sys.exit(1 if differ else 0)

"""Starts an empty MongoDB 9.0.9 (port 27501) and an empty KalkiDB (27502), each a replica set of one, and stays until Ctrl-C.
python3 servers.py <kalkidb binary> [directory]      with "mongodb" as the binary both are MongoDB: a control, which must show no difference"""
import os, shutil, signal, socket, subprocess, sys, time
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../harness"))
import mongodb, pymongo


def start(name, port, program, path, extra=()):
    os.makedirs(path, exist_ok=True)
    if socket.socket().connect_ex(("127.0.0.1", port)) == 0: sys.exit(f"port {port} is taken: an older server would be tested")
    p = subprocess.Popen([*program, "--port", str(port), "--dbpath", path, "--replSet", "rs", *extra], stdout=open(f"{path}.log", "a"), stderr=subprocess.STDOUT)
    c = pymongo.MongoClient("127.0.0.1", port, directConnection=True)
    try: c.admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": 0, "host": f"127.0.0.1:{port}"}]})
    except pymongo.errors.OperationFailure as e:
        if e.code != 23: raise
    while not c.admin.command("hello")["isWritablePrimary"]: time.sleep(.05)
    return p


def ours(binary): return mongodb.program("mongod") if binary == "mongodb" else [os.path.abspath(binary)]


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
    base = sys.argv[2] if len(sys.argv) > 2 else "/tmp/electricity"
    shutil.rmtree(base, ignore_errors=True)
    extra = [] if sys.argv[1] == "mongodb" else ["--dashboard", "off"]
    running = [start("mongodb", 27501, mongodb.program("mongod"), f"{base}/mongodb"), start("kalkidb", 27502, ours(sys.argv[1]), f"{base}/kalkidb", extra)]
    print("ready", flush=True)
    try:
        for p in running: p.wait()
    finally:
        for p in running: p.terminate()

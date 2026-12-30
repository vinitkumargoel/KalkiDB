"""Starts an empty MongoDB (port 27118) and an empty KalkiDB (27119), each a replica set of one, and stays until Ctrl-C.
python3 servers.py <kalkidb binary> [directory]
With "mongodb" as the binary both are MongoDB: a control, for the tests themselves must then find no difference."""
import os, shutil, signal, socket, subprocess, sys, time
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../harness"))
import mongodb, pymongo
control = sys.argv[1] == "mongodb"; ours = mongodb.program("mongod") if control else [os.path.abspath(sys.argv[1])]; signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
base = sys.argv[2] if len(sys.argv) > 2 else "/tmp/team-chat"
shutil.rmtree(base, ignore_errors=True); running = []
for name, port, cmd in (("mongodb", 27118, mongodb.program("mongod")), ("kalkidb", 27119, ours)):
    if socket.socket().connect_ex(("127.0.0.1", port)) == 0: sys.exit(f"port {port} is taken: an older server would be tested")
    path = f"{base}/{name}"; os.makedirs(path)
    extra = ["--dashboard", "off"] if name == "kalkidb" and not control else []
    running.append(subprocess.Popen(cmd + ["--port", str(port), "--dbpath", path, "--replSet", "rs", *extra], stdout=open(f"{path}.log", "w"), stderr=subprocess.STDOUT))
    c = pymongo.MongoClient("127.0.0.1", port, directConnection=True)
    c.admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": 0, "host": f"127.0.0.1:{port}"}]})
    while not c.admin.command("hello")["isWritablePrimary"]: time.sleep(0.1)
    c.admin.command("setParameter", 1, ttlMonitorSleepSecs=1)
print("ready", flush=True)
try:
    for p in running: p.wait()
finally:
    for p in running: p.terminate()

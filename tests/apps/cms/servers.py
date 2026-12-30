#!/usr/bin/env python3
"""Starts a MongoDB 9.0.9 (27317) and a KalkiDB (27318), both empty replica sets of one member, and leaves them running.

    python3 servers.py [path to kalkidb]        python3 servers.py stop"""
import os, shutil, signal, subprocess, sys, time
HERE = os.path.dirname(os.path.abspath(__file__)); ROOT = os.path.abspath(f"{HERE}/../../..")
sys.path.append(f"{ROOT}/tests/harness")
import mongodb
from pymongo import MongoClient

CACHE = "2"
DATA = os.environ.get("DATA", "/tmp/cms"); PORTS = {"mongodb": 27317, "kalkidb": 27318}

def stop(name):
    try: pid = int(open(f"{DATA}/{name}.pid").read())
    except (OSError, ValueError): return
    try:
        os.kill(pid, signal.SIGKILL)
        for _ in range(100): os.kill(pid, 0); time.sleep(0.05)
    except ProcessLookupError: pass

def start(name, program=None, fresh=True):
    port = PORTS[name]; folder = f"{DATA}/{name}"
    if fresh: stop(name); shutil.rmtree(folder, ignore_errors=True)
    os.makedirs(folder, exist_ok=True)
    cmd = [*mongodb.program("mongod"), "--wiredTigerCacheSizeGB", CACHE] if name == "mongodb" else [program or f"{ROOT}/target/release/kalkidb", "--dashboard", "off"]
    cmd += ["--port", str(port), "--dbpath", folder, "--replSet", "rs", "--bind_ip", "127.0.0.1", "--setParameter", "ttlMonitorSleepSecs=1"]
    log = open(f"{DATA}/{name}.log", "a")
    p = subprocess.Popen(cmd, stdout=log, stderr=log, start_new_session=True)
    open(f"{DATA}/{name}.pid", "w").write(str(p.pid))
    c = MongoClient(f"mongodb://127.0.0.1:{port}/?directConnection=true", serverSelectionTimeoutMS=60000)
    try: c.admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": 0, "host": f"127.0.0.1:{port}"}]})
    except Exception as e:
        if getattr(e, "code", 0) != 23: raise
    while not c.admin.command("hello").get("isWritablePrimary"): time.sleep(0.05)
    print(name, c.server_info()["version"], f"mongodb://127.0.0.1:{port}"); c.close()

if __name__ == "__main__":
    if sys.argv[1:] == ["stop"]: [stop(n) for n in PORTS]
    else: os.makedirs(DATA, exist_ok=True); start("mongodb"); start("kalkidb", *sys.argv[1:2])

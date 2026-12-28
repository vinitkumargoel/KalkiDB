"""A document that switches languages back and forth makes a text index clear a large table each time."""
import subprocess, sys, tempfile, shutil, time, pymongo
from bson import SON


def start(port, *more):
    d = tempfile.mkdtemp(prefix="c7-", dir="/tmp")
    p = subprocess.Popen([sys.argv[1], "--dbpath", d, "--port", str(port), "--dashboard", "off", *more], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    c = pymongo.MongoClient("127.0.0.1", port, directConnection=True, serverSelectionTimeoutMS=15000, socketTimeoutMS=50000)
    if "--replSet" in more:
        try:
            c.admin.command("replSetInitiate", {"_id": "rs0", "members": [{"_id": 0, "host": f"127.0.0.1:{port}"}]})
        except pymongo.errors.OperationFailure as e:
            print("initiate:", e)
        for _ in range(100):
            if c.admin.command("hello").get("isWritablePrimary"):
                break
            time.sleep(0.1)
    c.admin.command("ping")

    def stop():
        p.kill()
        p.wait()
        shutil.rmtree(d, True)
    return c, stop


c, stop = start(31605)
took = {}
try:
    words = " ".join(f"w{i:x}" for i in range(250000))
    for name, langs in (("one language", ("french", "french")), ("alternating", ("french", "english"))):
        db = c.t
        db.a.drop()
        db.a.create_index([("$**", "text")], default_language="french")
        d = {"_id": 1, "a": words, "b": [{"language": langs[i % 2], "a": "x"} for i in range(20000)]}
        t = time.time()
        db.a.insert_one(d)
        took[name] = round(time.time() - t, 2)
        print(name, took[name], "s", flush=True)
finally:
    stop()
sys.exit(1 if took["alternating"] > took["one language"] * 1.5 + 1 else 0)

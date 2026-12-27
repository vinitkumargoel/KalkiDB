"""Expired documents must go, all of them and no others, without keeping anything else waiting.
usage: expire.py <server binary> <port>"""
import datetime, os, shutil, signal, subprocess, sys, tempfile, time
import pymongo

binary, port = sys.argv[1], int(sys.argv[2])
OLD, NEW = datetime.datetime(2020, 1, 1), datetime.datetime(2100, 1, 1)
root = tempfile.mkdtemp(prefix="expire")
bad = []

def check(what, ok, more=""):
    print("ok  " if ok else "BAD ", what, more)
    if not ok: bad.append(what)

class Server:
    def __init__(self, name, *options, member=False):
        a = ["--replSet", "r"] if member else []
        for o in ("ttlMonitorSleepSecs=1", "ttlMonitorEnabled=false", *options): a += ["--setParameter", o]
        self.p = subprocess.Popen([binary, "--port", str(port), "--dbpath", f"{root}/{name}", "--dashboard", "off", *a], stdout=open(f"{root}/{name}.log", "w"), stderr=subprocess.STDOUT)
        c = self.client(); c.admin.command("ping")
        if member:
            c.admin.command("replSetInitiate", {"_id": "r", "members": [{"_id": 0, "host": f"127.0.0.1:{port}"}]})
            until(lambda: c.admin.command("hello").get("isWritablePrimary"))
        c.close()  # what it learned of the server is out of date
        self.c = self.client(); self.d = self.c.t
    def client(self): return pymongo.MongoClient("127.0.0.1", port, directConnection=True, retryWrites=False, serverSelectionTimeoutMS=20000)
    def set(self, **values): self.c.admin.command("setParameter", 1, **values)
    def ttl(self): return self.c.admin.command("serverStatus")["metrics"]["ttl"]
    def end(self, most=10):
        """Seconds until it has stopped, or None."""
        self.c.close(); t = time.time(); self.p.send_signal(signal.SIGTERM)
        try: self.p.wait(most); return time.time() - t
        except subprocess.TimeoutExpired: self.p.kill(); self.p.wait()

def until(f, most=20):
    end = time.time() + most
    while not f():
        if time.time() > end: return False
        time.sleep(.02)
    return True
def fill(c, n, at=OLD):
    for k in range(0, n, 50000): c.insert_many([{"_id": i, "at": at, "g": i % 3, "pad": "x" * 60} for i in range(k, min(n, k + 50000))], ordered=False)

def picks():
    "which documents go"
    s = Server("picks"); d = s.d
    for n in ("plain", "partial", "off", "later"): fill(d[n], 300); d[n].insert_many([{"_id": 1000 + i, "at": NEW, "g": 0} for i in range(5)] + [{"_id": 2000, "g": 0}, {"_id": 2001, "at": "old", "g": 0}, {"_id": 2002, "at": [NEW, OLD], "g": 0}])
    d.plain.create_index("at", expireAfterSeconds=0); d.plain.create_index("g")
    d.partial.create_index("at", expireAfterSeconds=0, partialFilterExpression={"g": 1})
    d.off.create_index("at")
    d.later.create_index("at", expireAfterSeconds=2**31 - 1)
    d.create_collection("own", clusteredIndex={"key": {"_id": 1}, "unique": True}, expireAfterSeconds=1); d.own.insert_many([{"_id": OLD}, {"_id": NEW}, {"_id": 7}])
    d.create_collection("series", timeseries={"timeField": "at"}, expireAfterSeconds=1); d.series.insert_many([{"at": OLD, "v": 1}, {"at": NEW, "v": 2}])
    s.set(ttlMonitorEnabled=True); until(lambda: d.plain.count_documents({}) == 7 and s.ttl()["passes"] > 1)
    ids = lambda c: sorted(x["_id"] for x in d[c].find({}, {"_id": 1}))
    check("only the expired ones go", ids("plain") == [1000, 1001, 1002, 1003, 1004, 2000, 2001], ids("plain")[:9])
    check("a partial index expires only what is in it", len(ids("partial")) == 208)
    check("other indexes expire nothing", len(ids("off")) == len(ids("later")) == 308)
    check("a clustered collection", d.own.count_documents({}) == 2)
    check("a time series", d.series.count_documents({}) == 1)
    check("all indexes agree", all(d.command("validate", n)["valid"] for n in ("plain", "partial")))
    check("the counter of deleted documents", s.ttl()["deletedDocuments"] == 301 + 100 + 1 + 1, s.ttl())
    check("it stops", s.end() is not None)
def turns():
    "many rules, short turns, and rules that change in the middle"
    s = Server("turns", "ttlIndexDeleteTargetDocs=500"); d = s.d
    fill(d.big, 400000); d.big.create_index("at", expireAfterSeconds=0)
    for i in range(5): fill(d[f"small{i}"], 100); d[f"small{i}"].create_index("at", expireAfterSeconds=0)
    for n in ("dropped", "altered", "touched"): fill(d[n], 20000); d[n].create_index("at", expireAfterSeconds=0)
    s.set(ttlMonitorEnabled=True); left = lambda n: d[n].estimated_document_count()
    until(lambda: all(left(f"small{i}") == 0 for i in range(5)))
    check("small collections don't wait for a large one", left("big") > 0, f"{left('big')} left of the large one")
    d.dropped.drop_index("at_1"); d.command("collMod", "altered", index={"name": "at_1", "expireAfterSeconds": 2**31 - 1}); d.touched.update_many({}, {"$set": {"at": NEW}})
    n = left("dropped"), left("altered"), left("touched")
    check("(this began in the middle)", min(n) > 0, n)
    s.set(ttlMonitorEnabled=False); time.sleep(.3); b = left("big"); time.sleep(.3)
    check("switching it off ends a pass", left("big") == b > 0, b)
    s.set(ttlMonitorEnabled=True)
    check("the next pass takes the rest", until(lambda: left("big") == 0, 60))
    check("a changed rule deletes no more", (left("dropped"), left("altered"), left("touched")) == n, (left("dropped"), left("altered"), left("touched")))
    m = s.ttl(); check("rounds are counted", m["subPasses"] > m["passes"], m); s.end()
def ends():
    "a shutdown in the middle of a pass"
    s = Server("ends"); fill(s.d.big, 600000); s.d.big.create_index("at", expireAfterSeconds=0); s.set(ttlMonitorEnabled=True)
    until(lambda: s.d.big.estimated_document_count() < 595000); n = s.d.big.estimated_document_count(); t = s.end()
    check("a pass doesn't hold up the shutdown", n > 0 and t is not None and t < 2, f"{t} s with {n} left")
    s = Server("ends"); check("what is left opens again", 0 < s.d.big.estimated_document_count() <= n and s.d.command("validate", "big")["valid"]); s.end()
def held():
    "a client that left its transaction open on an expired document"
    s = Server("held", "transactionLifetimeLimitSeconds=3", member=True); c = s.d.c; fill(c, 1000); c.create_index("at", expireAfterSeconds=0)
    x = s.c.start_session(); x.start_transaction(); c.update_one({"_id": 5}, {"$set": {"g": 9}}, session=x); s.set(ttlMonitorEnabled=True)
    check("the others go", until(lambda: c.estimated_document_count() == 1, 3), c.estimated_document_count())
    check("the transaction ends after its time", until(lambda: s.c.admin.command("serverStatus")["transactions"]["currentOpen"] == 0))
    check("then its document goes", until(lambda: c.estimated_document_count() == 0))
    check("it stops", s.end() is not None)
def locked():
    "fsync with lock"
    s = Server("locked"); c = s.d.c; fill(c, 1000); s.c.admin.command("fsync", lock=True); 
    s.c.admin.command("fsyncUnlock"); c.create_index("at", expireAfterSeconds=0); s.c.admin.command("fsync", lock=True); s.set(ttlMonitorEnabled=True); time.sleep(2.5)
    check("nothing goes while writes are locked out", c.estimated_document_count() == 1000)
    s.c.admin.command("fsyncUnlock"); check("it goes on afterwards", until(lambda: c.estimated_document_count() == 0)); s.end()

try:
    for f in (picks, turns, ends, held, locked): print(f"-- {f.__doc__}"); f()
finally: shutil.rmtree(root, ignore_errors=True)
sys.exit(f"{len(bad)} failed: {bad}" if bad else print("all passed"))

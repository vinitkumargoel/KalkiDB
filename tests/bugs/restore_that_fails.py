"""A restore that fails takes away what it has made, but no collection in which somebody has changed documents meanwhile, also if there are as many as before."""
from lab import *
import datetime

s = Server()
c = s.c
c.shop.big.insert_many([{"_id": i, "text": "x" * 500} for i in range(150_000)])
c.shop.create_collection("log", capped=True, size=1 << 20)
c.shop.log.insert_many([{"_id": i} for i in range(1000)])
c.shop.create_collection("heat", timeseries={"timeField": "t"})
c.shop.heat.insert_many([{"t": datetime.datetime(2026, 1, 1 + i % 20), "v": i} for i in range(2000)])
c.shop.zz.insert_many([{"_id": i, "text": "x" * 500} for i in range(50_000)])
s.ok({"createBackup": 1, "backupDir": "backup-1"})
bad = []


def reader():
    """The process that reads the backup for our server."""
    for p in filter(str.isdigit, os.listdir("/proc")):
        try:
            if open(f"/proc/{p}/stat").read().rsplit(")", 1)[1].split()[1] == str(s.p.pid) and b"restore-stream" in open(f"/proc/{p}/cmdline", "rb").read():
                return int(p)
        except OSError:
            pass


def fails(suffix, change, at="big"):
    """A restore whose reader ends early, once `change` has been done. What is left of it."""
    said = []
    t = threading.Thread(target=lambda: said.append(attempt(c.admin.command, {"restoreBackup": 1, "backupDir": "backup-1", "suffix": suffix})))
    t.start()
    db = c["shop" + suffix]
    if not until(lambda: db[at].estimated_document_count() > 2000, 60):
        setup(f"nothing is restored: {said}")
    pid = reader()
    os.kill(pid, signal.SIGSTOP)
    time.sleep(1)
    change(db)
    os.kill(pid, signal.SIGKILL)
    t.join()
    if not isinstance(said[0], str):
        setup(f"the restore was too fast: {said}")
    left = sorted(db.list_collection_names())
    print(suffix, said[0][:100], "left:", left)
    return db, left


def update(db):
    db.big.update_one({"_id": 5}, {"$set": {"text": "mine"}})
def swap(db):
    db.big.delete_one({"_id": 5})
    db.big.insert_one({"_id": "mine"})

db, left = fails("_a", lambda db: None)
if left:
    bad.append(f"left over: {left}")
db, left = fails("_z", lambda db: None, "zz")   # (the others are complete then)
if left:
    bad.append(f"left over: {left}")
db, left = fails("_b", update)
if (db.big.find_one({"_id": 5}) or {}).get("text") != "mine":
    bad.append("an update is lost")
db, left = fails("_c", swap)
if not db.big.find_one({"_id": "mine"}):
    bad.append("an insert is lost")
verdict(bool(bad), "; ".join(bad) if bad else "only what was the restore's own is gone")

"""One snapshot read must not make the data files grow by everything that is written in the next five minutes."""
from lab import *

s = Server("--replSet", "rs0", "--oplogSize", "2")
initiate([s])
db = s.c.t


def files():
    return sum(e.stat().st_size for e in os.scandir(s.dir) if e.name.endswith(".seg")) >> 20


db.a.insert_one({"_id": 1, "n": -1})
with s.c.start_session(snapshot=True) as one:
    db.a.find_one({"_id": 1}, session=one)
    for i in range(120):
        db.a.replace_one({"_id": 1}, {"_id": 1, "n": i, "x": os.urandom(500_000)})
        if i == 6:
            time.sleep(1.5)
            early = attempt(lambda: db.a.find_one({"_id": 1}, session=one))
    until(lambda: files() < 30, 15)
    size, late = files(), attempt(lambda: db.a.find_one({"_id": 1}, session=one))
with s.c.start_session(snapshot=True) as two:
    now = db.a.find_one({"_id": 1}, session=two)["n"]
# as long as there is little to keep the snapshot is there, and once it is gone nobody gets something newer for it
right = early == {"_id": 1, "n": -1} and (late == early or "239" in str(late)) and now == 119
if right and max(e.stat().st_size for e in os.scandir(s.dir) if e.name.endswith(".seg")) >= 30 << 20:
    skip("this build's log segments are too large: one alone has more than all may have here")
verdict(size >= 30 or not right, f"{size} MB of files after 60 MB; the snapshot gave {str(early)[:60]}, then {str(late)[:90]}, a new one {now}")

"""--repairTo with a damaged catalog and a damaged note about users: no user or old password may come back, as docs/repair.md promises."""
from lab import *

s = replset(1)[0]
s.c.t.a.insert_one({})    # now, as making the collection later would leave a newer copy of the catalog
s.ok({"createUser": "gone", "pwd": "old", "roles": ["root"], "mechanisms": ["SCRAM-SHA-256"]})
s.ok({"dropUser": "gone"})
s.c.t.a.insert_one({})
s.kill()


def damage(name, at):
    with open(os.path.join(s.dir, name), "r+b") as f:
        f.seek(at)
        b = f.read(1)[0]
        f.seek(at)
        f.write(bytes([b ^ 255]))


damage("catalog", os.path.getsize(f"{s.dir}/catalog") // 2)
with open(f"{s.dir}/00000.seg", "rb") as f:
    log = f.read()
notes = log.count(b"\4users\0")
if notes < 2:
    setup(f"{notes} notes about users in the log")
damage("00000.seg", log.rfind(b"\4users\0") + 2)
to = f"{HOME}/repaired"
r = subprocess.run([PROGRAM, "--dbpath", s.dir, "--repairTo", to], capture_output=True, text=True)
if r.returncode not in (0, 2):
    setup(r.stdout + r.stderr)
n = Server("--auth", dir=to)
try:
    pymongo.MongoClient("127.0.0.1", n.port, username="gone", password="old", directConnection=True).admin.command("ping")
    back = True
except pymongo.errors.OperationFailure:
    back = False
verdict(back, f"the dropped user can{'' if back else 'not'} sign in to the repaired copy; the repair ended with {r.returncode}")

"""On a full disk a replica set can still drop indexes, collections and databases, and has room again after that."""
from lab import *

disk = servers.folder()
if subprocess.run(["mount", "-t", "tmpfs", "-o", "size=120m", "none", disk], capture_output=True).returncode:
    skip("needs the right to mount")
bad = []
try:
    os.mkdir(disk + "/d")
    s = Server("--replSet", "rs0", dir=disk + "/d")
    s.ok({"replSetInitiate": {"_id": "rs0", "members": [{"_id": 0, "host": f"127.0.0.1:{s.port}"}]}})
    if not until(lambda: primary(s), 30):
        setup("no primary")
    db = s.c.t
    db.other.insert_one({"a": 1})
    db.other.create_index("a")
    s.c.u.c.insert_one({"a": 1})
    size = 20000
    while size > 10:
        r = attempt(lambda: len(db.c.insert_many([{"p": os.urandom(size)} for _ in range(50)]).inserted_ids))
        if r != 50:
            size //= 4
    for what, f in (("dropIndexes", lambda: db.other.drop_indexes()), ("dropDatabase", lambda: s.c.drop_database("u")), ("drop", lambda: db.c.drop())):
        r = attempt(f)
        print(what, r)
        if r is not None:
            bad.append(f"{what}: {r}"[:150])
    if not until(lambda: attempt(lambda: db.c.insert_one({"_id": 1, "p": os.urandom(1000)}).inserted_id) == 1, 60):
        bad.append("there is no room after that")
    s.kill()
finally:
    subprocess.run(["umount", "-l", disk])
verdict(bool(bad), "; ".join(bad) or "all of them, and then there is room")

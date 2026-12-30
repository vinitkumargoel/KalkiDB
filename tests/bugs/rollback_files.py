"""Documents that a rollback takes out must be readable by the server's user only, like all other data."""
from lab import *
os.umask(0o022)
a, b, c = replset(3)
a.c.t.c.insert_one({"a": 0})
until(lambda: all(x.c.t.c.count_documents({}) == 1 for x in (b, c)))
b.kill(), c.kill()
a.c.t.get_collection("c", write_concern=pymongo.WriteConcern(1)).insert_one({"_id": 9})
a.kill()
b.start(), c.start()
new = until(lambda: next((x for x in (b, c) if primary(x)), None), 30) or setup("no new primary")
new.c.t.c.insert_one({"b": 1})
a.start()
found = until(lambda: [os.path.join(r, f) for r, _, fs in os.walk(a.dir + "/rollback") for f in fs], 30) or setup("no rollback")
modes = {f[len(a.dir):]: oct(os.stat(f).st_mode & 0o777) for f in [a.dir + "/rollback", *found]}
verdict(any(int(m, 8) & 0o077 for m in modes.values()), f"modes {modes}")

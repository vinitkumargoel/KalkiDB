"""The documents that a rollback keeps aside are as private as the data files, also when the data directory is one that others may enter."""
from lab import *

os.umask(0o022)
all = [Server("--replSet", "rs0", start=False) for _ in range(3)]
for s in all:
    os.chmod(s.dir, 0o755)
    s.start() or setup("no start")
initiate(all)
a = all[0].c.t.a
a.with_options(write_concern=pymongo.WriteConcern("majority")).insert_one({"_id": 0})
for s in all[1:]:
    s.kill()
a.with_options(write_concern=pymongo.WriteConcern(1, j=True)).insert_one({"_id": 1, "secret": "x"})
all[0].kill()
for s in all[1:]:
    s.start()
new = until(lambda: next((s for s in all[1:] if primary(s)), None), 60) or setup("no new primary")
new.c.t.a.insert_one({"_id": 2})
all[0].start()
aside = f"{all[0].dir}/rollback"
until(lambda: any(f for _, _, f in os.walk(aside)), 60) or setup("no rollback")
time.sleep(1)
open_to_all = [f"{f} {oct(os.stat(os.path.join(d, f)).st_mode & 0o777)}" for d, _, fs in os.walk(aside) for f in fs if os.stat(os.path.join(d, f)).st_mode & 0o077]
verdict(bool(open_to_all), f"others may read {open_to_all}" if open_to_all else "only the owner may read them")

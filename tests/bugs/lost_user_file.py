"""A directory that a server has used, but whose file with the users is gone, must not count as new: anyone on the machine could make the first user."""
from lab import *

s = Server("--auth")
s.ok({"createUser": "boss", "pwd": "pw", "roles": ["root"]})
s.stop()
os.unlink(f"{s.dir}/catalog")
if not s.start(10):
    verdict(False, "it does not start without the file", dead_ok=True)
r = s.run({"createUser": "other", "pwd": "pw", "roles": ["root"]})
verdict(r["ok"] == 1, "somebody else made the first user" if r["ok"] else f"refused: {r['codeName']}")

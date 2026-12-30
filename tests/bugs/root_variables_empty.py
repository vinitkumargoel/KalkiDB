"""KALKIDB_ROOT_USERNAME and _PASSWORD that are set but empty, as when a script or a compose file lacks its values, must not start a server open to all."""
from lab import *

s = Server(start=False)
s.env = {"KALKIDB_ROOT_USERNAME": "", "KALKIDB_ROOT_PASSWORD": ""}
if not s.start(10):
    verdict(False, "it does not start", dead_ok=True)
r = s.run({"insert": "a", "documents": [{}]}, "t")
verdict(r["ok"] == 1, "anyone may write" if r["ok"] else f"refused: {r['codeName']}")

"""A server that has users but was started without --auth is open to all. It must at least warn of that. (Refusing to start would break the documented
way back from a lost password.)"""
from lab import *

s = Server("--auth")
s.ok({"createUser": "boss", "pwd": "pw", "roles": ["root"]})
s.stop()
s.more.remove("--auth")
s.start() or verdict(False, "it does not start", dead_ok=True)
if not s.run({"insert": "a", "documents": [{}]}, "t")["ok"]:
    verdict(False, "it refuses who has not signed in")
warned = any("--auth" in x and "user" in x for x in s.said().splitlines())
verdict(not warned, "it warns" if warned else "it has users, lets everybody in, and does not warn")

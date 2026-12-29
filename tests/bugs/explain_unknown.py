"""explain must tell a command that does not exist from one that it cannot explain."""
from lab import *
s = Server()
wrong = []
for name, code in (("serverStatus", 20), ("getParameter", 20), ("drop", 20), ("nonsense", 59), ("addShard", 59), ("_block", 59)):
    r = s.run({"explain": {name: "c"}}, "admin")
    print(name, r.get("code"), r.get("errmsg"))
    if r.get("code") != code: wrong.append(name)
verdict(bool(wrong), f"wrong for {wrong}")

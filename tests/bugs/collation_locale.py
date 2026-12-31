"""A locale with a space in it is refused like any other that does not exist."""
from lab import *

s = Server()
r = s.run({"find": "c", "collation": {"locale": "th standard"}}, "db")
print(r)
verdict(r.get("code") != 2, f"code {r.get('code')}: {r.get('errmsg')}")

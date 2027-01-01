"""A text index can't make documents expire: it is refused, as with MongoDB, and the server starts again whatever was asked for."""
from lab import *

s = Server()
s.c.t.c.insert_one({"d": "heron"})
said = attempt(s.c.t.command, "createIndexes", "c", indexes=[{"key": {"d": "text"}, "name": "d_text", "expireAfterSeconds": 100000}])
print(said)
s.stop()
up = s.start(20)
verdict(not up or not isinstance(said, str), "it starts again" if up else "the server does not start again", dead_ok=True)

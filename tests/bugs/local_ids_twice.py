"""After a time without --replSet, a new collection in `local` must not get the number of one that is there: they would share their documents."""
from lab import *

s = replset(1)[0]
s.c.local.private.insert_many([{"_id": i} for i in range(4)])
s.stop()
more, s.more = s.more, ["--dashboard", "off"]
s.start() or setup("no start alone")
s.c.t.any.insert_one({})
s.stop()
s.more = more
s.start() or setup("no start as a member")
until(lambda: primary(s)) or setup("no primary")
s.c.local.other.insert_one({"_id": "x"})
s.kill()
s.start() or verdict(True, "it does not start any more")
got = {n: sorted(str(d["_id"]) for d in s.c.local[n].find()) for n in ("private", "other")}
verdict(got != {"private": ["0", "1", "2", "3"], "other": ["x"]}, str(got))

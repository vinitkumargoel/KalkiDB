"""$indexStats says since when an index is counted: since the server started, for one that was there before, and not since 1970."""
from lab import *
import datetime

s = Server()
s.c.t.a.insert_one({"a": 1})
s.c.t.a.create_index("a")
s.stop()
began = datetime.datetime.now(datetime.timezone.utc).replace(tzinfo=None) - datetime.timedelta(seconds=2)
s.start()
since = {i["name"]: i["accesses"]["since"] for i in s.client().t.a.aggregate([{"$indexStats": {}}])}
verdict(min(since.values()) < began, f"counted since {since}")

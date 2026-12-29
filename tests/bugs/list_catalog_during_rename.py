"""$listCatalog beside renames, also those at the end of $out: each waited for what the other held, and the server stood still."""
from lab import *

s = Server()
s.c.t.a.insert_many([{"_id": i} for i in range(10)])
end = time.time() + 15
done = [0] * 6


def work(n, f):
    c = pymongo.MongoClient("127.0.0.1", s.port, directConnection=True)
    while time.time() < end:
        attempt(lambda: f(c, n))
        done[n] += 1


def rename(c, n):
    c.t[f"r{n}"].insert_one({})
    c.t[f"r{n}"].rename("both", dropTarget=True)


jobs = [lambda c, n: list(c.t.a.aggregate([{"$out": "out"}])), rename, rename] + 3 * [lambda c, n: list(c.admin.aggregate([{"$listCatalog": {}}]))]
threads = [threading.Thread(target=work, args=(n, f), daemon=True) for n, f in enumerate(jobs)]
for t in threads:
    t.start()
for t in threads:
    t.join(max(0, end + 15 - time.time()))
stuck = sum(t.is_alive() for t in threads)
verdict(stuck > 0, f"{stuck} of {len(threads)} clients still wait for an answer" if stuck else f"all went on: {done}")

"""A text search over a document with very many values that are hit keeps to its time limit, and the server answers others meanwhile, also when those who asked are gone."""
from lab import *
from door_lab import check, done

s = Server()
c = s.c.t.c
c.insert_many([{"_id": f"big{i}", "t": ["aa"] * 30000} for i in range(6)])
c.insert_many([{"_id": i, "t": f"word{i % 7} aa"} for i in range(300)])
c.create_search_index({"name": "default", "definition": {"mappings": {"dynamic": True}}})
until(lambda: next(iter(c.list_search_indexes()), {}).get("queryable"), 30) or setup("no search index")
ask = lambda k, ms, q="aa": attempt(lambda: list(k.t.c.aggregate([{"$search": {"text": {"query": q, "path": "t"}, "highlight": {"path": "t"}}}, {"$project": {"_id": 1, "h": {"$size": {"$meta": "searchHighlights"}}}}], maxTimeMS=ms)))
took = []


def go():
    k = pymongo.MongoClient("127.0.0.1", s.port, directConnection=True, retryReads=False, socketTimeoutMS=3000)
    a = time.monotonic()
    ask(k, 500)
    took.append(time.monotonic() - a)
    k.close()


all = [threading.Thread(target=go) for _ in range(6)]
[t.start() for t in all]
worst = 0
while any(t.is_alive() for t in all):
    a = time.monotonic()
    r = attempt(lambda: s.run({"ping": 1}, timeout=10))
    worst = max(worst, time.monotonic() - a if isinstance(r, dict) else 10)
    time.sleep(.1)
check(max(took) < 2.9, f"each search ends by its limit: {max(took):.1f} s")
check(worst < 2, f"others are answered meanwhile, within {worst:.1f} s")
time.sleep(1)
a = time.monotonic()
r = ask(s.c, 10000, "word3")
check(isinstance(r, list) and len(r) == 43 and time.monotonic() - a < 5, f"and a search finds what there is: {len(r)}")
done()

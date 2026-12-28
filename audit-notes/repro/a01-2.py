"""A race: many inserts into a view while another client drops it and makes it again."""
from _c1 import *
import threading
server(31012)
end = time.time() + 20
hits = []
def ins(n):
    c = pymongo.MongoClient("127.0.0.1", 31012, directConnection=True)
    docs = [{} for _ in range(5000)]
    while time.time() < end and not hits:
        r = None
        try: r = c.t.command("insert", "v", documents=docs, ordered=False)
        except pymongo.errors.PyMongoError as e:
            if "internal error" in str(e): hits.append(str(e)[:80])
def drop():
    c = pymongo.MongoClient("127.0.0.1", 31012, directConnection=True)
    c.t.c.insert_one({})
    while time.time() < end and not hits:
        try: c.t.command("create", "v", viewOn="c", pipeline=[]); time.sleep(0.003)
        except pymongo.errors.PyMongoError: pass
        c.t.v.drop()
ts = [threading.Thread(target=ins, args=(i,)) for i in range(2)] + [threading.Thread(target=drop)]
[t.start() for t in ts]; [t.join() for t in ts]
print("BUG" if hits else "ok", hits[:1])
sys.exit(bool(hits))

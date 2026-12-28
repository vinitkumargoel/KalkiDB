"""An insert into a view is refused as such, also when the view is dropped at that moment."""
from lab import *

s = Server()
end = time.time() + 20
hits = []


def client():
    return pymongo.MongoClient("127.0.0.1", s.port, directConnection=True)


def insert():
    c = client()
    docs = [{} for _ in range(5000)]
    while time.time() < end and not hits:
        try:
            c.t.command("insert", "v", documents=docs, ordered=False)
        except pymongo.errors.PyMongoError as e:
            if "internal error" in str(e):
                hits.append(str(e)[:100])


def drop():
    c = client()
    c.t.c.insert_one({})
    while time.time() < end and not hits:
        try:
            c.t.command("create", "v", viewOn="c", pipeline=[])
            time.sleep(0.003)
        except pymongo.errors.PyMongoError:
            pass
        c.t.v.drop()


threads = [threading.Thread(target=insert) for _ in range(2)] + [threading.Thread(target=drop)]
for t in threads:
    t.start()
for t in threads:
    t.join()
verdict(bool(hits), f"{hits[:1]}" if hits else "no internal error", dead_ok=True)

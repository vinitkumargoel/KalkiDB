"""The best results of a $text search must be the first ones of all its results, although a server whose documents are not in memory reads
only those that can be among them. Random searches, alone and while documents change.
usage: textbest.py <server binary> <port> [seed]
Build the server with --features tiny-segments: it then says of many documents that they are not in memory."""
import atexit, random, shutil, subprocess, sys, tempfile, threading
import os
sys.path.append(os.path.join(os.path.dirname(os.path.abspath(__file__)), "harness"))
import threads as thread_errors
thread_errors.watch()
import pymongo

binary, port, seed = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]) if len(sys.argv) > 3 else 1
R, root = random.Random(seed), tempfile.mkdtemp(prefix="textbest")
server = subprocess.Popen([binary, "--port", str(port), "--dbpath", root, "--dashboard", "off"], stderr=subprocess.DEVNULL)
atexit.register(lambda: (server.kill(), server.wait(), shutil.rmtree(root)))
c = pymongo.MongoClient("127.0.0.1", port, serverSelectionTimeoutMS=20000).t.docs
WORDS = "river stone garden market window yellow coffee history engine mountain paper silver village ocean painter winter".split() + [f"w{i}" for i in range(40)]
SCORE, N = {"$meta": "textScore"}, 3000
text = lambda r, n: " ".join(r.choices(WORDS, k=n))
c.insert_many([{"_id": i, "k": i % 3, "title": text(R, 3), "text": text(R, R.randrange(1, 40))} for i in range(N)])
c.create_index([("title", "text"), ("text", "text")], weights={"title": 5})
for i in range(400):
    q = text(R, R.randrange(1, 4))
    if R.random() < .15: q = f'"{R.choice(WORDS)}" {q}'
    if R.random() < .15: q += " -" + R.choice(WORDS)
    f = {"$text": {"$search": q}, **({"k": R.randrange(3)} if R.random() < .2 else {})}
    order = [("s", SCORE)] + R.choice([[], [("_id", 1)], [("k", -1)]])
    n, skip = R.choice([1, 5, 10, 50, 300]), R.choice([0, 0, 7])
    if i % 3: ask = lambda lim: list(c.find(f, {"s": SCORE}).sort(order).skip(skip).limit(lim).batch_size(R.choice([3, 101])))
    else: ask = lambda lim: list(c.aggregate([{"$match": f}, {"$sort": dict(order)}, {"$skip": skip}] + ([{"$limit": lim}] if lim else [])))
    best, all_ = ask(n), ask(0)
    assert best == all_[:n], f"seed {seed}: {f} by {order}, skip {skip}, limit {n}: {[d['_id'] for d in best][:12]} and not {[d['_id'] for d in all_][:12]}"
# Beside writers there is no telling which are the best. But none may come twice, and there are always more than are asked for.
stop = threading.Event()
def change(r):
    while not stop.is_set(): c.update_one({"_id": r.randrange(N)}, {"$set": {"text": text(r, 20)}})
writers = [threading.Thread(target=change, args=(random.Random(i),)) for i in range(3)]
[t.start() for t in writers]
try:
    for _ in range(300):
        ids = [d["_id"] for d in c.find({"$text": {"$search": text(R, 2)}}, {"s": SCORE}).sort("s", SCORE).limit(20)]
        assert len(ids) == len(set(ids)) == 20, f"seed {seed}: {ids}"
finally:
    stop.set(); [t.join() for t in writers]
thread_errors.finish()
print("OK")

"""The reply to a write with j: true comes only once it is on disk, also when replies before it were waiting for a slow client:
the room that the client then makes must not send it early."""
from lab import *

SLOW = 4000   # ms that each flush takes from here on
lib = f"{HOME}/fail.so"
source = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "fail.c")
if subprocess.run(["cc", "-shared", "-fPIC", "-O2", "-w", "-o", lib, source, "-ldl"]).returncode:
    setup("tests/fail.c cannot be built")
s = Server(start=False)
if not s.start():
    setup("the server did not start")
s.c.t.big.insert_many([{"_id": i, "s": "x" * 100_000} for i in range(30)])
s.c.t.src.insert_many([{"_id": i} for i in range(10)])
s.c.t.out.insert_one({"_id": -1})   # making the collection would wait for flushes too
s.stop()
os.environ.update(LD_PRELOAD=lib, SLOW=str(SLOW))
if not s.start():
    setup("the server did not start with slow flushes")
w = Wire(s.port, 60)
w.s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 1 << 16)
merge = {"aggregate": "src", "pipeline": [{"$match": {}}, {"$set": {"n": 1}}, {"$merge": "out"}], "cursor": {}, "writeConcern": {"w": 1, "j": True}}
begun = time.time()
w.s.sendall(msg(1, "t", {"find": "big", "batchSize": 100}))
time.sleep(.1)
w.s.sendall(b"".join(msg(2 + i, "t", {"find": "big", "limit": 2}) for i in range(18)) + msg(20, "t", merge))
time.sleep(.5)
for _ in range(19):
    if w.recv().get("ok") != 1:
        setup("a find failed")
r = w.recv()
took = time.time() - begun
if r.get("ok") != 1:
    setup(f"the write failed: {r}")
verdict(took < SLOW / 1000, f"the reply to the write came after {took:.1f} s, a flush takes {SLOW / 1000:.0f} s")

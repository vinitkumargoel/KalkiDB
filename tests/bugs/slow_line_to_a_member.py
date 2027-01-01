"""A member behind a slow line falls behind and catches up, though one answer takes longer than the time for an election, and a new member joins over it."""
from lab import *

RATE, SIZE = 300_000, 5 << 20   # bytes a second, and a document that needs 17 s for it


class Slow:
    """Passes connections on to a server. What it answers comes slowly, over all of them."""

    def __init__(self):
        self.l = socket.create_server(("127.0.0.1", 0))
        self.port, self.to, self.free, self.lock, self.slow = self.l.getsockname()[1], None, 0, threading.Lock(), True
        threading.Thread(target=self.take, daemon=True).start()

    def take(self):
        while True:
            a = self.l.accept()[0]
            try:
                b = socket.create_connection(("127.0.0.1", self.to), 5)
            except (OSError, TypeError):
                a.close()
                continue
            b.settimeout(None)
            threading.Thread(target=self.pump, args=(a, b, False), daemon=True).start()
            threading.Thread(target=self.pump, args=(b, a, True), daemon=True).start()

    def pump(self, a, b, slow):
        try:
            while d := a.recv(16384):
                if slow and self.slow and len(d) > 2000:
                    with self.lock:
                        self.free = max(self.free, time.time()) + len(d) / RATE
                        wait = self.free - time.time()
                    time.sleep(max(wait, 0))
                b.sendall(d)
        except OSError:
            pass
        for s in (a, b):
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass


way = Slow()
first = Server("--replSet", "rs0")
way.to = first.port
second = Server("--replSet", "rs0")
first.ok({"replSetInitiate": {"_id": "rs0", "members": [{"_id": 0, "host": f"127.0.0.1:{way.port}", "priority": 2}, {"_id": 1, "host": f"127.0.0.1:{second.port}", "priority": 0}]}})
if not until(lambda: primary(first) and second.run({"hello": 1}).get("secondary"), 60):
    setup("no set")
while True:
    try:
        first.c.t.c.with_options(write_concern=pymongo.WriteConcern(1)).insert_one({"_id": 1, "p": os.urandom(SIZE)})
        break
    except pymongo.errors.WriteError as e:
        if "File too large" not in str(e):
            raise
        RATE, SIZE = RATE / 2, SIZE // 2   # this build's log segments are small
start = time.time()
there = lambda: second.run({"count": "c"}, "t").get("n") == 1 or second.c.t.get_collection("c", read_preference=pymongo.ReadPreference.SECONDARY_PREFERRED).estimated_document_count() == 1
bad = []
if not until(lambda: attempt(there) is True, 75):
    bad.append("a large document never comes over")
print(f"{time.time() - start:.0f} s")
if not primary(first):
    bad.append("the primary stepped down")
verdict(bool(bad), "; ".join(bad) or "it catches up")

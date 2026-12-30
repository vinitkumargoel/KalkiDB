"""A message with many document sequences is refused at once: no command has more than two."""
from lab import *

s = Server()


def send(n):
    b = b"\0" * 5 + bson.encode({"ping": 1, "$db": "admin"}) + b"".join(b"\1" + struct.pack("<I", 11) + b"%06x\0" % i for i in range(n))
    w = Wire(s.port, 50)
    start = time.time()
    w.s.sendall(struct.pack("<iiii", 16 + len(b), 1, 0, 2013) + b)
    try:
        r = str(w.recv())[:100]
    except OSError:
        r = "connection closed"
    print(f"{n} sequences, {len(b)} bytes: {time.time() - start:.2f} s, {r}")
    return time.time() - start


send(1000)
secs = send(60000)
verdict(secs > .5, f"{secs:.1f} s of processor time for a message of 720 KB, and four times that for twice the size")

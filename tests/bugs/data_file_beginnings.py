"""After a kill, a start notices that the newest data file is gone, empty, cut or changed, refuses, and leaves the file as it is."""
from lab import *

def killed():
    s = Server()
    s.ok({"insert": "c", "documents": [{"_id": i, "x": "y" * 50} for i in range(300)], "writeConcern": {"j": True}}, "t")
    s.kill()
    return s, sorted(f for f in os.listdir(s.dir) if f.endswith(".seg"))

def edit(path, f):
    b = bytearray(open(path, "rb").read())
    f(b)
    open(path, "wb").write(b)

def zero(b): b[:64] = bytes(64)
def flip(b): b[len(bytes(b).rstrip(b"\0")) // 3] ^= 4
WAYS = {
    "zeros at the beginning": lambda p: edit(p, zero),
    "one bit": lambda p: edit(p, flip),
    "gone": os.remove,
    "empty": lambda p: open(p, "wb").close(),
    "cut": lambda p: os.truncate(p, len(open(p, "rb").read().rstrip(b"\0")) // 2),
}
bad = []
for which in (0, -1):
    for name, change in WAYS.items():
        s, files = killed()
        path = f"{s.dir}/{files[which]}"
        change(path)
        before = open(path, "rb").read() if os.path.exists(path) else None
        started = s.start(20)
        n = s.ok({"count": "c"}, "t")["n"] if started else None
        after = open(path, "rb").read() if os.path.exists(path) else None
        print(f"{name}, file {which}: {'started with ' + str(n) if started else 'refused'}{'' if before == after else ', and the file was changed'}")
        if started and n != 300 or not started and before != after:
            bad.append(name)
        s.kill()
# what is no damage
s, files = killed()
open(f"{s.dir}/{int(files[-1][:5]) + 1:05}.seg", "wb").write(bytes(4096))
if not s.start(20) or s.ok({"count": "c"}, "t")["n"] != 300:
    bad.append("a new file without a word in it")
verdict(bool(bad), f"wrong after: {bad}" if bad else "damage is noticed, and nothing is thrown away", dead_ok=True)

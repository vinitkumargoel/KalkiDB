"""The server starts where a process gets less than 512 GB of address space, as under the kernel of 64-bit Raspberry Pi OS on a Pi 3
or 4: with room for less data, which it says. Data files from beyond that room are refused by name, and stay as they are."""
import resource
from lab import *

s = Server(start=False)
hard = resource.getrlimit(resource.RLIMIT_AS)[1]
if hard != resource.RLIM_INFINITY:
    setup("the address space is limited already")


def narrow(gb):
    # (a server started now has it too)
    resource.setrlimit(resource.RLIMIT_AS, (gb << 30 if gb else hard, hard))


# the segments of a test build have 1 MB in the place of 64, and all of them 8 GB
narrow(6)
if not s.start():
    narrow(400)
    test_build = False
    if not s.start():
        verdict(True, "does not start: " + s.log()[-300:])
else:
    test_build = True
said = f"data files can grow to {4 if test_build else 256} GB here"
if said not in s.log():
    verdict(True, "does not say how far the data can grow: " + s.log()[-600:])
s.c.t.c.insert_many([{"_id": i, "s": "x" * 1000} for i in range(3000)])
s.stop()
# the first files are as good in any other place. This one is there only with all of the address space
last = sorted(f for f in os.listdir(s.dir) if f.endswith(".seg"))[-1]
os.rename(f"{s.dir}/{last}", f"{s.dir}/08000.seg")
before = sorted((f, os.path.getsize(f"{s.dir}/{f}")) for f in os.listdir(s.dir) if f.endswith(".seg"))
if s.start():
    verdict(True, "opens data it has no room for")
if "08000.seg can't be opened here" not in s.log():
    verdict(True, "does not say which file is the reason: " + s.log()[-600:])
if before != sorted((f, os.path.getsize(f"{s.dir}/{f}")) for f in os.listdir(s.dir) if f.endswith(".seg")):
    verdict(True, "changed the files that it refused")
narrow(None)
if not s.start():
    verdict(True, "the data can't be opened any more: " + s.log()[-600:])
n = s.c.t.c.count_documents({"s": "x" * 1000})
verdict(n != 3000, f"{n} of 3000 documents are there", dead_ok=True)

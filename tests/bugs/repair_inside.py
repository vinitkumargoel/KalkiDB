"""--repairTo refuses a new directory inside the damaged one, however the way there is written."""
import subprocess
from lab import *

s = Server()
s.c.t.a.insert_one({})
s.stop()
root = os.path.dirname(s.dir)
os.symlink(s.dir, root + "/link")
os.mkdir(root + "/other")
inside = []
for name, to in (("plain", s.dir + "/n0"), ("..", f"{root}/other/../{os.path.basename(s.dir)}/n1"), ("symlink", root + "/link/n2"), (".. behind a link", root + "/link/x/../n3")):
    r = subprocess.run([PROGRAM, "--dbpath", s.dir, "--repairTo", to], capture_output=True, text=True, timeout=60)
    made = os.path.isdir(to)
    print(name, r.returncode, (r.stdout + r.stderr).strip()[-150:], "| made inside:", made)
    if made:
        inside.append(name)
# and a plain directory beside it still does
r = subprocess.run([PROGRAM, "--dbpath", s.dir, "--repairTo", f"{root}/link/../beside"], capture_output=True, text=True, timeout=60)
if r.returncode:
    verdict(True, f"a directory beside the damaged one was refused: {(r.stdout + r.stderr)[-300:]}")
verdict(bool(inside), f"written inside the damaged directory by way of: {inside}")

"""--repairTo accepts a target inside the damaged directory when it is reached through a symbolic link or '..'."""
from c2_common import *
s = Server(sys.argv[1]); s.c.t.a.insert_one({}); s.stop()
os.symlink(s.dir, s.root + "/link")
bad = []
for name, to in (("plain", s.dir + "/n0"), ("..", s.root + "/link2/../db/n1"), ("symlink", s.root + "/link/n2")):
    if name == "..": os.mkdir(s.root + "/link2")
    r = subprocess.run([sys.argv[1], "--dbpath", s.dir, "--repairTo", to], capture_output=True, text=True, timeout=60)
    inside = os.path.isdir(to); print(name, r.returncode, (r.stdout + r.stderr).strip()[-150:], "| made inside:", inside)
    if inside: bad.append(name)
verdict(bool(bad), f"written inside the damaged directory by way of: {bad}")

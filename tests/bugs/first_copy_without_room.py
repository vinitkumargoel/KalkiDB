"""A new member whose disk is too small for the data waits longer and longer before it copies everything again, says why to the set, and joins once there is room."""
from lab import *

disk = servers.folder()
def mount(more, size):
    return subprocess.run(["mount", "-t", "tmpfs", "-o", f"{more}size={size}m", "none", disk], capture_output=True).returncode == 0

if not mount("", 40):
    skip("needs the right to mount")
bad = []
try:
    os.mkdir(disk + "/d")
    a = Server("--replSet", "rs0")
    a.ok({"replSetInitiate": {"_id": "rs0", "members": [{"_id": 0, "host": f"127.0.0.1:{a.port}"}]}})
    if not until(lambda: primary(a), 30):
        setup("no primary")
    for i in range(80):
        a.c.t.c.insert_many([{"_id": i * 50 + j, "p": os.urandom(20000)} for j in range(50)])
    b = Server("--replSet", "rs0", dir=disk + "/d")
    c = a.ok({"replSetGetConfig": 1})["config"]
    c["version"] += 1
    c["members"].append({"_id": 1, "host": f"127.0.0.1:{b.port}", "priority": 0, "votes": 0})
    a.ok({"replSetReconfig": c})
    told, tries, last = set(), 0, None
    end = time.time() + 20
    while time.time() < end:
        for m in a.ok({"replSetGetStatus": 1})["members"]:
            if m["_id"] == 1:
                told.add(m.get("infoMessage", ""))
        try:
            up = b.run({"serverStatus": 1})["uptimeMillis"]
        except (OSError, EOFError, KeyError):   # it begins again just now
            up = None
        if isinstance(up, int):
            tries += last is not None and up < last
            last = up
        time.sleep(0.1)
    print(f"began again {tries} times; told of: {told}")
    if tries > 6:
        bad.append(f"it began again {tries} times in 20 s")
    if not any("failed" in t for t in told):
        bad.append("the status of the set has no reason")
    if not mount("remount,", 400):
        setup("the disk can't be made larger")
    if not until(lambda: attempt(lambda: pymongo.MongoClient("127.0.0.1", b.port, directConnection=True, serverSelectionTimeoutMS=500).admin.command("hello")["secondary"]) is True, 60):
        bad.append("it does not join when there is room")
    b.kill()
finally:
    subprocess.run(["umount", "-l", disk])
verdict(bool(bad), "; ".join(bad) or "it waits, says why, and joins")

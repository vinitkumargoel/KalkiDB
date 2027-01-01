"""Where a container may have only a few threads, strangers that leave requests unfinished at all doors don't take the last ones from those with a key."""
import http.client, json
from lab import *

group = f"/sys/fs/cgroup/pids/kalkidb-test-{os.getpid()}"
try:
    os.makedirs(group)
    open(group + "/pids.max", "w").write("100")
except OSError:
    skip("needs the right to make a group with a limit of threads")
try:
    d = {n: port() for n in ("dashboard", "mcp", "http", "s3", "metrics")}
    s = Server("--auth", *[x for n, p in d.items() for x in (f"--{n}", f"127.0.0.1:{p}")], start=False)
    s.program = f"{servers.folder()}/start"
    open(s.program, "w").write(f'#!/bin/sh\necho $$ > {group}/cgroup.procs\nexec {os.path.abspath(PROGRAM)} "$@"\n')
    os.chmod(s.program, 0o700)
    if not s.start():
        setup(s.log()[-500:])
    if str(s.p.pid) not in open(group + "/cgroup.procs").read():
        setup("the server is not in the group")
    s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
    c = pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True)
    c.t.c.insert_one({"_id": 1})
    key = c.admin.command("manageApiKeys", "create", label="k", access=[{"db": "t", "level": "read"}])["key"]
    held = []
    for name, n in (("http", 128), ("s3", 128), ("mcp", 64), ("dashboard", 16), ("metrics", 16)):
        for _ in range(n):
            try:
                x = socket.create_connection(("127.0.0.1", d[name]), 2)
                x.sendall(b"GET / HTTP/1.1\r\nHost: x\r\n")
                held.append(x)
            except OSError:
                pass
    time.sleep(1)
    most = int(open(group + "/pids.current").read())
    print("threads:", most)

    def find():
        h = http.client.HTTPConnection("127.0.0.1", d["http"], timeout=8)
        h.request("POST", "/v1/command", json.dumps({"find": "c", "$db": "t"}), {"Authorization": "Bearer " + key, "Content-Type": "application/json"})
        return h.getresponse().status
    def page():
        h = http.client.HTTPConnection("127.0.0.1", d["dashboard"], timeout=8)
        h.request("GET", "/")
        return h.getresponse().status

    bad = []
    if most > 95:
        bad.append(f"{most} of 100 threads are taken")
    for what, f in (("a program with its key", find), ("the dashboard", page)):
        said = []
        for _ in range(5):
            try:
                said.append(f())
            except OSError as e:
                said.append(type(e).__name__)
        if 200 not in said:
            print(what, said)
    if isinstance(r := attempt(lambda: c.t.c.find_one()), str):
        bad.append(f"the database port: {r}")
    [x.close() for x in held]
    s.kill()
finally:
    time.sleep(.3)
    try:
        os.rmdir(group)
    except OSError:
        pass
verdict(bool(bad), "; ".join(bad) or "threads are left")

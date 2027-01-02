"""A write that waits in vain for other members gets its own reply, also when it was sent together with other commands, and the
server goes on."""
import threading
from guarded import *

ROUNDS = 40
s = [Server("--replSet", "rs0", "--keyFile", key_file(), "--threads", str(2 * os.cpu_count())) for _ in range(3)]   # more than cores: some are spare
initiate(s)
s[0].c.admin.command("createUser", "root", pwd="pw", roles=["root"])
sign(s[0]).admin.command("createRole", "adds", privileges=[{"resource": {"db": "app", "collection": ""}, "actions": ["insert", "find"]}], roles=[])
sign(s[0]).admin.command("createUser", "adder", pwd="pw", roles=["adds"])
s[2].kill()
wrong = []


def client(me):
    w = None
    for i in range(ROUNDS):
        try:
            w = w or wire(s[0], "adder")
            # the find and the insert arrive in one piece, so that the reply of the second comes behind that of the first
            w.s.sendall(msg(1, "app", {"find": "c", "filter": {"_id": "none"}}) + msg(2, "app", {"insert": "c", "documents": [{"_id": f"{me}-{i}", "x": "x" * 2000}], "writeConcern": {"w": 3, "wtimeout": 20}}))
            a, b = w.recv(), w.recv()
            if a.get("ok") != 1 or "cursor" not in a:
                wrong.append(f"the find got {a}")
            if b.get("n") != 1 or b.get("writeConcernError", {}).get("code") != 64:
                wrong.append(f"the insert got {b}")
        except Exception as e:   # closed, late, or not a reply at all
            wrong.append(f"client {me}, round {i}: {type(e).__name__} {e}")
            if s[0].p.poll() is not None:
                return
            w = None


all_ = [threading.Thread(target=client, args=(n,)) for n in range(12)]
[t.start() for t in all_]
[t.join() for t in all_]
time.sleep(0.3)
if s[0].p.poll() is not None:
    verdict(True, "the primary has stopped:\n" + s[0].log()[-600:])
verdict(bool(wrong), f"{len(wrong)} wrong, such as {wrong[0][:300]}" if wrong else f"{12 * ROUNDS} writes each got their reply")

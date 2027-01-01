"""A router that can't reach the config servers doesn't go by the users that it knows for ever: one that was dropped is refused before long."""
from guarded import *

with Guarded(1, 2) as k:
    bob = k.user("bob", "readWriteAnyDatabase")
    k.r.app.c.insert_many([{"_id": i} for i in range(300)])
    until(lambda: attempt(lambda: bob(1).app.c.count_documents({})) == 300, 20)
    c = bob(1)
    cur = c.app.c.find(batch_size=10)
    next(cur)
    # nothing tells this router any more, while the user goes
    k.servers["router1"].p.send_signal(signal.SIGSTOP)
    k.r.admin.command("dropUser", "bob")
    k.servers["config"].kill()
    k.servers["router1"].p.send_signal(signal.SIGCONT)
    read = lambda x: attempt(lambda: x.app.c.find_one({"_id": 1}))
    if not until(lambda: isinstance(read(c), str), 75):
        verdict(True, "a user that was dropped still reads")
    bad = []
    if isinstance(attempt(lambda: list(cur)), list):
        bad.append("its cursor goes on")
    if not isinstance(read(bob(1)), str):
        bad.append("it can sign in again")
    k.servers["config"].start()
    if not until(lambda: attempt(lambda: sign(k.servers["router1"]).app.c.count_documents({})) == 300, 60):
        bad.append("others are still refused when the config servers are back")
verdict(bool(bad), "; ".join(bad) or "refused")

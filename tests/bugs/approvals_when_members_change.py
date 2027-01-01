"""A change of an agent while the members of the set change: one that was approved and not begun before the primary stepped down waits for a person again, and one that was made although nobody confirmed it stays in the trail."""
from set_lab import *

s = members()
root = sign(s[0])
until(lambda: web(s[0]).said == "ok", 10) or setup("no dashboard")
new = lambda w, may: agents.Agent(s[0].door["mcp"], w.ask("agents", {"do": "new", "label": may, "access": [{"db": "shop", "may": {"update": may}}], "limits": {"calls": 600, "minute": 600, "seconds": 120, "writes": 100}})["key"])
change = lambda a, ids: str(a.call("update_documents", database="shop", collection="o", filter={"_id": {"$in": ids}}, update={"$inc": {"n": 1}}))
changed = lambda p, ids: sign(p).shop.o.count_documents({"_id": {"$in": ids}, "n": 1})

# --- the usual write concern is a mode that is taken away while a change waits for it
w = web(s[0])
config = root.admin.command("replSetGetConfig")["config"]


def modes(all_):
    c = root.admin.command("replSetGetConfig")["config"]
    for i, m in enumerate(c["members"]):
        m["tags"] = {"dc": f"d{i}"}
    c["settings"]["getLastErrorModes"], c["version"] = all_, c["version"] + 1
    root.admin.command("replSetReconfig", c)


modes({"two": {"dc": 2}})
time.sleep(2)
root.admin.command("setDefaultRWConcern", 1, defaultWriteConcern={"w": "two"})
agent, told, trail = new(w, "allow"), [], root.admin.agentChanges
t = threading.Thread(target=lambda: told.append(attempt(lambda: change(agent, [10, 11]))))
t.start()
until(lambda: trail.count_documents({}) > 0, 20, 0)
for m in s[1:]:
    lock(m)
time.sleep(1.5)
attempt(modes, {})
t.join(25)
for m in s[1:]:
    unlock(m)
t.join(40)
n, rows = changed(s[0], [10, 11]), trail.count_documents({})
print("    changed:", n, "in the trail:", rows, "told:", str(told)[:250])
check(rows >= n, f"each of {n} documents that were changed is in the trail ({rows})")
root.admin.command("setDefaultRWConcern", 1, defaultWriteConcern={"w": "majority"})

# --- the primary loses the others while a decision is stored
ids = [2, 3, 4]
asks = new(w, "ask")
number = change(asks, ids).split("number is ")[1][:16]
time.sleep(1)
for m in s[1:]:
    m.p.send_signal(signal.SIGSTOP)
said = []
t = threading.Thread(target=lambda: said.append(attempt(lambda: w.ask("agents", {"do": "approve", "write": number}))), daemon=True)
t.start()
t.join(25)
for m in s[1:]:
    m.p.send_signal(signal.SIGCONT)
t.join(30)
leads(s) or setup("no primary again")
state = lambda: (sign(leads(s)).admin.agentWrites.find_one({"_id": number}) or {}).get("state")
until(lambda: state() in ("waiting", "done"), 90, 1)
p = leads(s)
print("    told:", str(said)[:250], "state:", state(), "changed:", changed(p, ids))
if state() != "done":
    check(changed(p, ids) == 0, "nothing was changed")
    r = attempt(lambda: web(p).ask("agents", {"do": "approve", "write": number}))
    print("    approved again:", str(r)[:200])
check(changed(p, ids) == len(ids), f"what was approved is made in the end, and once: {changed(p, ids)} of {len(ids)}")
done()

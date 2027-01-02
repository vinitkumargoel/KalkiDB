"""The doors of a replica set while its members fail: a key that was stopped is stopped for good whatever the usual write concern is, a member that is cut off serves no user who may have been dropped since, and nobody hears that nothing was done when something was."""
from set_lab import *
import base64, http.client, json


def find(s, key):
    c = http.client.HTTPConnection("127.0.0.1", s.door["http"], timeout=20)
    c.request("POST", "/v1/command", json.dumps({"find": "o", "$db": "shop"}), {"Authorization": "Bearer " + key, "Content-Type": "application/json"})
    return c.getresponse().status


# --- a key is stopped, with w: 1 as the usual concern, and the primary dies
s = members()
root = sign(s[0])
root.admin.command("setDefaultRWConcern", 1, defaultWriteConcern={"w": 1})
w = web(s[0])
if not until(lambda: web(s[0]).said == "ok", 10):
    setup("no dashboard")
w = web(s[0])
k = w.ask("keys", {"do": "new", "label": "x", "access": [{"db": "shop", "level": "read"}]})
a = w.ask("agents", {"do": "new", "label": "x", "access": [{"db": "shop", "may": {"update": "allow"}}], "limits": {"calls": 600, "minute": 600, "seconds": 120, "writes": 100}})
if k.get("ok") != 1 or a.get("ok") != 1:
    setup(f"{k} {a}")
time.sleep(1.5)
if find(s[0], k["key"]) != 200:
    setup("the key doesn't work")

# an agent's change, and the primary steps down in the middle of it
agent = agents.Agent(s[0].door["mcp"], a["key"])
told, rows = [], root.admin.agentChanges
change = threading.Thread(target=lambda: told.append(attempt(lambda: str(agent.call("update_documents", database="shop", collection="o", filter={"_id": {"$lt": 20}}, update={"$inc": {"n": 1}})))))
change.start()
until(lambda: rows.count_documents({}) > 0, 20, 0)
for m in s[1:]:
    lock(m)
time.sleep(1)
attempt(root.admin.command, "replSetStepDown", 3, force=True)
change.join(25)
for m in s[1:]:
    unlock(m)
change.join(40)
p = leads(s)
done_ = sign(p).shop.o.count_documents({"n": 1})
text = " ".join(told)
print("    changed:", done_, "told:", text[:300])
check(done_ == 0 or done_ == 20 or any(x in text.lower() for x in ("part", "may have")), f"{done_} of 20 were changed, and the agent hears that some may be")

rest = [m for m in s if m is not p]
w = web(p)
for m in rest:
    lock(m)
said = []
t = threading.Thread(target=lambda: said.append(w.ask("keys", {"do": "stop", "id": k["id"]})), daemon=True)
t.start()
t.join(20)
confirmed = bool(said) and isinstance(said[0], dict) and said[0].get("ok") == 1
p.kill()
for m in rest:
    unlock(m)
q = leads(rest)
time.sleep(1)
open_ = find(q, k["key"]) == 200
check(not (confirmed and open_), f"a key whose stop was confirmed is stopped at the next primary (confirmed: {confirmed}, open: {open_})")
for m in s:
    m.kill()

# --- a member that is cut off
s = members()
root = sign(s[0])
for name, roles in (("watcher", ["clusterMonitor", {"role": "read", "db": "shop"}]), ("gone", ["root"])):
    root.admin.command("createUser", name, pwd="pw", roles=roles, writeConcern={"w": 3})
last = s[2]
until(lambda: web(last, "gone").said == "ok", 10)
before = {u: web(last, u) for u in ("watcher", "gone")}
far = {"$readPreference": {"mode": "secondaryPreferred"}}
ask = lambda w: str(w.ask("command", {"find": "o", "$db": "shop", **far}))
if not until(lambda: all("_id" in ask(w) for w in before.values()), 10):   # (it has just joined)
    setup("nothing is given while all is well")
last.p.send_signal(signal.SIGSTOP)
time.sleep(.5)
for name in before:
    root.admin.command("dropUser", name, writeConcern={"w": "majority"})
for m in s[:2]:
    m.p.send_signal(signal.SIGSTOP)
last.p.send_signal(signal.SIGCONT)


def numbers(user):
    c = http.client.HTTPConnection("127.0.0.1", last.door["metrics"], timeout=20)
    c.request("GET", "/metrics", headers={"Authorization": "Basic " + base64.b64encode(f"{user}:pw".encode()).decode()})
    return c.getresponse().status


until(lambda: not any("_id" in ask(w) for w in before.values()) and numbers("watcher") != 200, 50, 1)
for name, w in before.items():
    check("_id" not in ask(w), f"{name}, dropped since, gets no documents from a member that is cut off")
check(numbers("watcher") != 200, "nor the numbers of /metrics")
done()

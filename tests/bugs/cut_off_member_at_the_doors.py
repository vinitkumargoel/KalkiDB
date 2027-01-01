"""A member that has had no news from the others for a while gives no documents to programs, agents and ordinary users of the dashboard: it can't know whose keys have ended since. Administrators still get in."""
from guarded import *
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(servers.__file__))), "security"))
import agents, dashboard, http_api

doors = []
s = []
for _ in range(3):
    d = {n: port() for n in ("dashboard", "mcp", "http")}
    doors.append(d)
    s.append(Server("--replSet", "rs0", "--keyFile", key_file(), *[x for n, p in d.items() for x in (f"--{n}", f"127.0.0.1:{p}")]))
initiate(s)
s[0].c.admin.command("createUser", "root", pwd="pw", roles=["root"])
a = sign(s[0])
a.shop.orders.with_options(write_concern=pymongo.WriteConcern(3)).insert_one({"_id": 1, "v": "HUSH"})
a.admin.command("createUser", "alice", pwd="pw", roles=[{"role": "read", "db": "shop"}], writeConcern={"w": 3})
web = dashboard.Web(doors[0]["dashboard"])
if not until(lambda: web.sign_in("root", "pw") == "ok", 10):
    setup("no dashboard")
program = web.ask("keys", {"do": "new", "label": "x", "access": [{"db": "shop", "level": "read"}]})
agent = web.ask("agents", {"do": "new", "label": "x", "access": [{"db": "shop"}], "limits": {}})
if program.get("ok") != 1 or agent.get("ok") != 1:
    setup(f"{program} {agent}")
time.sleep(3)
far = {"$readPreference": {"mode": "secondaryPreferred"}}


def asked():
    """What each door of the last member gives."""
    d, r = doors[2], {}
    p = http_api.Program(d["http"], program["key"])
    import http.client, json
    c = http.client.HTTPConnection("127.0.0.1", d["http"], timeout=20)
    c.request("POST", "/v1/command", json.dumps({"find": "orders", "$db": "shop", **far}), {"Authorization": "Bearer " + program["key"], "Content-Type": "application/json"})
    r["program"] = c.getresponse().read().decode()
    try:
        r["agent"] = str(agents.Agent(d["mcp"], agent["key"]).call("find", database="shop", collection="orders"))
    except Exception as e:
        r["agent"] = f"{type(e).__name__} {e}"
    w = dashboard.Web(d["dashboard"])
    said = w.sign_in("alice", "pw")
    r["user"] = f"{said}: " + (str(w.ask("command", {"find": "orders", "$db": "shop", **far})) if said == "ok" else "")
    return r


r = asked()
if any("HUSH" not in x for x in r.values()):
    setup(f"the member gives nothing while all is well: {r}"[:600])
for x in s[:2]:
    x.p.send_signal(signal.SIGSTOP)
until(lambda: not any("HUSH" in x for x in asked().values()), 75)
r = asked()
bad = [f"{who} still gets documents" for who, x in r.items() if "HUSH" in x]
w = dashboard.Web(doors[2]["dashboard"])
if w.sign_in("root", "pw") != "ok" or not isinstance(x := w.ask("command", {"replSetGetStatus": 1, "$db": "admin"}), dict) or x.get("ok") != 1:
    bad.append("the administrator can't look what is wrong")
for x in s[:2]:
    x.p.send_signal(signal.SIGCONT)
if not until(lambda: all("HUSH" in x for x in asked().values()), 40):
    bad.append(f"it gives nothing when the others are back: {asked()}"[:400])
verdict(bool(bad), "; ".join(bad) or "refused until the others are back")

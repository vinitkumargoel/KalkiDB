"""An agent that is stopped while somebody else saves its settings has to stay stopped. API keys are the control: they have a guard."""
from lab import *
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(servers.__file__))), "security"))
import dashboard

dash = servers.free_port()
s = Server("--auth", "--dashboard", f"127.0.0.1:{dash}", "--mcp", f"127.0.0.1:{servers.free_port()}", "--http", f"127.0.0.1:{servers.free_port()}")
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
webs = [dashboard.Web(dash) for _ in range(2)]
until(lambda: webs[0].sign_in(pwd="pw") == "ok")
webs[1].sign_in(pwd="pw")
ROUNDS = 200
said = {}
for page in ["agents", "keys"]:
    settings = {"label": "x", "access": [{"db": "shop"}] if page == "agents" else [{"db": "shop", "level": "read"}]}
    r = webs[0].ask(page, {"do": "new", **settings})
    if isinstance(r, int) or r["ok"] != 1:
        setup(f"{page}: {r}")
    one, again = r["id"], 0
    for _ in range(ROUNDS):
        webs[0].ask(page, {"do": "stop", "id": one, "stopped": False})
        go = threading.Barrier(2)
        def change():
            go.wait()
            webs[1].ask(page, {"do": "change", "id": one, **settings})
        t = threading.Thread(target=change)
        t.start()
        go.wait()
        r = webs[0].ask(page, {"do": "stop", "id": one, "stopped": True})
        t.join()
        if isinstance(r, int) or r["ok"] != 1:
            setup(f"stop: {r}")
        x = webs[0].ask(page, {"do": "list"})
        again += not next(a for v in x.values() if isinstance(v, list) for a in v if a["id"] == one)["stopped"]
    said[page] = again
    print(page, again, "of", ROUNDS, "were open again")
if said["keys"]:
    print("(API keys too)")
verdict(said["agents"] > 0, f"{said['agents']} of {ROUNDS} times an agent was open again though its stop had been confirmed")

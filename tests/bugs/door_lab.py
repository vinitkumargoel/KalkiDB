"""A server with its doors for browsers, agents and programs, for the tests of this folder that come in through them. No test by itself."""
import json
from lab import *
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(servers.__file__))), "security"))
import dashboard, agents, http_api


class Doors:
    def __init__(self, *more, **how):
        self.dash, self.mcp, self.http = port(), port(), port()
        self.s = Server("--auth", "--dashboard", f"127.0.0.1:{self.dash}", "--mcp", f"127.0.0.1:{self.mcp}", "--http", f"127.0.0.1:{self.http}", *more, **how)
        self.s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
        self.c = pymongo.MongoClient("127.0.0.1", self.s.port, username="boss", password="pw", directConnection=True)
        self.web = dashboard.Web(self.dash)
        until(lambda: self.web.sign_in(pwd="pw") == "ok")

    def set_of_one(self):
        """Starts it again as a replica set of one member, which has transactions."""
        self.c.close()
        self.s.stop()
        key = os.path.join(servers.folder(), "key")
        with open(key, "w", opener=lambda p, f: os.open(p, f, 0o600)) as f:
            f.write("k" * 40)
        self.s.more = [*self.s.more, "--replSet", "one", "--keyFile", key]
        self.s.start()
        self.c = pymongo.MongoClient("127.0.0.1", self.s.port, username="boss", password="pw", directConnection=True)
        self.c.admin.command("replSetInitiate", {"_id": "one", "members": [{"_id": 0, "host": f"127.0.0.1:{self.s.port}"}]})
        until(lambda: self.c.admin.command("hello")["isWritablePrimary"])
        until(lambda: self.web.sign_in(pwd="pw") == "ok")

    def manage(self, page, do, **more):
        r = self.web.ask(page, {"do": do, **more})
        if isinstance(r, int) or r["ok"] != 1:
            setup(f"{page} {do}: {r}")
        return r

    def agent(self, *access, limits={}, **more):
        r = self.manage("agents", "new", label="x", access=list(access), limits={"minute": 600, **limits}, **more)
        a = agents.Agent(self.mcp, r["key"])
        a.id = r["id"]
        return a

    def program(self, *access, **more):
        r = self.manage("keys", "new", label="x", access=list(access), **more)
        p = http_api.Program(self.http, r["key"])
        p.id = r["id"]
        return p


bad = []
def check(good, what):
    print("ok  " if good else "BUG ", what)
    if not good:
        bad.append(what)
def done():
    verdict(bool(bad), "; ".join(bad) if bad else "all as it should be")

"""What people do in Appsmith, through its web API: each operation once per call, on the applications of one user."""
import json, os, random, socket, uuid
from api import Api

APPS = os.environ.get("FIXTURES", "appsmith/app/client/cypress/fixtures")  # in a copy of the source of Appsmith


def fixture(name):
    return open(os.path.join(APPS, name), "rb").read()


class Person:
    """One user in a workspace of their own, with an application that has pages, queries, JavaScript objects and a data source."""

    def __init__(self, port, email=None, app="SampleAppIDETest.json", seed=0):
        self.a, self.r, self.port, self.n = Api(port), random.Random(seed), port, 0
        self.email = email or f"u{uuid.uuid4().hex[:12]}@example.com"
        with socket.create_connection(("127.0.0.1", port + 1)) as c:  # Appsmith lets one address sign up 20 times a day; its Redis counts
            c.sendall(b"DEL signup127.0.0.1\r\n"), c.recv(100)
        self.a.form("/api/v1/users", email=self.email, password="Passw0rd-long", name="Person")
        if self.a.call("GET", "/users/me").get("isAnonymous", True):
            self.a.login(self.email)
        self.ws = self.a.call("POST", "/workspaces", {"name": self.name("space")})["id"]
        self.imported = fixture(app)
        self.plugins = {p["packageName"]: p["id"] for p in self.a.call("GET", f"/plugins?workspaceId={self.ws}")}
        self.app = self.import_app()
        self.open()
        self.ds = self.a.call("POST", "/datasources", {"name": self.name("api"), "workspaceId": self.ws, "pluginId": self.plugins["restapi-plugin"], "datasourceStorages": {"unused_env": {
            "environmentId": "unused_env", "isConfigured": True, "datasourceConfiguration": {"url": f"http://127.0.0.1:{port}"}}}})["id"]
        self.mongo = os.environ.get("MONGO")  # the port of a database that queries of the application itself read, as customers' do
        if self.mongo:
            self.mds = self.a.call("POST", "/datasources", {"name": self.name("mongo"), "workspaceId": self.ws, "pluginId": self.plugins["mongo-plugin"], "datasourceStorages": {"unused_env": {"environmentId": "unused_env", "isConfigured": True,
                "datasourceConfiguration": {"connection": {"mode": "READ_WRITE", "type": "DIRECT", "ssl": {"authType": "DEFAULT"}, "defaultDatabaseName": "appsmith"}, "endpoints": [{"host": "127.0.0.1", "port": int(self.mongo)}], "properties": [{"key": "Use mongo connection string URI", "value": "No"}]}}}})["id"]
            self.asks = [self.a.call("POST", "/actions", self.mongo_query(c, f))["id"] for c, f in (
                ("FIND", {"find": {"query": {"data": "{ email: /^u/ }"}, "sort": {"data": "{ email: 1 }"}, "projection": {"data": "{ email: 1, name: 1 }"}, "limit": {"data": "20"}, "skip": {"data": "40"}}}),
                ("COUNT", {"count": {"query": {"data": "{ isEnabled: true }"}}}),
                ("AGGREGATE", {"aggregate": {"arrayPipelines": {"data": '[{ $group: { _id: "$isEnabled", n: { $sum: 1 }, last: { $max: "$createdAt" } } }, { $sort: { n: -1 } }]'}, "limit": {"data": "10"}}}),
                ("DISTINCT", {"distinct": {"query": {"data": "{}"}, "key": {"data": "source"}}}))]
        self.actions = [self.new_query()["id"] for _ in range(5)]

    def name(self, p):
        self.n += 1
        return f"{p}{self.n}{uuid.uuid4().hex[:6]}"

    # ---- applications ----

    def import_app(self):
        d = self.a.call("POST", f"/applications/import/{self.ws}", files=[("file", "app.json", "application/json", self.imported)])
        return (d.get("application") or d)["id"]

    def open(self):
        """The editor's first request: all that it needs to show a page."""
        p = self.a.call("GET", f"/pages?applicationId={self.app}&mode=EDIT")
        self.pages = [x["id"] for x in p["pages"]]
        return self.edit()

    def edit(self):
        self.page = self.r.choice(self.pages)
        d = self.a.call("GET", f"/consolidated-api/edit?applicationId={self.app}&defaultPageId={self.page}")
        self.layout = d["pageWithMigratedDsl"]["data"]["layouts"][0]
        return d

    def view(self):
        return self.a.call("GET", f"/consolidated-api/view?applicationId={self.app}&defaultPageId={self.pages[0]}")

    def home(self):
        self.a.call("GET", "/workspaces/home")
        return self.a.call("GET", f"/applications/home?workspaceId={self.ws}")

    def save_layout(self):
        """What the editor sends whenever a widget moves: the whole page."""
        dsl = json.loads(json.dumps(self.layout["dsl"]))
        for w in dsl.get("children") or [dsl]:
            w["topRow"] = self.r.randrange(100)
        return self.a.call("PUT", f"/layouts/{self.layout['id']}/pages/{self.page}?applicationId={self.app}", {"dsl": dsl})

    def publish(self):
        return self.a.call("POST", f"/applications/publish/{self.app}")

    def export(self):
        return self.a.call("GET", f"/applications/export/{self.app}")

    def clone_delete(self):
        c = self.a.call("POST", f"/applications/clone/{self.app}")["id"]
        self.a.call("DELETE", f"/applications/{c}")

    def fork_delete(self):
        c = self.a.call("POST", f"/applications/{self.app}/fork/{self.ws}")["application"]["id"]
        self.a.call("DELETE", f"/applications/{c}")

    def import_delete(self):
        self.a.call("DELETE", f"/applications/{self.import_app()}")

    def snapshot(self):
        self.a.call("POST", f"/applications/snapshot/{self.app}")
        self.a.call("GET", f"/applications/snapshot/{self.app}")

    def restore(self):
        self.snapshot()
        self.a.call("POST", f"/applications/snapshot/{self.app}/restore")
        self.a.call("DELETE", f"/applications/snapshot/{self.app}")
        self.open()

    def rename_app(self):
        return self.a.call("PUT", f"/applications/{self.app}", {"name": self.name("app"), "color": "#FFEBFB"})

    def share(self):
        for x in (True, False):
            self.a.call("PUT", f"/applications/{self.app}/changeAccess", {"publicAccess": x})

    # ---- pages ----

    def page_life(self):
        p = self.a.call("POST", "/pages", {"name": self.name("Page"), "applicationId": self.app, "layouts": [{"dsl": {"widgetName": "MainContainer", "widgetId": "0", "type": "CANVAS_WIDGET", "children": []}}]})["id"]
        self.a.call("PUT", f"/pages/{p}", {"name": self.name("Renamed")})
        self.a.call("PUT", f"/applications/{self.app}/page/{p}/reorder?order=0")
        self.a.call("DELETE", f"/pages/{p}")

    def clone_page(self):
        p = self.a.call("POST", f"/pages/clone/{self.page}")["id"]
        self.a.call("DELETE", f"/pages/{p}")

    # ---- queries and JavaScript ----

    def query(self, name=None):
        return {"name": name or self.name("Query"), "pageId": self.page, "workspaceId": self.ws, "applicationId": self.app, "pluginId": self.plugins["restapi-plugin"], "pluginType": "API",
                "datasource": {"id": self.ds}, "actionConfiguration": {"path": "/api/v1/health", "httpMethod": "GET", "timeoutInMillisecond": 10000, "encodeParamsToggle": True, "headers": [{"key": "x", "value": "{{Input1.text}}"}],
                "queryParameters": [], "body": "", "formData": {}, "pluginSpecifiedTemplates": [{"value": True}]}, "dynamicBindingPathList": [{"key": "headers[0].value"}]}

    def new_query(self):
        return self.a.call("POST", "/actions", self.query())

    def save_query(self):
        i = self.r.choice(self.actions)
        q = self.query(f"Q{i}")
        q["actionConfiguration"]["body"] = "x" * self.r.randrange(2000)
        return self.a.call("PUT", f"/actions/{i}", {**q, "id": i})

    def run_query(self):
        i = self.r.choice(self.actions)
        d = {"actionId": i, "viewMode": False, "paramProperties": {}, "analyticsProperties": {}}
        return self.a.call("POST", "/actions/execute", files=[("executeActionDTO", None, "application/json", json.dumps(d).encode())])

    def mongo_query(self, command, form):
        q = self.query()
        return {**q, "pluginId": self.plugins["mongo-plugin"], "pluginType": "DB", "datasource": {"id": self.mds}, "dynamicBindingPathList": [],
                "actionConfiguration": {"timeoutInMillisecond": 10000, "formData": {"command": {"data": command}, "collection": {"data": "user"}, "smartSubstitution": {"data": True}, **form}}}

    def ask_mongo(self):
        """Runs one of the application's own queries: a page of a list, a count, a report, the values of a field."""
        if self.mongo:
            i = self.r.choice(self.asks)
            d = self.a.call("POST", "/actions/execute", files=[("executeActionDTO", None, "application/json", json.dumps({"actionId": i, "viewMode": False, "paramProperties": {}, "analyticsProperties": {}}).encode())])
            assert d["isExecutionSuccess"], json.dumps(d)[:500]
            return d

    def structure(self):
        if self.mongo:
            return self.a.call("GET", f"/datasources/{self.mds}/structure?ignoreCache=true")

    def query_life(self):
        q = self.new_query()["id"]
        self.a.call("PUT", f"/actions/runBehaviour/{q}?behaviour=ON_PAGE_LOAD")
        self.a.call("DELETE", f"/actions/{q}")

    def js_life(self):
        n = self.name("Js")
        body = "export default {\n\tasync f1() {\n\t\treturn 1;\n\t}\n}"
        d = self.a.call("POST", "/collections/actions", {"name": n, "pageId": self.page, "workspaceId": self.ws, "applicationId": self.app, "pluginId": self.plugins["js-plugin"], "pluginType": "JS", "body": body, "variables": [], "actions": [
            {"name": "f1", "pageId": self.page, "workspaceId": self.ws, "applicationId": self.app, "pluginId": self.plugins["js-plugin"], "pluginType": "JS", "datasource": {"name": "UNUSED_DATASOURCE", "workspaceId": self.ws, "pluginId": self.plugins["js-plugin"]},
             "actionConfiguration": {"body": "async () => {\n\treturn 1;\n}", "timeoutInMillisecond": 0, "jsArguments": []}, "clientSideExecution": True, "fullyQualifiedName": f"{n}.f1"}]})
        self.a.call("PUT", f"/collections/actions/{d['id']}/body", {"body": body.replace("1;", "2;")})
        self.a.call("DELETE", f"/collections/actions/{d['id']}")

    # ---- the rest of a workspace ----

    def lists(self):
        for p in (f"/datasources?workspaceId={self.ws}", f"/plugins?workspaceId={self.ws}", f"/actions?applicationId={self.app}", f"/actions/view?applicationId={self.app}", f"/collections/actions?applicationId={self.app}",
                  f"/collections/actions/view?applicationId={self.app}", f"/themes/applications/{self.app}", f"/themes/applications/{self.app}/current", f"/libraries/{self.app}", f"/pages/application/{self.app}", "/users/me", "/users/features"):
            self.a.call("GET", p)

    def search(self):
        return self.a.call("GET", f"/search-entities?keyword={self.r.choice(['app', 'space', 'Sample', 'a.b'])}&page=0&size=10")

    def members(self):
        g = self.a.call("GET", f"/workspaces/{self.ws}/permissionGroups")
        dev = next(x for x in g if x["name"].startswith("Developer"))
        view = next(x for x in g if x["name"].startswith("App Viewer"))
        who = f"g{uuid.uuid4().hex[:10]}@example.com"
        self.a.call("POST", "/users/invite", {"usernames": [who], "permissionGroupId": dev["id"]})
        self.a.call("GET", f"/workspaces/{self.ws}/members")
        self.a.call("PUT", f"/workspaces/{self.ws}/permissionGroup", {"username": who, "newPermissionGroupId": view["id"]})
        self.a.call("PUT", f"/workspaces/{self.ws}/permissionGroup", {"username": who, "newPermissionGroupId": None})

    def theme(self):
        t = self.a.call("GET", f"/themes/applications/{self.app}/current")
        ts = self.a.call("GET", f"/themes/applications/{self.app}")
        self.a.call("PUT", f"/themes/applications/{self.app}", {**{k: t[k] for k in ("name", "displayName", "config", "stylesheet", "properties") if k in t}})
        self.a.call("PATCH", f"/applications/{self.app}/themes/{self.r.choice([x for x in ts if x.get('isSystemTheme')])['id']}")

    def favourite(self):
        self.a.call("PUT", f"/users/applications/{self.app}/favorite")
        self.a.call("GET", "/users/favoriteApplications")

    def refactor(self):
        i = self.r.choice(self.actions)
        q = next(x for x in self.a.call("GET", f"/actions?applicationId={self.app}") if x["id"] == i)
        self.a.call("PUT", "/actions/refactor", {"pageId": q["pageId"], "layoutId": self.layout["id"], "oldName": q["name"], "newName": self.name("Re"), "actionId": i})

    def sign_in(self):
        self.a.form("/api/v1/logout")
        self.a.cookies.clear()
        self.a.login(self.email)


ALL = ["open", "edit", "view", "home", "lists", "search", "save_layout", "publish", "export", "clone_delete", "fork_delete", "import_delete", "snapshot", "restore", "rename_app", "share", "page_life", "clone_page", "save_query",
       "run_query", "ask_mongo", "structure", "query_life", "js_life", "members", "theme", "favourite", "refactor", "sign_in"]

if __name__ == "__main__":
    import sys, time, traceback
    port = int(sys.argv[1])
    Api(port).first()
    for app in sys.argv[2].split(","):
        try:
            p = Person(port, app=app)
        except Exception as e:  # noqa: BLE001
            print(app, "FAILED", str(e)[:500])
            continue
        for o in ALL:
            t = time.time()
            try:
                getattr(p, o)()
                print(f"{app[:20]} {o:14} {1000 * (time.time() - t):7.0f} ms")
            except Exception as e:  # noqa: BLE001
                print(app[:20], o, "FAILED", type(e).__name__, str(e)[:400])

"""usage: load.py <web port> <people> <seconds> [<container of the database> to kill with -9 in the middle]
Many people work in Appsmith at once, each in a workspace of their own. Afterwards everything that Appsmith confirmed must be there:
names, pages as they were saved last, queries that were made and those that were deleted. What was cut off may have happened or not."""
import collections, json, multiprocessing, random, subprocess, sys, time
from api import Api
from ops import Person


class Worker(Person):
    def __init__(self, port, seed):
        super().__init__(port, seed=seed)
        self.known = {"name": None, "top": None, "queries": {i: True for i in self.actions}, "pages": set(self.pages)}
        self.maybe = collections.defaultdict(list)

    def sure(self, key, value, call):
        self.maybe[key].append(value)
        r = call()
        self.known[key], self.maybe[key] = value, []
        return r

    def step(self):
        k = self.r.choice(["name", "save", "save", "new", "delete", "edit", "view", "home", "publish", "page", "save_query", "restore", "import", "js", "members"])
        if k == "name":
            n = self.name("app")
            self.sure("name", n, lambda: self.a.call("PUT", f"/applications/{self.app}", {"name": n}))
        elif k == "save":
            top = self.r.randrange(10**6)
            dsl = json.loads(json.dumps(self.layout["dsl"]))
            dsl["topRow"] = top
            self.sure("top", top, lambda: self.a.call("PUT", f"/layouts/{self.layout['id']}/pages/{self.page}?applicationId={self.app}", {"dsl": dsl}))
        elif k == "new":
            self.known["queries"][self.new_query()["id"]] = True
        elif k == "delete":
            alive = [i for i, v in self.known["queries"].items() if v and i not in self.actions]
            if alive:
                i = self.r.choice(alive)
                self.known["queries"][i] = None  # not known until it is confirmed
                self.a.call("DELETE", f"/actions/{i}")
                self.known["queries"][i] = False
        elif k == "restore":
            self.snapshot()
        else:
            {"edit": lambda: self.a.call("GET", f"/consolidated-api/edit?applicationId={self.app}&defaultPageId={self.page}"), "view": self.view, "home": self.home, "publish": self.publish, "page": self.page_life, "save_query": self.save_query, "import": self.import_delete, "js": self.js_life, "members": self.members}[k]()
        return k

    def check(self):
        bad = []
        d = self.a.call("GET", f"/pages?applicationId={self.app}&mode=EDIT")
        name = d["application"]["name"]
        if self.known["name"] and name != self.known["name"] and name not in self.maybe["name"]:
            bad.append(f"name {name}, confirmed {self.known['name']}")
        top = self.a.call("GET", f"/pages/{self.page}")["layouts"][0]["dsl"].get("topRow")
        if self.known["top"] is not None and top != self.known["top"] and top not in self.maybe["top"]:
            bad.append(f"page {top}, confirmed {self.known['top']}, begun {self.maybe['top']}")
        there = {x["id"] for x in self.a.call("GET", f"/actions?applicationId={self.app}")}
        for i, v in self.known["queries"].items():
            if v is not None and (i in there) != v:
                bad.append(f"query {i} {'lost' if v else 'came back'}")
        self.publish(), self.edit(), self.export()  # it can still be used
        return bad


def work(port, seed, until, out):
    n, failed, bad, times = collections.Counter(), collections.Counter(), [], []
    try:
        w = Worker(port, seed)
        while time.time() < until.value:
            b = time.time()
            try:
                k = w.step()
                n[k] += 1
                times.append(time.time() - b)
            except Exception as e:  # noqa: BLE001
                failed[str(e)[:160]] += 1
                time.sleep(0.5)
        time.sleep(1)
        bad = w.check()
    except Exception as e:  # noqa: BLE001
        bad = [f"{type(e).__name__} {str(e)[:500]}"]
    out.put((dict(n), dict(failed), bad, times))


if __name__ == "__main__":
    port, people, secs = map(int, sys.argv[1:4])
    Api(port).first()
    until, out = multiprocessing.Value("d", time.time() + secs + 10), multiprocessing.Queue()
    ps = [multiprocessing.Process(target=work, args=(port, random.randrange(10**9), until, out)) for _ in range(people)]
    [p.start() for p in ps]
    if len(sys.argv) > 4:
        time.sleep(10 + secs / 2)
        subprocess.run(["docker", "kill", "-s", "KILL", sys.argv[4]], check=True, stdout=subprocess.DEVNULL)
        time.sleep(1)
        subprocess.run(["docker", "start", sys.argv[4]], check=True, stdout=subprocess.DEVNULL)
    n, failed, bad, times = collections.Counter(), collections.Counter(), [], []
    for _ in ps:
        a, f, b, t = out.get()
        n.update(a), failed.update(f), bad.extend(b), times.extend(t)
    times.sort()
    print(f"{sum(n.values())} steps, median {1000 * times[len(times) // 2]:.0f} ms, {sum(failed.values())} failed")
    for k, v in failed.most_common(6):
        print("  ", v, k)
    print("LOST OR WRONG:" if bad else "everything confirmed is there", *bad[:20], sep="\n   ")
    sys.exit(bool(bad))

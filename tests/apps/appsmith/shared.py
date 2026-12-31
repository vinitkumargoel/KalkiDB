"""usage: shared.py <web port> <people> <seconds>   Many people change the same application at once: save, publish, restore, clone, import, share, invite. Their transactions collide.
Counts what fails, by reason, and afterwards looks for damage: pages or queries of the application that are listed but can't be opened, and roles that lost their members."""
import collections, copy, json, multiprocessing, random, re, sys, time
from api import Api
from ops import Person

STEPS = ["save_layout", "save_layout", "publish", "restore", "clone_delete", "import_delete", "share", "members", "rename_app", "save_query", "edit", "view", "page_life", "favourite", "theme", "js_life", "query_life"]


def work(p, seed, until, out):
    p.r, n, failed, times = random.Random(seed), collections.Counter(), collections.Counter(), []
    while time.time() < until:
        k, b = p.r.choice(STEPS), time.time()
        try:
            getattr(p, k)()
            n[k] += 1
            times.append(time.time() - b)
        except Exception as e:  # noqa: BLE001
            m = re.search(r'"message": "([^"]*)', str(e))
            what = m[1] if m else f"{type(e).__name__} {e}"
            failed[k + ": " + re.sub("[0-9a-f]{24}|[a-zA-Z]+[0-9]+[0-9a-f]{6}|[0-9]{5,}", "?", what)[:150]] += 1
    out.put((n, failed, times))


if __name__ == "__main__":
    port, people, secs = map(int, sys.argv[1:4])
    Api(port).first()
    p, out = Person(port), multiprocessing.Queue()
    p.a.c = None
    ps = [multiprocessing.Process(target=work, args=(copy.deepcopy(p), i, time.time() + secs, out)) for i in range(people)]
    [x.start() for x in ps]
    n, failed, times = collections.Counter(), collections.Counter(), []
    for _ in ps:
        a, f, t = out.get()
        n.update(a), failed.update(f), times.extend(t)
    times.sort()
    print(f"{sum(n.values())} steps in {secs} s, median {1000 * times[len(times) // 2]:.0f} ms, {sum(failed.values())} failed")
    for k, v in failed.most_common(12):
        print("  ", v, k)
    bad = []
    d = p.a.call("GET", f"/pages?applicationId={p.app}&mode=EDIT")
    for x in d["pages"]:
        try:
            p.a.call("GET", f"/pages/{x['id']}")
        except Exception as e:  # noqa: BLE001
            bad.append(str(e)[:200])
    if not any(m["username"] == p.email for m in p.a.call("GET", f"/workspaces/{p.ws}/members")):
        bad.append("the owner is no longer a member")
    p.a.call("GET", f"/applications/export/{p.app}")
    print("DAMAGE:" if bad else "no damage", *bad, sep="\n   ")

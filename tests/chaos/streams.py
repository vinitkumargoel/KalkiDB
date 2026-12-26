"""Change streams that are interrupted all the time and still must tell the whole story: every change once, in order.
The proof: replaying the events from an empty start gives exactly the documents the servers hold in the end."""
import threading, time
import pymongo
from pymongo.errors import OperationFailure, PyMongoError

GOOD_BREAKS = {6, 7, 43, 89, 91, 133, 189, 234, 237, 50, 262, 280, 9001, 11600, 11601, 11602, 10107, 13435, 13436, 136, 175}

OTHERS = ("zero", "bulk")  # databases with documents from before the streams began


class Watcher(threading.Thread):
    def __init__(self, rs, rnd, since, scope=None, breaks=0.02, pref=None):
        super().__init__(daemon=True)
        self.rs, self.R, self.since, self.scope, self.breaks, self.pref = rs, rnd, since, scope, breaks, pref
        self.events, self.bad, self.resumed, self.token, self.stopping = [], [], 0, None, False
        self.done = threading.Event()

    def open(self):
        o = {"max_await_time_ms": 100, "batch_size": self.R.choice([1, 3, 50, 1000])}
        if self.token is None:
            o["start_at_operation_time"] = self.since
        else:
            o[self.R.choice(["resume_after", "start_after"])] = self.token
        t = self.c
        if self.scope:
            d, _, n = self.scope.partition(".")
            t = t[d][n] if n else t[d]
        return t.watch(**o)

    def run(self):
        self.c = self.rs.client(readPreference=self.pref or "primary", socketTimeoutMS=8000, connectTimeoutMS=2000)
        while not self.stopping:
            try:
                with self.open() as s:
                    self.resumed += 1
                    while not self.stopping:
                        e = s.try_next()
                        self.token = s.resume_token if e is None or self.R.random() < 0.5 else e["_id"]
                        if e is None:
                            continue
                        if e["operationType"] == "invalidate":
                            self.bad.append(f"the stream on {self.scope} was invalidated after {[brief(x) for x in self.events[-1:]]}")
                            return
                        self.events.append(e)
                        if e["ns"].get("coll") == "the_end":
                            self.done.set()
                            return
                        if self.R.random() < self.breaks:
                            break  # leave the rest of the batch unread and come back with the token
            except OperationFailure as e:
                if e.code not in GOOD_BREAKS:
                    self.bad.append(f"the stream broke for good: {e.code} {str(e)[:300]}")
                    return
                time.sleep(0.05)
            except PyMongoError:
                time.sleep(0.05)
            except Exception as e:
                self.bad.append(f"watcher died: {e!r}")
                return


class Watch:
    def __init__(self, rs, rnd, n=3, breaks=0.02, scopes=(None, "app", "app.la0"), secondary=True):
        c = rs.client(w="majority")
        c.zero.command("insert", "before_start", documents=[{"_id": 0}], writeConcern={"w": "majority"})
        self.rs = rs
        with c.start_session() as s:
            c.zero.before_start.delete_many({}, session=s)
            t = s.operation_time
        self.watchers = [Watcher(rs, __import__("random").Random(rnd.random()), t, scopes[i % len(scopes)], breaks, "secondaryPreferred" if secondary and i >= len(scopes) else None) for i in range(n)]
        c.close()

    def start(self):
        [w.start() for w in self.watchers]
        return self

    def judge(self):
        """Call when the load is over and the servers are well again."""
        c = self.rs.client(w="majority")
        c.app.the_end.insert_one({"_id": 1})  # "app" is watched by all but the ones on a single collection
        for scope in {w.scope for w in self.watchers if w.scope and "." in w.scope}:
            c[scope.split(".")[0]][scope.split(".")[1]].insert_one({"_id": -1, "l": []})
        end, bad = time.time() + 120, []   # the readers fall behind on a crowded machine
        for w in self.watchers:
            if w.scope and "." in w.scope:
                while time.time() < end and not any(e.get("documentKey", {}).get("_id") == -1 for e in w.events[-5:]) and w.is_alive():
                    time.sleep(0.1)
                w.stopping = True
            elif not w.done.wait(max(0.1, end - time.time())) and not w.bad:
                w.bad.append(f"the last change did not arrive within 120 s; {len(w.events)} events, {w.resumed} times opened")
            w.stopping = True
            w.join(15)
            bad += w.bad
        if bad:
            return bad
        cut = lambda w: [e for e in w.events if e["ns"].get("coll") != "the_end" and e["ns"]["db"] not in OTHERS and e.get("documentKey", {}).get("_id") != -1]
        whole = next(w for w in self.watchers if not w.scope)
        story = cut(whole)
        tokens = [e["_id"]["_data"] for e in story]
        for a, b, x, y in zip(tokens, tokens[1:], story, story[1:]):
            if a >= b or x["clusterTime"] > y["clusterTime"]:
                bad.append(f"{'repeated' if a == b else 'out of order'}: {brief(x)} then {brief(y)}")
                break
        for w in self.watchers:
            mine = cut(w)
            d, _, n = (w.scope or "").partition(".")
            want = [e for e in story if (not d or e["ns"]["db"] == d) and (not n or e["ns"].get("coll") == n)]
            a, b = [(e["_id"]["_data"], strip(e)) for e in mine], [(e["_id"]["_data"], strip(e)) for e in want]
            if a != b:
                at = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
                bad.append(f"two streams tell different stories: one on {w.scope or 'everything'} has {len(a)} events, expected {len(b)}, first difference at {at}: {brief(mine[at]) if at < len(a) else 'nothing'} / {brief(want[at]) if at < len(b) else 'nothing'}")
        # each shard reports its part of a transaction with its own time, in MongoDB too
        bad += ([] if hasattr(self.rs, "sets") else together(story)) + self.replay(c, story)
        self.summary = f"{len(story)} events, streams opened {[w.resumed for w in self.watchers]} times"
        c.close()
        return bad

    def replay(self, c, story):
        now = {}
        for e in story:
            ns, op = (e["ns"]["db"], e["ns"].get("coll")), e["operationType"]
            if op == "dropDatabase":
                now = {k: v for k, v in now.items() if k[0] != ns[0]}
            elif op in ("drop", "rename"):
                old = now.pop(ns, {})
                if op == "rename":
                    now[e["to"]["db"], e["to"]["coll"]] = old
            elif op in ("insert", "replace"):
                docs = now.setdefault(ns, {})
                if (e["documentKey"]["_id"] in docs) != (op == "replace"):
                    return [f"{op} of a document that is {'already' if op == 'insert' else 'not'} there: {brief(e)}"]
                docs[e["documentKey"]["_id"]] = e["fullDocument"]
            elif op == "delete":
                if now.get(ns, {}).pop(e["documentKey"]["_id"], None) is None:
                    return [f"delete of a document that is not there: {brief(e)}"]
            elif op == "update":
                doc = now.get(ns, {}).get(e["documentKey"]["_id"])
                if doc is None:
                    return [f"update of a document that is not there: {brief(e)}"]
                apply(doc, e["updateDescription"])
        bad = []
        for d in c.list_database_names():
            if d in ("admin", "local", "config", *OTHERS):
                continue
            for n in c[d].list_collection_names():
                if n == "the_end" or n.startswith("system."):
                    continue
                have = {x["_id"]: x for x in c[d][n].find() if x["_id"] != -1}
                got = now.pop((d, n), {})
                if have != got:
                    k = next(k for k in have.keys() | got.keys() if have.get(k) != got.get(k))
                    bad.append(f"replaying the stream gives another {d}.{n}: document {k!r} is {str(have.get(k))[-160:]}, the stream made {str(got.get(k))[-160:]}")
        bad += [f"the stream has documents in {k} which doesn't exist" for k, v in now.items() if v and k[1] != "the_end"]
        return bad[:4]


def together(story):
    """All events of one transaction come in one piece and at one time."""
    left, last, bad = set(), None, []
    for e in story:
        t = (str(e["lsid"]["id"]), e["txnNumber"]) if "txnNumber" in e and "lsid" in e else None
        if t != last and t in left and t:
            bad.append(f"events of one transaction are apart: {brief(e)}")
            break
        if t and t == last and e["clusterTime"] != at:
            bad.append(f"events of one transaction have different times: {brief(e)}")
            break
        if last:
            left.add(last)
        last, at = t, e["clusterTime"]
    return bad


def apply(doc, d):
    """What updateDescription says, done to a copy of the document."""
    def walk(path):
        *way, name = path.split(".")
        x = doc
        for p in way:
            x = x[int(p)] if isinstance(x, list) else x[p]
        return x, name
    for t in d.get("truncatedArrays", []):
        x, name = walk(t["field"])
        a = x[int(name)] if isinstance(x, list) else x[name]
        del a[t["newSize"]:]
    for path in d["removedFields"]:
        x, name = walk(path)
        del x[name]
    for path, v in d["updatedFields"].items():
        x, name = walk(path)
        if isinstance(x, list):
            i = int(name)
            x.extend([None] * (i + 1 - len(x)))
            x[i] = v
        else:
            x[name] = v


def strip(e):
    return {k: v for k, v in e.items() if k not in ("_id", "wallTime")}


def brief(e):
    return str({k: e.get(k) for k in ("operationType", "ns", "documentKey", "clusterTime")})[:260]

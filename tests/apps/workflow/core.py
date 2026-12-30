"""The rules of the workflow engine, without a database: definitions, what a finished step sets off, and what must come out in the end.
Worker programs in Node.js (worker.mjs) and Go (worker/main.go) follow the same rules."""
import hashlib, random

def h(*parts):
    return int(hashlib.md5("/".join(str(p) for p in parts).encode()).hexdigest()[:7], 16)

ACCOUNTS = 40
START = 1_000_000

# ---- definitions: random graphs with branches, joins, fan-outs, timers, approvals and child workflows

def definitions(seed, kinds=6, versions=3):
    rnd = random.Random(seed)
    defs = []
    for k in range(kinds):
        nodes, branchy = [], {}
        def add(t, deps, **more):
            i = f"n{len(nodes)}"
            nodes.append({"id": i, "t": t, "deps": deps, "amt": rnd.randint(1, 500), "from": rnd.randrange(ACCOUNTS), "to": rnd.randrange(ACCOUNTS), **more})
            return i
        first = add("task", [])
        front = [first]
        for layer in range(rnd.randint(3, 5)):
            new = []
            for f in front:
                kind = rnd.choice(["choice", "parallel", "map", "wait", "approval", "sub", "task"])
                if kind == "sub" and k == 0: kind = "map"
                if kind == "choice":
                    c = add("choice", [f], ways=["a", "b", "c"])
                    new += [add("task", [c], when={"n": c, "is": w}) for w in "abc"]
                elif kind == "approval":
                    c = add("approval", [f])
                    new += [add("task", [c], when={"n": c, "is": w}) for w in ("yes", "late")]
                elif kind == "parallel": new += [add("task", [f]) for _ in range(rnd.randint(2, 4))]
                elif kind == "sub": new.append(add("sub", [f], child=f"wf{rnd.randrange(k)}"))
                else: new.append(add(kind, [f]))
            rnd.shuffle(new)
            front = []                                       # join what is too wide
            while new:
                part, new = new[:3], new[3:]
                front.append(add("task", part) if len(part) > 1 else part[0])
        add("task", front, tail=True)
        for v in range(1, versions + 1):
            if v > 1:                                        # a later version adds a step at the end, so that a run can move over while it runs
                last = nodes[-1]["id"]
                nodes = [dict(n) for n in nodes]
                nodes[-1]["tail"] = False
                add("task", [last], tail=True)
            defs.append({"_id": f"wf{k}:{v}", "wf": f"wf{k}", "ver": v, "nodes": [dict(n) for n in nodes]})
    return defs

# ---- what each step answers: decided by a hash, so that it does not depend on who runs it and when

def items(run, node): return 2 + h(run, node, "items") % 4
def way(run, n): return n["ways"][h(run, n["id"], "way") % len(n["ways"])]
def signalled(run, node): return h(run, node, "signal") % 100 < 60
def breaks(run, node, item): return h(run, node, item, "breaks") % 1000 < 12
def hiccups(run, node, item, what):
    x = h(run, node, item, what, "hiccup") % 100
    return x % 3 + 1 if x < 25 else 0

# ---- what follows from an event. `run` is changed; returns the tasks to add and the history lines

TERMINAL = ("done", "skipped")

def task(run, node, item, kind, wait=0, **more):
    return {"_id": f"{run['_id']}/{node}/{item}/{kind}", "r": run["_id"], "n": node, "i": item, "kind": kind, "wait": wait, **more}

def new_run(id_, d, mode, parent=None, depth=0):
    return {"_id": id_, "wf": d["wf"], "ver": d["ver"], "status": "running", "mode": mode, "rev": 1, "seq": 0, "inflight": 0, "order": [],
            "waiting": [], "outbox": [], "parent": parent, "depth": depth, "nodes": {n["id"]: {"s": "pending"} for n in d["nodes"]}}

def say(run, events, what, node=None):
    run["seq"] += 1
    events.append({"_id": {"r": run["_id"], "s": run["seq"]}, "what": what, "n": node})

def schedule(run, d, tasks, events):
    nodes, again = run["nodes"], True
    while again:
        again = False
        for n in d["nodes"]:
            st = nodes[n["id"]]
            if st["s"] != "pending" or any(nodes[x]["s"] not in TERMINAL for x in n["deps"]): continue
            again = True
            w = n.get("when")
            if (n["deps"] and all(nodes[x]["s"] == "skipped" for x in n["deps"])) or (w and nodes[w["n"]].get("out") != w["is"]):
                st["s"] = "skipped"; say(run, events, "skipped", n["id"]); continue
            st["s"] = "active"; run["inflight"] += 1; say(run, events, "started", n["id"])
            t = n["t"]
            if t == "task": tasks.append(task(run, n["id"], 0, "do"))
            elif t == "choice": tasks.append(task(run, n["id"], 0, "choice"))
            elif t == "wait": tasks.append(task(run, n["id"], 0, "wait", 50 + h(run["_id"], n["id"], "wait") % 250))
            elif t == "sub": tasks.append(task(run, n["id"], 0, "start"))
            elif t == "approval":
                run["waiting"].append(n["id"])
                tasks.append(task(run, n["id"], 0, "late", 3600_000 if signalled(run["_id"], n["id"]) else 200))
            elif t == "map":
                c = items(run["_id"], n["id"])
                st["left"] = c; st["items"] = {}
                tasks += [task(run, n["id"], i, "do") for i in range(c)]
    if run["inflight"] == 0: finish(run, "completed", tasks, events)

def finish(run, status, tasks, events):
    run["status"] = status; say(run, events, status)
    p = run["parent"]
    if p: tasks.append({"_id": f"{run['_id']}/fin/{status}", "r": p["r"], "n": p["n"], "i": 0, "kind": "child", "wait": 0, "out": status})

def undo(run, d, tasks, events):
    kinds = {n["id"]: n["t"] for n in d["nodes"]}
    for node in reversed(run["order"]):
        st = run["nodes"][node]
        if st["s"] in ("undone", "undoing") or kinds[node] not in ("task", "map", "sub"): continue
        good = [int(i) for i, v in st["items"].items() if v == "ok"] if kinds[node] == "map" else [0]
        if not good: continue
        st["s"] = "undoing"; run["inflight"] += 1; say(run, events, "undoing", node)
        if kinds[node] == "map": st["left"] = len(good)
        tasks += [task(run, node, i, "undosub" if kinds[node] == "sub" else "undo") for i in sorted(good)]
        return
    finish(run, "undone", tasks, events)

def advance(run, d, ev, tasks, events):
    """ev: node, item, out ('ok', 'broken', 'undone' or an answer). False: it was known already, nothing changes."""
    if ev["what"] == "rollback":
        if run["status"] != "completed": return False
        run["status"] = "undoing"; say(run, events, "rollback")
        undo(run, d, tasks, events); return True
    st = run["nodes"][ev["n"]]; out = ev["out"]; key = str(ev["i"])
    n = next(n for n in d["nodes"] if n["id"] == ev["n"])
    if out == "undone" and not (n["t"] == "sub" and st["s"] == "active"):
        if st["s"] != "undoing": return False
        if n["t"] == "map":
            if st["items"][key] != "ok": return False
            st["items"][key] = "undone"; st["left"] -= 1
            if st["left"]: return True
        st["s"] = "undone"; run["inflight"] -= 1; say(run, events, "undone", n["id"])
    else:
        if st["s"] != "active": return False
        bad = out in ("broken", "undone")
        if n["t"] == "map":
            if key in st["items"]: return False
            st["items"][key] = out; st["left"] -= 1
            if st["left"]: return True
            bad = "broken" in st["items"].values()
        else: st["out"] = out
        if n["t"] == "approval": run["waiting"].remove(n["id"])
        st["s"] = "broken" if bad else "done"; run["inflight"] -= 1
        say(run, events, st["s"], n["id"])
        if not bad or n["t"] == "map": run["order"].append(n["id"])
        if bad and run["status"] == "running": run["status"] = "failing"
    if run["status"] == "running": schedule(run, d, tasks, events)
    elif run["inflight"] == 0:
        run["status"] = "undoing"; undo(run, d, tasks, events)
    return True

# ---- what must come out

def outcome(run_id, d, defs, effects):
    """The end status of a run, and the lasting effects of it and its children, worked out without a database."""
    state, good, mine = {}, True, []
    for n in d["nodes"]:
        i = n["id"]; w = n.get("when")
        if (n["deps"] and all(state[x] == "skipped" for x in n["deps"])) or (w and state[w["n"]] != w["is"]): state[i] = "skipped"; continue
        t = n["t"]; state[i] = "ok"
        if t in ("task", "map"):
            for k in range(items(run_id, i) if t == "map" else 1):
                if breaks(run_id, i, k): good = False
                else: mine.append((run_id, i, k))
        elif t == "choice": state[i] = way(run_id, n)
        elif t == "approval": state[i] = "yes" if signalled(run_id, i) else "late"
        elif t == "sub":
            c = f"{run_id}.{i}"
            if outcome(c, defs[f"{n['child']}:1"], defs, mine) != "completed": good = False
    if good: effects += mine
    return "completed" if good else "undone"

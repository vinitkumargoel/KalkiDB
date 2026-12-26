#!/usr/bin/env python3
"""Runs the same operations on our server and on a real MongoDB, and counts the features that give the same answers.
README.md says how to use it and how to write cases."""
import argparse, collections, concurrent.futures, importlib, json, math, multiprocessing, os, random, signal, sys, threading, time, traceback
HERE = os.path.dirname(os.path.abspath(__file__)); sys.path[:0] = [HERE]; sys.dont_write_bytecode = True
import lib
from servers import Lab

def arguments():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", default=os.path.join(HERE, "../../target/release/sandpiperdb"), help="our server")
    p.add_argument("--documentdb", metavar="IMAGE", help="test DocumentDB from this Docker image in the place of our server")
    p.add_argument("--area", default="", help="only areas with this text in their name")
    p.add_argument("--feature", help="only this feature")
    p.add_argument("--case", default="", help="only cases with this text in their name")
    p.add_argument("--module", default="", help="only files of cases whose name starts with this")
    p.add_argument("--on", default="", help="only cases for these servers, such as single,replset")
    p.add_argument("--random", type=float, default=0, metavar="SECONDS", help="also random cases, for this long")
    p.add_argument("--only-random", action="store_true", help="leave out the written cases")
    p.add_argument("--seed", type=int, default=random.randrange(1 << 30))
    p.add_argument("--jobs", type=int, default=os.cpu_count())
    p.add_argument("--json", help="write every result to this file"); p.add_argument("--against", help="an earlier --json file to compare with")
    p.add_argument("--include", action="append", default=[], help="results of a separate program, one JSON object per line")
    p.add_argument("--save-failures", metavar="FILE.py", help="write the random cases that failed as a file of cases")
    p.add_argument("--verbose", action="store_true", help="show every failed case in full"); p.add_argument("--list", action="store_true", help="only list the cases")
    p.add_argument("--keep", action="store_true", help="keep the servers' files and logs")
    return p.parse_args()

# ---------------------------------------------------------------- cases

KEYS = {"area", "feature", "name", "setup", "steps", "call", "on", "fails", "unordered", "ignore", "only", "sets", "message", "state", "alone", "lane", "last", "timeout", "compare", "loose_ints", "any_fields", "random"}
FEATURES = json.load(open(f"{HERE}/features.json"))
def load(args):
    """All cases that the arguments ask for, and the generators of random ones."""
    cases, generators, seen = [], [], set()
    for f in sorted(os.listdir(f"{HERE}/cases")):
        if not f.endswith(".py") or f.startswith("_") or not f.startswith(args.module): continue
        m = importlib.import_module(f"cases.{f[:-3]}")
        for area, names in getattr(m, "FEATURES", {}).items():
            known = FEATURES.setdefault(area, []); known += [n for n in names if n not in known]
        if hasattr(m, "generate"): generators.append((f, m.generate))
        for c in getattr(m, "CASES", ()):
            check(c, f); key = f, c["area"], c["feature"], c["name"]
            if key in seen: sys.exit(f"{f}: two cases named {key}")
            seen.add(key)
            if chosen(c, args): cases.append({**c, "file": f[:-3]})
    return cases, generators
def check(c, f):
    problem = "unknown keys " + str(set(c) - KEYS) if set(c) - KEYS else "needs either steps or call" if ("steps" in c) == ("call" in c) else \
        "unknown feature" if c.get("feature") not in FEATURES.get(c.get("area"), ()) else "restart needs alone" if any("restart" in s for s in c.get("steps", ())) and not c.get("alone") else None
    if problem: sys.exit(f"{f}: {c.get('area')} / {c.get('feature')} / {c.get('name')}: {problem}")
def chosen(c, args): return (not args.on or c.get("on", "single") in args.on.split(",")) and args.area.lower() in c["area"].lower() and args.feature in (None, c["feature"]) and args.case.lower() in c["name"].lower()

# ---------------------------------------------------------------- running

CASES, GENERATORS, LAB, ARGS = [], [], None, None   # set before the workers are forked, so that cases may hold functions
def safely(case, db):
    try: return lib.run_case(case, LAB.pair(case.get("on", "single"), case.get("lane")), db)
    except Exception: return {"status": "fail", "diffs": [], "mistakes": ["the harness failed: " + traceback.format_exc(limit=-3)], "refused": False, "answered": False}
def work(numbers):
    out = []
    for n in numbers:
        start = time.time(); out.append((n, {**safely(CASES[n], f"case_{n}"), "seconds": round(time.time() - start, 3)}))
    return out
def batches(cases):
    """Cases of one lane stay together and in order; the others are handed out a few at a time."""
    lanes, rest, alone = collections.OrderedDict(), [], []
    for n, c in enumerate(cases):
        if c.get("lane"): lanes.setdefault(c["lane"], []).append(n)
        else: (alone if c.get("alone") else rest).append(n)
    for l in lanes.values(): l.sort(key=lambda n: bool(cases[n].get("last")))
    size = max(1, min(8, len(rest) // 40))
    return list(lanes.values()) + [rest[i:i + size] for i in range(0, len(rest), size)], alone
def quiet():
    """A worker leaves Ctrl-C to the main process, and ends at once when that tells it to."""
    signal.signal(signal.SIGINT, signal.SIG_IGN); signal.signal(signal.SIGTERM, signal.SIG_DFL)
def watch(stop):
    """Starts our servers again when they have crashed, so that the other cases can go on."""
    while not stop.wait(.05):
        for p in LAB.procs:
            if p.name.startswith("ours"): p.revive()
def run_all(cases):
    results, (tasks, alone) = {}, batches(cases); show = sys.stderr.isatty()
    if tasks:
        with multiprocessing.get_context("fork").Pool(ARGS.jobs, quiet) as pool:
            stop = threading.Event(); w = threading.Thread(target=watch, args=(stop,)); w.start()
            try:
                for done in pool.imap_unordered(work, tasks):
                    results.update(done)
                    if show: print(f"\r{len(results)}/{len(cases)}", end="", file=sys.stderr, flush=True)
            finally: stop.set(); w.join()
    for n in alone: results.update(work([n]))
    # what lost its connection may have been hit by another case's crash: again, one at a time
    for n, r in list(results.items()):
        if any(d["lost"] for d in r["diffs"]) and not cases[n].get("lane"):
            time.sleep(.1); [p.revive() for p in LAB.procs]; before = sum(len(p.crashes) for p in LAB.procs)
            results.update(work([n])); time.sleep(.1); [p.revive() for p in LAB.procs]
            crashes = [x for p in LAB.procs for x in p.crashes]
            if len(crashes) > before: results[n]["crash"] = crashes[-1]
    return [results[n] for n in range(len(cases))]

# ---------------------------------------------------------------- random cases

def signature(r):
    """What kind of failure it is: what each server did, with its error code."""
    d = r["diffs"][0]; return (d["lost"], *(x[:x.find(",")] if x.startswith("refused") else "ok" for x in (d["ours"], d["mongodb"])), d["step"][:12])
def smaller(v, path=()):
    """Ways to make a case smaller: without one element of a list or one key of a dict."""
    if type(v) is list:
        for i in range(len(v)): yield v[:i] + v[i + 1:]
        for i, x in enumerate(v): yield from (v[:i] + [y] + v[i + 1:] for y in smaller(x, path + (i,)))
    elif type(v) is dict:
        ks = list(v)
        for k in ks[1:] if len(path) == 1 else ks:   # the first key of a command is its name
            if k not in ("run", "cursor"): yield {a: b for a, b in v.items() if a != k}
        for k in ks: yield from ({**v, k: y} for y in smaller(v[k], path + (k,)))
def shrink(case, r, db, seconds=8):
    """The smallest case found that still goes wrong in the same way."""
    end = time.time() + seconds; again = True
    while again and time.time() < end:
        again = False
        for part in ("steps", "setup"):
            for x in smaller(case.get(part, {}), () if part == "steps" else ("setup",)):
                if time.time() > end: break
                c = {**case, part: x}; q = safely(c, db)
                if q["diffs"] and signature(q) == signature(r) and (r["refused"] or not q["refused"]): case, r, again = c, q, True; break
    return case, r
def random_work(worker):
    """Random cases until the time is up. Gives how many ran by area, and what went wrong."""
    end = time.time() + ARGS.random; ran, bad, known = collections.Counter(), [], collections.Counter()
    streams = [(f, g(ARGS.seed + worker * 1_000_003)) for f, g in GENERATORS]; n = 0
    while time.time() < end and streams:
        for f, s in list(streams):
            c = next((c for c in (next(s) for _ in range(2000)) if chosen({"name": "", **c}, ARGS)), None)
            if c is None: streams.remove((f, s)); continue
            c = {"name": f"random {ARGS.seed}-{worker}-{n}", **c, "random": True}; n += 1; db = f"random_{worker}_{n}"
            r = safely(c, db); ran[c["area"]] += 1
            if r["status"] == "pass": continue
            key = c["area"], c["feature"], signature(r) if r["diffs"] else "harness"; known[key] += 1
            if known[key] > 2 or len(bad) >= 25: continue
            if r["diffs"] and "steps" in c: c, r = shrink(c, r, db)
            bad.append((c, r))
            if time.time() > end: break
    return ran, bad
def run_random():
    with multiprocessing.get_context("fork").Pool(ARGS.jobs, quiet) as pool:
        stop = threading.Event(); w = threading.Thread(target=watch, args=(stop,)); w.start()
        try: parts = pool.map(random_work, range(ARGS.jobs), 1)
        finally: stop.set(); w.join()
    ran, bad, seen = collections.Counter(), [], set()
    for r, b in parts:
        ran += r
        for c, x in b:
            key = c["area"], c["feature"], signature(x) if x["diffs"] else x["mistakes"][0]
            if key not in seen: seen.add(key); bad.append((c, x))
    return ran, bad
def source(c):
    """A case as Python."""
    keep = {k: v for k, v in c.items() if k != "random"}
    return "    {" + ",\n     ".join(f"{k!r}: {v!r}" for k, v in {**keep, "fails": "maybe"}.items()) + "},\n"
HEADER = "import datetime\nfrom bson import *\nfrom lib import Ref\nnan, inf = float('nan'), float('inf')\n\nCASES = [\n"

# ---------------------------------------------------------------- reporting

EFFECTS = {"startSession", "killSessions", "killAllSessions", "killAllSessionsByPattern", "killOp", "prepareUnique", "Snapshot reads", "Retryable writes", "Transactions"}   # an ok without the effect is no feature at all
def score(cases, results, included):
    """A feature works if all its cases give MongoDB's answers, is partial if some do, and pending if none does."""
    by = collections.OrderedDict(((a, f), []) for a, fs in FEATURES.items() for f in fs)
    for c, r in zip(cases, results): by[c["area"], c["feature"]].append((c["name"], r))
    for x in included:
        d = {"step": x["id"], "ours": x.get("detail", ""), "mongodb": "", "silent": False, "lost": False}
        by.setdefault((x["area"], x["feature"]), []).append((x["id"], {"status": x["status"], "diffs": [d] if x["status"] == "fail" else [], "mistakes": [], "refused": False, "answered": False}))
    out = []
    for (area, feature), rs in by.items():
        if not rs: continue
        bad = [(n, r) for n, r in rs if r["status"] == "fail"]
        some = any(r["status"] == "pass" and not r["refused"] or r["status"] == "fail" and r["answered"] and feature not in EFFECTS for _, r in rs)
        first = "; ".join(f"{n}: " + why(r) for n, r in bad[:3]) + (f"; and {len(bad) - 3} more" if len(bad) > 3 else "")
        out.append({"area": area, "feature": feature, "status": "works" if not bad else "partial" if some else "pending", "cases": len(rs), "passed": len(rs) - len(bad), "reason": first,
                    "wrong": sum(any(d["silent"] and not d.get("order") for d in r["diffs"]) for _, r in bad), "order": sum(bool(r["diffs"]) and all(d.get("order") for d in r["diffs"]) for _, r in bad)})
    return out
def why(r):
    if r.get("crash"): return "THE SERVER CRASHED"
    if not r["diffs"]: return r["mistakes"][0].strip().splitlines()[-1][:160]
    d = next((d for d in r["diffs"] if not d.get("order")), r["diffs"][0])
    return "only the order of fields" if d.get("order") else "another answer" if d["silent"] else d["ours"][:160]
def difference(a, b):
    """The two texts from a little before the place where they part."""
    i = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b))); s = max(0, i - 120); cut = lambda t: ("..." if s else "") + t[s:s + 420] + ("..." if len(t) > s + 420 else "")
    return cut(a), cut(b)
def show(case, r, limit=3):
    print(f"\n{case['area']} / {case['feature']} / {case['name']}" + (f" ({case['file']}.py)" if "file" in case else "") + (f"\n    CRASH: {r['crash']}" if r.get("crash") else ""))
    for m in r["mistakes"][:2]: print(f"    check the case: {m[:600]}")
    for d in r["diffs"][:limit]: a, b = difference(d["ours"], d["mongodb"]); print(f"    {d['step']}" + (" (only the order of fields)" if d.get("order") else "") + f"\n      ours:    {a}\n      mongodb: {b}")
    if len(r["diffs"]) > limit: print(f"    and {len(r['diffs']) - limit} more steps")
def table(features):
    print(f"\n| {'Area':42} | Works | Partial | Pending | Total | Cases passed  | Wrong but ok | Only field order |\n| {'-' * 42} | ----: | ------: | ------: | ----: | ------------: | -----------: | ---------------: |")
    for a in [*dict.fromkeys(f["area"] for f in features), None]:
        l = [f for f in features if a in (None, f["area"])]; n = collections.Counter(f["status"] for f in l)
        print(f"| {a or 'Total':42} | {n['works']:5} | {n['partial']:7} | {n['pending']:7} | {len(l):5} | {sum(f['passed'] for f in l):5} of {sum(f['cases'] for f in l):5} | {sum(f['wrong'] for f in l):12} | {sum(f['order'] for f in l):16} |")
def changes(now, before):
    """Prints what is better and worse than in an earlier run, and gives how much is worse."""
    old, new = ({(c["file"], c["area"], c["feature"], c["name"]): c["status"] for c in x["cases"]} for x in (before, now)); both = old.keys() & new.keys()
    worse, better = ([k for k in new if k in both and new[k] != old[k] and new[k] == s] for s in ("fail", "pass"))
    print(f"\nAgainst the earlier run: {len(better)} cases better, {len(worse)} worse, {len(new.keys() - both)} new, {len(old.keys() - both)} not run now.")
    for k in worse[:40]: print("  WORSE " + " / ".join(k))
    return len(worse)
def main():
    global CASES, GENERATORS, LAB, ARGS
    ARGS = args = arguments(); CASES, GENERATORS = load(args)
    if args.only_random: CASES = []
    if args.list: print(*(f"{c['area']} / {c['feature']} / {c['name']}" for c in CASES), sep="\n"); return 0
    included = [json.loads(l) for f in args.include for l in open(f) if l.strip()]
    included = [x for x in included if x["status"] != "skipped"]
    if not CASES and not included and not args.random: sys.exit("no case matches")
    start = time.time(); LAB = Lab(os.path.abspath(args.binary), args.keep, args.documentdb); signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
    try:
        needed = dict.fromkeys((c.get("on", "single"), c.get("lane")) for c in CASES)
        if args.random: needed.update(dict.fromkeys([("single", None), ("replset", None)]))
        if any(on == "auth" for on, _ in needed): LAB.certificates()
        with concurrent.futures.ThreadPoolExecutor(8) as pool: list(pool.map(lambda k: LAB.pair(*k), needed))
        ready = time.time(); results = run_all(CASES); ran, bad = run_random() if args.random else ({}, [])
    finally: LAB.close()
    features = score(CASES, results, included); full = [(c, r) for c, r in zip(CASES, results) if r["status"] == "fail" or r["mistakes"]]
    for c, r in full if args.verbose else [x for x in full if x[1].get("crash")]: show(c, r, 100 if args.verbose else 3)
    if not args.verbose and any(r["mistakes"] for _, r in full):
        print("\nCheck these cases, MongoDB doesn't do what they expect:"); [print(f"  {c['area']} / {c['feature']} / {c['name']} ({c['file']}.py): {r['mistakes'][0][:200]}") for c, r in full if r["mistakes"]]
    if not args.verbose:
        for st in ("partial", "pending"):
            l = [f for f in features if f["status"] == st]
            if l: print(f"\n{st.capitalize()} ({len(l)}):"); [print(f"  {f['area']} / {f['feature']} ({f['passed']} of {f['cases']}): {f['reason']}") for f in l]
    for c, r in bad: show(c, r); print("    " + source(c).strip())
    if args.save_failures and bad: open(args.save_failures, "w").write(HEADER + "".join(source({**c, "name": f"found by chance {c['name'][7:]}"}) for c, _ in bad) + "]\n")
    if features: table(features)
    if args.random: print(f"\nRandom cases (seed {args.seed}): " + (", ".join(f"{a} {n}" for a, n in ran.items()) or "none for this area") + f"; {len(bad)} kinds of failure")
    if args.verbose: print("\nSlowest: " + ", ".join(f"{c['feature']} / {c['name']} {r['seconds']} s" for c, r in sorted(zip(CASES, results), key=lambda x: -x[1]["seconds"])[:5]))
    print(f"\n{len(CASES)} cases in {time.time() - ready:.1f} s, and {ready - start:.1f} s to start the servers" + (f"; files kept in {LAB.home}" if args.keep else ""))
    crashes = [f"{p.name}: {x}" for p in LAB.procs for x in p.crashes]
    if crashes: print(f"\nOUR SERVER CRASHED {len(crashes)} times:"); [print(f"  {x[:700]}") for x in crashes[:5]]
    now = {"features": features, "cases": [{"file": c["file"], "area": c["area"], "feature": c["feature"], "name": c["name"], **{k: v for k, v in r.items() if v}} for c, r in zip(CASES, results)]}
    if args.json: json.dump(now, open(args.json, "w"), indent=1, ensure_ascii=False)
    if args.against: return int(changes(now, json.load(open(args.against))) > 0 or bool(crashes))
    return int(bool(crashes) or bool(bad))
if __name__ == "__main__": sys.exit(main())

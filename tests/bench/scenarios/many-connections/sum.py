"""usage: sum.py <raw.jsonl> <out.json> : median, min and max over the rounds, and markdown tables on stdout"""
import json, sys, statistics as st
rows = [json.loads(l) for l in open(sys.argv[1])]; g = {}
for r in rows:
    if r["kind"] == "warm": continue
    g.setdefault((r["kind"], r.get("w"), r["conns"], r.get("active"), r.get("rate")), {}).setdefault(r["server"], []).append(r)
def mmm(v): v = [x for x in v if x is not None]; return {"median": round(st.median(v), 4), "min": min(v), "max": max(v), "runs": len(v)}
out = []
for (kind, w, n, a, rate), by in g.items():
    e = {"kind": kind, "workload": w, "connections": n, "active": a, "rate": rate, "servers": {}}
    for s, rs in by.items():
        ok = [r for r in rs if "failed" not in r]; k = [x for x in ("ops_s", "p50_us", "p95_us", "p99_us", "p999_us", "max_us", "unsent", "server_cpu", "client_cpu", "open_s", "idle_cpu", "own_kb", "kernel_kb", "threads", "own_kb_per_conn", "kernel_kb_per_conn", "stolen") if ok and x in ok[0]]
        d = {x: mmm([r[x] for r in ok]) for x in k}; d["failed_runs"] = len(rs) - len(ok); d["errors"] = sum(r.get("errs", 0) for r in ok)
        if ok and "ops_s" in ok[0]: d["server_cpu_us_per_op"] = mmm([round(r["server_cpu"] * 1e6 / r["ops_s"], 2) for r in ok])
        if kind == "idle":
            for p in "before", "after_hello", "after_read", "after_close": d[p + "_own_kb"] = mmm([r[p]["own_kb"] for r in ok]); d[p + "_threads"] = mmm([r[p]["threads"] for r in ok])
            d["opened_per_s"] = mmm([round(r["conns"] / r["open_s"]) for r in ok])
        e["servers"][s] = d
    out.append(e)
json.dump(out, open(sys.argv[2], "w"), indent=1)
def f(d, x, div=1, nd=0): m = d[x]; return "{:,.{n}f} ({:,.{n}f} to {:,.{n}f})".format(m["median"] / div, m["min"] / div, m["max"] / div, n=nd)
for kind in "ping", "closed", "crowd", "paced":
    print("##", kind)
    for e in out:
        if e["kind"] != kind: continue
        s = e["servers"]; k, m = s.get("kalkidb"), s.get("mongodb"); t = s.get("kalkidb-2threads")
        if k and m: print("|", e["workload"], "|", e["connections"], "|", f(m, "ops_s"), "|", f(k, "ops_s"), "|", "%.1fx" % (k["ops_s"]["median"] / m["ops_s"]["median"]), "| p50", f(m, "p50_us", 1e3, 2), "|", f(k, "p50_us", 1e3, 2), "| p99", f(m, "p99_us", 1e3, 2), "|", f(k, "p99_us", 1e3, 2), "| p999", f(m, "p999_us", 1e3, 1), "|", f(k, "p999_us", 1e3, 1),
              "| us/op", f(m, "server_cpu_us_per_op", 1, 1), "|", f(k, "server_cpu_us_per_op", 1, 1), "| cpu", f(m, "server_cpu", 1, 2), "|", f(k, "server_cpu", 1, 2), "| client", m["client_cpu"]["max"], k["client_cpu"]["max"], "| own MB", f(m, "own_kb", 1024), "|", f(k, "own_kb", 1024), "| fail", m["failed_runs"], k["failed_runs"], m["errors"], k["errors"], "unsent", m["unsent"]["max"], k["unsent"]["max"])
        if t: print("   2 threads:", e["workload"], e["connections"], f(t, "ops_s"), "p50", f(t, "p50_us", 1e3, 2), "p99", f(t, "p99_us", 1e3, 2), "client", t["client_cpu"]["max"])
print("## idle")
for e in out:
    if e["kind"] == "idle":
        for s, d in e["servers"].items(): print(e["connections"], s, {x: d[x] for x in d if x not in ("stolen",)})
print("stolen max", max(r.get("stolen", 0) for r in rows))

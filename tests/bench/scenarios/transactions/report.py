"""report.py <run.jsonl> <folder>: medians, min and max as transactions.json and the tables of transactions.md"""
import json, sys, statistics as st
rows = [json.loads(l) for l in open(sys.argv[1])]; out = sys.argv[2]
assert not any("failed" in r for r in rows), "a run failed"
K = ("kind", "size", "clients", "hot", "wc", "retry"); groups = {}
for r in rows: groups.setdefault(tuple(r[k] for k in K), {}).setdefault(r["server"], []).append(r)
def mmm(l, d=1): return {"median": round(st.median(l), d), "min": round(min(l), d), "max": round(max(l), d)}
def side(l):
    att = [r["commits"] + r["conflicts"] for r in l]
    return {"commits_per_s": mmm([r["commits_s"] for r in l]), "latency_ms": {p: mmm([r[p + "_us"] / 1000 for r in l], 3) for p in ("p50", "p95", "p99")},
            "conflicts_per_s": mmm([r["conflicts"] / 2 for r in l]), "conflicts_per_commit": mmm([r["conflicts"] / max(r["commits"], 1) for r in l], 3),
            "most_retries_of_one_transaction": max(r["most_retries"] for r in l), "given_up_at_end": sum(r["gaveup"] for r in l),
            "server_cpu_s": mmm([r["cpu"] for r in l], 2), "own_memory_mb": mmm([r["own_mb"] for r in l], 0), "totals_correct": all(r["correct"] for r in l), "rounds": len(l)}
cases = []
for k, g in sorted(groups.items(), key=lambda x: (x[0][4], x[0][5], x[0][0], x[0][1], -x[0][3] if x[0][3] else -1e9, x[0][2])):
    a, b = side(g["kalkidb"]), side(g["mongodb"]); r = a["commits_per_s"]["median"] / b["commits_per_s"]["median"]
    pairs = [x["commits_s"] / y["commits_s"] for x in g["kalkidb"] for y in g["mongodb"] if x["round"] == y["round"]]
    cases.append({**dict(zip(K, k)), "kalkidb": a, "mongodb": b, "kalkidb_times_mongodb": round(r, 2), "ratio_per_round": mmm(pairs, 2),
                  "p99_mongodb_over_kalkidb": round(b["latency_ms"]["p99"]["median"] / a["latency_ms"]["p99"]["median"], 2)})
meta = json.load(open(sys.argv[3])) if len(sys.argv) > 3 else {}
json.dump({**meta, "totals_correct_in_every_run": all(r["correct"] for r in rows), "runs": len(rows), "stolen_cpu_s_max_per_run": max(r["stolen"] for r in rows), "cases": cases, "raw": rows}, open(out + "/transactions.json", "w"), indent=1)
def f(m): return f"{m['median']:,.0f} ({m['min']:,.0f}–{m['max']:,.0f})"
def ms(x): return f"{x:.2f}" if x < 10 else f"{x:.0f}"
for c in cases:
    a, b = c["kalkidb"], c["mongodb"]
    print("|", c["wc"], c["retry"], c["kind"], c["size"], "c", c["clients"], "hot", c["hot"], "|", f(b["commits_per_s"]), "|", f(a["commits_per_s"]), "|", f"{c['kalkidb_times_mongodb']}x", c["ratio_per_round"]["min"], c["ratio_per_round"]["max"], "|",
          "p50", ms(b["latency_ms"]["p50"]["median"]), ms(a["latency_ms"]["p50"]["median"]), "p99", ms(b["latency_ms"]["p99"]["median"]), ms(a["latency_ms"]["p99"]["median"]), "| confl/commit", b["conflicts_per_commit"]["median"], a["conflicts_per_commit"]["median"],
          "| most", b["most_retries_of_one_transaction"], a["most_retries_of_one_transaction"], "| gave up", b["given_up_at_end"], a["given_up_at_end"], "| mem", b["own_memory_mb"]["max"], a["own_memory_mb"]["max"])

"""Turns the raw lines of soak.py into the figures for the documentation. usage: sum.py <raw.jsonl> <out.json>"""
import json, sys, statistics as st, collections, subprocess
rows = [json.loads(l) for l in open(sys.argv[1])]; T = collections.OrderedDict()
for r in rows: T.setdefault((r["db"], r["round"]), collections.defaultdict(list))[r["phase"]].append(r)
def hist(rs):
    h = collections.Counter()
    for r in rs:
        for b, n in r["hist"]: h[b] += n
    return h
def pct(h, q):
    tot, a = sum(h.values()), 0
    for b in sorted(h):
        a += h[b]
        if a > tot * q: return b
def stats(rs, idle_cpu=None):
    rs = [r for r in rs if r["secs"] > 2.5]; rate = [r["all"]["ops"] / r["secs"] for r in rs]; h = hist(rs); q = max(1, len(rs) // 5); a, z = rs[:q], rs[-q:]
    speed = lambda x: sum(r["all"]["ops"] for r in x) / sum(r["secs"] for r in x); span = rs[-1]["at"] - rs[0]["at"]
    return dict(minutes=round(sum(r["secs"] for r in rs) / 60, 1), ops=sum(h.values()), ops_s=round(speed(rs)), slowest_5s=round(min(rate)), fastest_5s=round(max(rate)), first_fifth_ops_s=round(speed(a)), last_fifth_ops_s=round(speed(z)),
        p50_ms=pct(h, .5) / 1e3, p99_ms=pct(h, .99) / 1e3, p999_ms=pct(h, .999) / 1e3, max_ms=max(r["all"]["max"] for r in rs) / 1e3, first_fifth_p99_ms=pct(hist(a), .99) / 1e3, last_fifth_p99_ms=pct(hist(z), .99) / 1e3,
        worst_5s_p99_ms=max(r["all"]["p99"] for r in rs) / 1e3, own_mb_start=rs[0]["own_mb"], own_mb_end=rs[-1]["own_mb"], own_mb_max=max(r["own_mb"] for r in rs), cache_mb_end=rs[-1]["cache_mb"],
        disk_mb_start=rs[0]["disk_mb"], disk_mb_end=rs[-1]["disk_mb"], disk_mb_max=max(r["disk_mb"] for r in rs), cores_used=round((rs[-1]["cpu_s"] - rs[0]["cpu_s"]) / span, 2), written_mb_s=round((rs[-1]["written_mb"] - rs[0]["written_mb"]) / span, 1), stolen_s=round(rs[-1]["stolen_s"] - rs[0]["stolen_s"], 1))
turns = []
for (db, rnd), p in T.items():
    t = dict(db=db, round=rnd)
    if "full" in p: t["full"] = stats(p["full"])
    if "paced" in p: t["paced"] = stats(p["paced"])
    if "end" in p:
        e = p["end"][0]; dl = p["delete-done"][0]; pick = lambda x: {k: x[k] for k in ("own_mb", "cache_mb", "disk_mb", "journal_mb")}
        gone = p["quiet"]; low = min(r["disk_mb"] for r in gone); settled = next(r["at"] for r in gone if r["disk_mb"] <= low * 1.02) - dl["at"]
        t["space"] = dict(loaded=pick(p["loaded"][0]), before_delete=pick(p["before-delete"][0]), deleted=2_000_000 * 8 // 10, delete_secs=dl["secs"], deletes_s=round(2_000_000 * .8 / dl["secs"]), right_after=pick(dl), after_2_min=pick(p["after-quiet"][0]), reusable_mb_after_2_min=p["after-quiet"][0]["reusable_mb"],
            secs_until_disk_settled=round(settled), compact=dict(secs=p["compact"][0]["secs"], result=p["compact"][0]["result"], after=pick(e)), documents_left=e["counted"], documents_expected=e["expected"], data_mb_left=e["data_mb"], average_document_bytes=e["avg_doc"])
        t["errors"] = dl["errs"]; t["out_of_memory"] = e["running"].split()[1]
    turns.append(t)
def fold(xs):
    if isinstance(xs[0], dict): return {k: fold([x[k] for x in xs]) for k in xs[0] if all(k in x for x in xs)}
    return dict(median=round(st.median(xs), 3), min=min(xs), max=max(xs)) if all(isinstance(x, (int, float)) for x in xs) else xs[0]
summary = {db: fold([{k: t[k] for k in ("full", "paced", "space") if k in t} for t in turns if t["db"] == db]) for db in dict.fromkeys(t["db"] for t in turns)}
over = [dict(db=db, round=rnd, phase=ph, points=[dict(minute=round((sum(r["secs"] for r in p[ph][:i])) / 60, 2), ops_s=round(sum(r["all"]["ops"] for r in g) / sum(r["secs"] for r in g)), p99_ms=pct(hist(g), .99) / 1e3, max_ms=max(r["all"]["max"] for r in g) / 1e3, own_mb=g[-1]["own_mb"], disk_mb=g[-1]["disk_mb"])
        for i in range(0, len(p[ph]), 6) for g in [p[ph][i:i + 6]] if sum(r["secs"] for r in g) > 10]) for (db, rnd), p in T.items() for ph in ("full", "paced") if ph in p]
after = [dict(db=db, round=rnd, points=[dict(second=round(r["at"] - p["delete-done"][0]["at"]), disk_mb=r["disk_mb"], own_mb=r["own_mb"]) for r in p["delete-done"] + p["quiet"] + p["compact"] + p["quiet2"]]) for (db, rnd), p in T.items() if "end" in p]
json.dump(dict(summary=summary, turns=turns, over_time_30s=over, after_delete=after), open(sys.argv[2], "w"), indent=1)
for t in turns: print(json.dumps(t))

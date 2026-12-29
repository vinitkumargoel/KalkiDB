import json,statistics as st,sys
R=[json.loads(l) for l in open("raw.jsonl")]
def mm(v): return {"median":round(st.median(v),1),"min":round(min(v),1),"max":round(max(v),1),"n":len(v)}
def cell(g):
    o={"rounds":len(g),"served_per_s":mm([x["r"]["served_in_time_s"] for x in g]),"unanswered":sum(x["r"]["unanswered"] for x in g),"errors":sum(x["r"]["errs"] for x in g)}
    o["kept_up"]=all(x["r"]["served_in_time_s"]>=.98*x["r"]["rate"] for x in g)
    for c in("all","reads","writes"):
        if c in g[0]["r"]: o[c+"_us"]={p:mm([x["r"][c][p] for x in g]) for p in("p50","p95","p99","p999","max")}
    k=[a for a in g[0]["after"] if a!="waits" and "max" not in a]
    o["background"]={a:mm([x["after"][a]-x["before"][a] for x in g]) for a in k}
    o["client_send_delay_us"]={p:mm([x["r"]["client_lag"][p] for x in g]) for p in("p50","p99","p999","max")}
    o["cpu_stolen_s"]=mm([x["steal"] for x in g]); return o
out={}
for ph in("sweep","steady"):
    for x in R:
        if x["phase"]!=ph: continue
        key=(ph,x["w"],x["server"],str(x["r"]["rate"]))
        d=out
        for k in key[:-1]: d=d.setdefault(k,{})
        d.setdefault(key[-1],[]).append(x)
for ph in out:
    for w in out[ph]:
        for s in out[ph][w]: out[ph][w][s]={r:cell(g) for r,g in out[ph][w][s].items()}
json.dump(out,open("summary.json","w"),indent=1)
def f(us): return f"{us/1000:.2f}" if us<10000 else f"{us/1000:,.0f}"
for ph in out:
    for w in out[ph]:
        rates=sorted({r for s in out[ph][w].values() for r in s},key=int)
        for cl in(["all_us"] if w!="mixed" else ["all_us","reads_us","writes_us"]):
            print(f"\n{ph} {w} {cl}, ms: KalkiDB / MongoDB\n| rate | p50 | p95 | p99 | p99.9 | max |\n|--:|--:|--:|--:|--:|--:|")
            for r in rates:
                row=[]
                for p in("p50","p95","p99","p999","max"):
                    row.append(" / ".join((f(c[cl][p]["median"])+("" if c["kept_up"] else "*")) if c else "-" for c in(out[ph][w].get(s,{}).get(r) for s in("kalkidb","mongodb"))))
                print(f"| {int(r):,} | "+" | ".join(row)+" |")

import json,subprocess
exec(open("summ.py").read().split("def f(us)")[0])
raw=R
LIM={"1ms":1000,"5ms":5000,"10ms":10000}
top={}
for w,d in out["sweep"].items():
    top[w]={}
    for s,c in d.items():
        top[w][s]={}
        for n,l in LIM.items():
            ok=0
            for r in sorted(c,key=int):      # the highest rate up to which every tested rate meets the limit
                if c[r]["kept_up"] and c[r]["all_us"]["p99"]["median"]<=l: ok=int(r)
                else: break
            top[w][s]["p99_within_"+n]=ok
        top[w][s]["highest_rate_tested"]=max(map(int,c)); ks=[int(r) for r in c if c[r]["kept_up"]]; top[w][s]["highest_rate_kept_up"]=max(ks)
tl=[{"round":x["round"],"server":x["server"],"rate":x["r"]["rate"],"p50_p99_max_us":x["r"]["timeline"],"events":[{"at_s":round(e[0]-x["r"]["wall"],1),"what":e[1],"file":e[2]} for e in x["events"]],"longest_background_ms":{k:v for k,v in x["after"].items() if "max" in k}} for x in raw if x["phase"]=="steady"]
meta={"scenario":"Response times at fixed request rates (open loop)","date":"2026-12-29","kalkidb":"main at 21a66c9, tuned build (tools/tuned.sh), sha256 5e8f279c589591c004c2fb882bdaa5ef3d1d10bb20bb3803ffcef1cdd266312b","mongodb":"9.0.9, Docker image mongo:9.0.9",
"cpu":"Intel Xeon at 2.30 GHz (family 6, model 167), virtual machine with 4 cores, 15 GB memory","kernel":"6.18.44","placement":"server on cores 0-1 in the same mongo:9.0.9 container image with 8 GB memory limit, client on cores 2-3, loopback",
"settings":"both servers' defaults, no users, no TLS, single server without a replica set; writes w:1, and j:false except in writej, which has j:true",
"data":"1 million documents of about 290 bytes, loaded anew before each workload in each round","connections":64,
"workloads":{"read":"find one document by _id","write":"half inserts, half updates by _id","mixed":"half reads, a quarter inserts, a quarter updates","writej":"write, confirmed on disk before the answer (j: true)"},
"method":"Requests are due at evenly spaced moments. Response time counts from the moment a request was due, so requests that wait behind a stall count in full. 2 s warm-up, 10 s measured per rate, 3 rounds in which the servers took turns going first. Rates rise until a server serves less than 98% of the requests in time; higher ones were skipped for it. Percentiles are per round; median, min and max are over the 3 rounds.",
"steady_runs":"130 s of mixed at a constant rate after updating half of all documents, so that KalkiDB's cleaning and MongoDB's checkpoints (every 60 s) both happened. MongoDB was not run at 60,000/s in these because it cannot keep up with that.",
"units":"microseconds unless named otherwise; kept_up false means the server fell behind in at least one round, and its times then depend on how long the test lasts",
"disk":"virtual disk, ext4 mounted with nobarrier, about 0.15 ms per fdatasync; a real disk that flushes its cache is slower, so j: true figures do not carry over"}
json.dump({"about":meta,"highest_rate_with_p99_within":top,"rates":out["sweep"],"steady":out["steady"],"steady_timelines_step_s":0.5,"steady_timelines":tl},open("latency.json","w"),indent=1)
def f(us): return f"{us/1000:.2f}" if us<9995 else f"{us/1000:,.0f}"
N={"read":"Reads by `_id`","write":"Writes (half inserts, half updates)","mixed":"Mixed (half reads, half writes)","writej":"Writes confirmed on disk (`j: true`)"}
o=[]
def table(ph,w,cl="all_us"):
    o.append("| Requests/s | p50 | p95 | p99 | p99.9 | Maximum | Maximum in any round |\n| ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
    d=out[ph][w]
    for r in sorted({r for s in d.values() for r in s},key=int):
        c=[d.get(s,{}).get(r) for s in("kalkidb","mongodb")]
        cell=lambda g: " / ".join((f(g(x[cl]))+("" if x["kept_up"] else "*")) if x else "–" for x in c)
        o.append(f"| {int(r):,} | "+" | ".join(cell(lambda y,p=p:y[p]["median"]) for p in("p50","p95","p99","p999","max"))+" | "+cell(lambda y:y["max"]["max"])+" |")
    o.append("")
o.append("## The highest rate at which 99% of requests are answered in time\n\n| Work | Limit | KalkiDB | MongoDB |\n| --- | ---: | ---: | ---: |")
lo={w:min(int(r) for r in out["sweep"][w]["kalkidb"]) for w in top}
for w in N:
    for n in("1ms","5ms"): v=[top[w][s]["p99_within_"+n] for s in("kalkidb","mongodb")]; o.append(f"| {N[w]} | {n[:-2]} ms | "+" | ".join((f"{x:,}" if x else f"below {lo[w]:,}")+("+" if x==max(map(int,out['sweep'][w][s])) and x else "") for x,s in zip(v,("kalkidb","mongodb")))+" |")
o.append("\nA + means that no higher rate was tested. Only the listed rates were tested, so the true limit lies between one and the next.\n")
for w in N: o.append(f"## {N[w]}\n\nMilliseconds, KalkiDB / MongoDB.\n"); table("sweep",w)
o.append("## Reads and writes apart, in the mixed work\n")
for cl in("reads_us","writes_us"): o.append(cl[:-3].capitalize()+":\n"); table("sweep","mixed",cl)
o.append("## 130 seconds at a constant rate, with checkpoints and cleaning\n"); table("steady","mixed")
for cl in("reads_us","writes_us"): o.append(cl[:-3].capitalize()+" only:\n"); table("steady","mixed",cl)
open("tables.md","w").write("\n".join(o)); print("\n".join(o)[:1800])
print("client delay p999/max worst",max(x["r"]["client_lag"]["p999"] for x in raw),max(x["r"]["client_lag"]["max"] for x in raw),"steal max",max(x["steal"] for x in raw),"unans",[(x["server"],x["w"],x["r"]["rate"],x["r"]["unanswered"]) for x in raw if x["r"]["unanswered"]],"errs",sum(x["r"]["errs"] for x in raw))
print(out["sweep"]["write"]["kalkidb"]["150000"]["served_per_s"],out["sweep"]["mixed"]["kalkidb"]["150000"]["all_us"]["p99"])

import json, statistics as st, collections, shop
R=[json.loads(l) for l in open("/home/user/b/results.jsonl")]; O="./"
def m(v): return dict(median=round(st.median(v),3),min=round(min(v),3),max=round(max(v),3))
SV=("mongodb","kalkidb"); rnds=lambda part: [r for r in R if r["part"]==part]
def table(part):
    t={}
    for q in shop.REPORTS:
        x={"kind":shop.REPORTS[q][0]}
        for k in ("first","second","steady"):
            x[k]={s:m([r[k] for r in rnds(part) if r["q"]==q and r["server"]==s]) for s in SV}; assert all(len([1 for r in rnds(part) if r["q"]==q and r["server"]==s])==3 for s in SV)
            x[k]["kalkidb_times_as_fast"]=round(x[k]["mongodb"]["median"]/x[k]["kalkidb"]["median"],2)
        t[q]=x
    return t
app,rep=table("app"),table("report2")
passes=lambda part:{s:{f"pass_{i+1}":m([r["passes"][i] for r in rnds(part+"-pass") if r["server"]==s]) for i in range(4)} for s in SV}
crowd={str(p):{s:{k:m([r[k] for r in rnds("crowd") if r["server"]==s and r["people"]==p]) for k in ("reports_s","p50","p95")} for s in SV} for p in (1,8,32)}
live={}
for rate in (0,1000,5000):
    live[str(rate)]={"reports_ms":{q:{s:m([r["ms"][q]["p50"] for r in rnds("live") if r["server"]==s and r["rate"]==rate and r["reports"]]) for s in SV} for q in rnds("live")[0]["ms"]}}
    if rate: live[str(rate)]["writes"]={("beside_reports" if b else "alone"):{s:{k:m([r[k] for r in rnds("live") if r["server"]==s and r["rate"]==rate and r["reports"]==b]) for k in ("done_s","write_p50","write_p99","late_p99","write_max")} for s in SV} for b in (False,True)}
hints={"Top 10 customers, with names":(683.7,294.6),"How many customers order how often":(341.1,160.4),"Export a month of orders, sorted":(1515.5,123.9),"Median and 95th percentile by channel":(419.2,389.1),"Orders and revenue by status":(221.0,234.4),"Revenue by month, two years":(388.3,379.8),"Revenue by country and channel":(259.5,260.2),"Order values in price bands":(422.3,408.5),"Revenue by day, last 30 days":(53.5,52.4)}
ans=json.load(open("/home/user/b/answers.json")); same=sum(q["exact"] for n in ans if not n.startswith("app-0") for q in ans[n].values()); total=sum(len(v) for v in ans.values())
wins=lambda t,k:sum(x[k]["kalkidb_times_as_fast"]>1.05 for x in t.values())
lose=lambda t,k:[q for q,x in t.items() if x[k]["kalkidb_times_as_fast"]<.95]
J={"scenario":"aggregation-reports","title":"Reports and dashboards (aggregation pipelines)","date":"2026-12-29","unit":"ms unless named otherwise","rounds":3,
 "versions":{"kalkidb":"0.1.1, main at 21a66c9, tuned build","mongodb":"9.0.9 (Docker image mongo:9.0.9)","client":"pymongo 4.20.3 with its C extension"},
 "machine":{"cpu":"Intel Xeon @ 2.30GHz, 4 cores, 15 GiB, cloud VM","kernel":"6.18.44","server_cpus":"0-1","client_cpus":"2-3","memory_limit":"8 GB container for each server"},
 "settings":"Defaults of both servers, in the same container image, over loopback, no users or TLS. Writes with w:1, journaled within about 100 ms by both.",
 "data":{"orders":shop.ORDERS,"customers":shop.CUSTOMERS,"products":shop.PRODUCTS,"orders_bson_mb":413,"about":"A made-up web shop over two years: 1 to 6 items in each order, 20 countries, uneven popularity, Decimal128 tax."},
 "indexes":{"everyday":[str(i) for i in shop.APP_INDEXES],"added_for_reports":[str(i) for i in shop.REPORT_INDEXES]},
 "what_the_times_mean":{"first":"first run after a restart, files in the system's cache","second":"the run after it, in which KalkiDB often makes its columns","steady":"median from the third run on, at least 3 and up to 2 seconds of them"},
 "answers":{"compared":total,"identical":same,"how":"full results, field order and types included, after each part of each round, also after 190,000 writes"},
 "pipelines":{q:json.loads(json.dumps(p,default=str)) for q,(k,p) in shop.REPORTS.items()},
 "everyday_indexes":app,"report_indexes":rep,"all_24_reports_in_a_row":{"everyday_indexes":passes("app"),"report_indexes":passes("report2")},
 "viewers":crowd,"while_writing":live,"mongodb_with_hint":{"note":"One extra run, not 3 rounds, report indexes; steady ms: MongoDB's own choice and with a hint for an index that suits","ms":{q:{"own_choice":a,"hint":b} for q,(a,b) in hints.items()}},
 "kalkidb_slower":{f"{n}/{k}":lose(t,k) for n,t in (("everyday_indexes",app),("report_indexes",rep)) for k in ("first","second","steady")},
 "issues":[162,163,164,153],"skipped":["other databases than MongoDB","replica sets and sharding","data larger than memory","unthrottled writers","an earlier set of report indexes, replaced because it suited MongoDB badly"]}
json.dump(J,open(O+"aggregation-reports.json","w"),indent=1)
f=lambda x:f"{x:,.0f}" if x>=100 else f"{x:.1f}" if x>=10 else f"{x:.2f}"
c=lambda x:f"{f(x['median'])} ({f(x['min'])} to {f(x['max'])})"; r=lambda v:f"{v:.0f}x" if v>=10 else f"{v:.1f}x"
L=[]; P=L.append
def tab(t,head):
    P(f"| {head} | MongoDB first | KalkiDB first | | MongoDB second | KalkiDB second | | MongoDB after that | KalkiDB after that | |"); P("| --- |"+" ---: |"*9)
    for q,x in t.items(): P(f"| {q} | "+" | ".join(f"{c(x[k]['mongodb'])} | {c(x[k]['kalkidb'])} | {r(x[k]['kalkidb_times_as_fast'])}" for k in ("first","second","steady"))+" |")
    P("")
ap,rp=passes("app"),passes("report2")
P("# Reports and dashboards: KalkiDB and MongoDB 9.0.9\n")
P(f"24 aggregation reports over a made-up web shop: 1 million orders, 100,000 customers, 5,000 products. Milliseconds, median (min to max) of 3 rounds in turns, 29 December 2026. The last column of each group is how many times as fast KalkiDB is; below 1 it is slower.\n")
P(f"- **Same answers:** {same:,} of {total:,} compared results are identical, down to the last digit and the order of the fields, also after 190,000 writes.")
P(f"- **With an ordinary application's indexes**, KalkiDB is faster in {wins(app,'first')} of 24 reports on the first run, {wins(app,'second')} on the second and {wins(app,'steady')} from the third on. {len(lose(app,'second'))} are slower on the second run; the others are within 5% of each other.")
P(f"- **All 24 in a row** after a restart: {ap['kalkidb']['pass_1']['median']/1000:.1f} s against MongoDB's {ap['mongodb']['pass_1']['median']/1000:.1f} s, and {ap['kalkidb']['pass_4']['median']/1000:.1f} against {ap['mongodb']['pass_4']['median']/1000:.1f} s the fourth time. The slow reports set that time, so it is about {ap['mongodb']['pass_4']['median']/ap['kalkidb']['pass_4']['median']:.0f}x and not the 26x to 275x of the best ones.")
P("- **The lead depends on the report.** After two runs, 10 of the 24 are 26x to 275x as fast: totals, filters and top lists over plain fields. Exact decimals and percentiles are 6.3x. Joins and lines inside arrays are 1.6x to 5.4x, groups by customer 1.0x to 2.3x, and the other five 1.1x to 2.1x (price bands, delivery time, one customer's orders, the `$facet` dashboard and the export).\n")
P("## Where KalkiDB loses\n")
P(f"- **The second run.** KalkiDB copies searched fields into memory then. Slower than MongoDB there, with everyday indexes: {'; '.join(lose(app,'second'))}. Revenue by day takes 14 ms, then 115, then 1.1.")
P(f"- **With indexes made for the reports**, \"Key figures\" takes {f(rep['Key figures, four conditions']['steady']['kalkidb']['median'])} ms against MongoDB's {f(rep['Key figures, four conditions']['steady']['mongodb']['median'])}. Without that index KalkiDB takes 1.9 ms: it picks the slower way ([#163](https://github.com/vinitkumargoel/KalkiDB/issues/163)).")
P(f"- **The sorted export** gets slower in both when there is an index on the total: KalkiDB from 93 to {f(rep['Export a month of orders, sorted']['steady']['kalkidb']['median'])} ms ([#164](https://github.com/vinitkumargoel/KalkiDB/issues/164)), MongoDB from 125 to {f(rep['Export a month of orders, sorted']['steady']['mongodb']['median'])}. With a hint for the right index MongoDB takes 124, so don't quote the 4.3x of that row as a strength.")
P("- **Delivery time by country** is slower on repeats than on its first run, 278 and then 366 ms ([#162](https://github.com/vinitkumargoel/KalkiDB/issues/162)).")
P("- **Top 10 customers** is a tie without a report index. With the index and a hint, MongoDB needs 295 ms instead of 684, and \"How many customers order how often\" 160 instead of 341, about the same as KalkiDB's 149. One extra run, in the JSON.\n")
P("## Everyday indexes\n\nOn orders: `{customer: 1, created: -1}` and `{created: -1}`.\n"); tab(app,"Report")
P("## With 9 more indexes made for the reports\n"); tab(rep,"Report")
P("## Several people look at reports at once\n\n10 of the reports by turns for 20 seconds, everyday indexes, both servers warm.\n\n| Viewers | MongoDB, reports/s | KalkiDB, reports/s | | MongoDB, slowest 5% from, ms | KalkiDB, ms |\n| ---: | ---: | ---: | ---: | ---: | ---: |")
for p,x in crowd.items(): P(f"| {p} | {c(x['mongodb']['reports_s'])} | {c(x['kalkidb']['reports_s'])} | {r(x['mongodb']['reports_s']['median'] and x['kalkidb']['reports_s']['median']/x['mongodb']['reports_s']['median'])} | {c(x['mongodb']['p95'])} | {c(x['kalkidb']['p95'])} |")
P("\nOne report of the ten, the top 10 products, takes about 750 ms on KalkiDB and so sets most of its pace.\n")
P("## Reports while writes go on\n\nHalf new orders and half changed ones, on a timetable, while one client asks for one report after the other. Milliseconds, median of the rounds' medians.\n\n| Report | MongoDB, no writes | KalkiDB, no writes | MongoDB, 1,000/s | KalkiDB, 1,000/s | MongoDB, 5,000/s | KalkiDB, 5,000/s | at 5,000/s |\n| --- |"+" ---: |"*7)
for q in live["0"]["reports_ms"]:
    z=[live[k]["reports_ms"][q][s]["median"] for k in ("0","1000","5000") for s in SV]; P(f"| {q} | "+" | ".join(map(f,z))+f" | {r(z[4]/z[5])} |")
P("\n| Writes | | MongoDB, slowest 1% from, ms | KalkiDB, ms |\n| ---: | --- | ---: | ---: |")
for k in ("1000","5000"):
    for b,n in (("alone","no reports"),("beside_reports","beside reports")): w=live[k]["writes"][b]; P(f"| {int(k):,}/s | {n} | {c(w['mongodb']['write_p99'])} | {c(w['kalkidb']['write_p99'])} |")
lk,lm=[f(live["5000"]["writes"]["beside_reports"][x]["late_p99"]["median"]) for x in ("kalkidb","mongodb")]
P(f"\nThese count from the moment a write was sent. Both kept up with the timetable at both speeds. Counted from when a write was due, the slowest 1% beside reports at 5,000/s took {lk} ms or more on KalkiDB and {lm} on MongoDB, which includes waiting in the client. How fast either can write beside reports was not measured.\n")
P("""## How it was measured

- KalkiDB 0.1.1, main at 21a66c9, tuned build. MongoDB 9.0.9. Both in the same container image with 2 cores and 8 GB, default settings and default durability (a power cut may lose about 100 ms). pymongo 4.20.3 on the other 2 cores.
- Intel Xeon at 2.30 GHz, 4 cores, 15 GiB, a cloud VM. Don't set these numbers beside those of other machines.
- Every round loads fresh data. Before each report the server restarts, with its files in the system's cache. So the first run is without the server's own cache, but not from a cold disk.
- The first set of report indexes suited MongoDB badly, so it was replaced and the rounds already done were run again at the end. The old numbers are not in the tables, and in that part the servers did not strictly take turns.
- MongoDB reads a covering index for an unfiltered group only when given a hint, and of the 8 reports tried that way, 2 got about twice as fast.
- Not covered: data larger than memory, replica sets, sharding, unlimited writers.
- Everything is in `aggregation-reports.json`; the scripts and raw results are in `aggregation-reports/`.""")
open(O+"aggregation-reports.md","w").write("\n".join(L)+"\n")

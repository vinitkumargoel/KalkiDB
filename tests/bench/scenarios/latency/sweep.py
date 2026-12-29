import json,sys,threading,datetime; from srv import *
OUT=sys.argv[1]; ROUNDS=[int(x) for x in sys.argv[2].split(",")]; PH=sys.argv[3].split(","); SECS=sys.argv[4] if len(sys.argv)>4 else "12"; STEADY=sys.argv[5] if len(sys.argv)>5 else "130"
HI=[2000,5000,10000,15000,20000,30000,40000,60000,100000,150000]
RATES={"read":HI,"write":HI,"mixed":HI,"writej":[500,1000,2000,5000,10000,20000,40000]}
def steal(): return int(open("/proc/stat").readline().split()[8])/100
def work(c,n):
    s=c.admin.command("serverStatus")
    if n=="mongodb": k=s["wiredTiger"]["checkpoint"]; return {"checkpoints":k["total succeed number of checkpoints"],"checkpoint_ms":k["total time (msecs)"],"checkpoint_max_ms":k["max time (msecs)"]}
    k=s["kalkidb"]["internalWork"]; w=s["kalkidb"].get("waits") or {}
    return {"cleanings":k["cleaning"]["runs"],"cleaning_ms":k["cleaning"]["totalMicros"]/1000,"cleaning_max_ms":k["cleaning"]["longestMicros"]/1000,"flushes":k["diskFlush"]["runs"],"flush_max_ms":k["diskFlush"]["longestMicros"]/1000,"waits":{a:b for a,b in w.items() if b}}
def rec(**k):
    open(OUT,"a").write(json.dumps(k,default=str)+"\n"); a=k["r"]["all"]
    print(datetime.datetime.now().strftime("%H:%M:%S"),k["round"],k["server"],k["w"],k["r"]["rate"],"served",k["r"]["served_in_time_s"],"p50 %s p99 %s p999 %s max %s"%(a["p50"],a["p99"],a["p999"],a["max"]),"errs",k["r"]["errs"],"gap",k["r"]["client_gap_max_us"],"steal",k["steal"],{x:k["after"][x] for x in list(k["after"])[:2]},flush=True)
def run(c,n,rnd,w,rate,secs,tl,warm="2",ev=None):
    b=work(c,n); s=steal()
    x=json.loads(sh("taskset","-c","2,3",W+"/open",str(P),w.rstrip("j"),"64","2",str(rate),warm,str(secs),"1000000",str(int(w[-1]=="j")),str(tl)))
    rec(round=rnd,server=n,w=w,phase="steady" if tl else "sweep",r=x,steal=round(steal()-s,2),before=b,after=work(c,n),events=ev); return x
def fresh(n):
    c=start(n); load(); c.admin.command("fsync"); time.sleep(1.5); return c
def watch(ev,end):
    d=W+"/data"; seen=set(os.listdir(d)); last=0
    while not end:
        time.sleep(.5); now=set(os.listdir(d))
        for f in seen-now: ev.append([round(time.time(),2),"file gone",f])
        seen=now
        if os.path.exists(d+"/WiredTiger.turtle"):
            m=os.stat(d+"/WiredTiger.turtle").st_mtime
            if m!=last and last: ev.append([round(m,2),"checkpoint done",""])
            last=m
for rnd in ROUNDS:
    order=["kalkidb","mongodb"] if rnd%2 else ["mongodb","kalkidb"]
    for w in PH:
        for n in order:
            if w.startswith("steady"):
                rate=int(w[6:]); 
                if n=="mongodb" and rate>20000: continue
                c=fresh(n); c.bench.docs.update_many({"active":True},{"$inc":{"age":1}}); c.admin.command("fsync"); time.sleep(3)
                ev,end=[],[]; t=threading.Thread(target=watch,args=(ev,end)); t.start(); run(c,n,rnd,"mixed",rate,STEADY,1,"3",ev); end.append(1); t.join()
            else:
                c=fresh(n)
                for r in RATES[w]:
                    if run(c,n,rnd,w,r,SECS,0)["served_in_time_s"]<.98*r: break
stop()

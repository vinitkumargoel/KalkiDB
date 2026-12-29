import sys,json; from bench import *
what=sys.argv[1]; out=sys.argv[2]; N=int(sys.argv[3])
OLD=H+"/old/target/release/sandpiperdb"; NEW=H+"/new-target/release/kalkidb"
def go(rnd,i,kinds,k,**a):
    for kind in (kinds if (rnd+i)%2 else kinds[::-1]):
        env=None
        if a.get("sync_delay_us"): env={"SYNC_DELAY_US":str(a["sync_delay_us"]),"LD_PRELOAD":"/cut.so" if kind=="mongodb" else H+"/cut.so"}
        x=cell(kind,*k,rnd=rnd,env=env,name={OLD:"old-plain",NEW:"new-plain"}.get(kind),**a); open(out,"a").write(json.dumps(x)+"\n")
        print(rnd,x["server"],*k,x["ops_s"],"p50",x["p50_us"],"p99",x["p99_us"],"syncs",x["syncs"],"cpu",x["server_cpu"],"errs",x["errs"],flush=True)
for r in range(4,4+N):
    if what=="close":
        for i,k in enumerate([("insert","j",False,1,1),("insert","j",False,8,1),("update","j",False,1,1)]): go(r,i,["kalkidb","mongodb"],k)
    if what=="slow":
        for i,k in enumerate([("insert","j",False,c,b) for b in (1,100) for c in (1,8,64)]): go(r-3,i,["kalkidb","mongodb"],k,sync_delay_us=1000)
    if what=="oldnew":
        for i,k in enumerate([("insert","j",False,1,1),("insert","j",False,4,1),("insert","j",False,64,1),("insert","w1",False,1,1)]): go(r-3,i,[OLD,NEW],k)

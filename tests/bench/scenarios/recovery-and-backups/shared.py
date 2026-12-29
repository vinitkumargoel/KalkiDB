import json, os, shutil, signal, socket, struct, subprocess as sp, sys, time
sys.path.insert(0, os.path.abspath(__file__).split("/bench/")[0])
from common.wire import Wire
import bson
B="/root/b"; D=B+"/data"; PORT=27700
OUT=os.environ.get("OUT", B+"/raw.jsonl")
def rec(**k):
    l=json.dumps(k); print(l,flush=True); open(OUT,"a").write(l+"\n")
def mix(x):
    M=2**64-1; x^=x>>30; x=x*0xbf58476d1ce4e5b9&M; x^=x>>27; x=x*0x94d049bb133111eb&M; return x^x>>31
def oid(i): return bson.ObjectId(struct.pack("<QI",mix(i+1),i))
class Quick(Wire):
    """Wire, but one attempt to connect, without its waits of 100 ms."""
    def __init__(s,timeout=600):
        s.sock=socket.create_connection(("127.0.0.1",PORT),timeout); s.sock.setsockopt(socket.IPPROTO_TCP,socket.TCP_NODELAY,1); s.id=0
class Server:
    def __init__(s,db,name,wait=True):
        s.db=db; s.dir=f"{D}/{name}"; os.makedirs(s.dir,exist_ok=True)
        cmd=[B+"/kalkidb","--port",str(PORT),"--dbpath",s.dir,"--threads","2","--dashboard","off"] if db=="kalkidb" else ["chroot",B+"/mroot","/usr/bin/mongod","--dbpath","/bench/"+name,"--port",str(PORT),"--bind_ip","127.0.0.1"]
        s.t=time.time(); s.p=sp.Popen(["taskset","-c","0,1",*cmd],stdout=open(f"{B}/{db}.log","w"),stderr=sp.STDOUT)
        if wait: s.first=s.answer({"ping":1,"$db":"admin"})
    def answer(s,cmd):
        while True:
            assert s.p.poll() is None, "server ended: "+open(f"{B}/{s.db}.log").read()[-1500:]
            try: w=Quick(); r=w.run(cmd); w.close(); assert r["ok"]==1,r; s.r=r; return time.time()-s.t
            except (OSError,Exception) as e:
                if isinstance(e,AssertionError): raise
                time.sleep(.001)
    def run(s,cmd):
        w=Quick(); r=w.run(cmd); w.close(); assert r.get("ok")==1,r; return r
    def stop(s): t=time.time(); s.p.terminate(); s.p.wait(); return time.time()-t
    def kill(s): s.p.kill(); s.p.wait()
def cold(): os.sync(); open("/proc/sys/vm/drop_caches","w").write("3")
def du(d): return int(sp.run(["du","-s","-B1",d],capture_output=True,text=True).stdout.split()[0])
def load(w,conns,threads,secs,n,j=0,cpus="2,3",**env):
    r=sp.run(["taskset","-c",cpus,B+"/load2",str(PORT),w,str(conns),str(threads),str(secs),str(n),str(j)],capture_output=True,text=True,env={**os.environ,**{k:str(v) for k,v in env.items()}})
    assert r.returncode==0,(w,r.stderr,r.stdout); return json.loads(r.stdout)
def rm(name): shutil.rmtree(f"{D}/{name}",ignore_errors=True)
def cp(a,b): rm(b); sp.run(["cp","-r",f"{D}/{a}",f"{D}/{b}"],check=True)
INDEX={"createIndexes":"docs","indexes":[{"key":{"group":1,"created":-1},"name":"i"}],"$db":"bench"}
def dbs(rnd): return ["kalkidb","mongodb"] if rnd%2 else ["mongodb","kalkidb"]
def pristine(db,n):
    """N documents and one index, stopped cleanly; made once."""
    name=f"{db}-{n}"
    if os.path.exists(f"{D}/{name}.ok"): return name
    rm(name); s=Server(db,name); x=load("load",8,2,0,n); t=time.time(); s.run(INDEX); i=time.time()-t; s.run({"fsync":1,"$db":"admin"}); x["stop"]=s.stop()
    os.sync(); rec(test="prepare",db=db,n=n,index_s=round(i,2),disk=du(f"{D}/{name}"),**x); open(f"{D}/{name}.ok","w"); return name

"""impact.py N ROUND: 64 connections on CPU 2 ask without pause while a backup's client runs on CPU 3; the server has CPUs 0-1.
alone / during mongodump (load ends before the dump does) / an 8 s window with a whole copy of the files in it."""
from shared import *
import threading
n,rnd=int(sys.argv[1]),int(sys.argv[2])
for db in dbs(rnd):
    p=pristine(db,n); cp(p,"run"); os.sync(); s=Server(db,"run"); load("read",64,1,6,n,cpus="2")
    for w in "read","mixed":
        def r(way,x,**k): rec(test="impact",db=db,n=n,round=rnd,work=w,way=way,**x,**k)
        r("alone",load(w,64,1,8,n,cpus="2"))
        d=sp.Popen(["taskset","-c","3","chroot",B+"/mroot","/usr/bin/mongodump","--host","127.0.0.1","--port",str(PORT),"--db","bench","--archive=/bench/dump"],stdout=sp.DEVNULL,stderr=sp.DEVNULL); t=time.time(); time.sleep(.7)
        x=load(w,64,1,4,n,cpus="2"); still=d.poll() is None; d.wait(); full=time.time()-t; os.remove(D+"/dump"); r("dump",x,dump_ran_throughout=still,dump_s=round(full,2)); os.sync(); time.sleep(1)
        info={}
        def files():
            time.sleep(2); t=time.time()
            if db=="kalkidb": s.run({"createBackup":1,"backupDir":D+"/snap","$db":"admin"}); src="/snap"
            else: s.run({"fsync":1,"lock":True,"$db":"admin"}); src="/run"
            info["command_s"]=round(time.time()-t,4); sp.run(["taskset","-c","3","cp","-r",D+src,D+"/copy"],check=True)
            if db=="mongodb": s.run({"fsyncUnlock":1,"$db":"admin"})
            info["copy_done_s"]=round(time.time()-t,3)
        th=threading.Thread(target=files); th.start(); x=load(w,64,1,8,n,cpus="2"); th.join(); r("files",x,**info); rm("copy"); rm("snap"); os.sync(); time.sleep(1)
    s.stop(); rm("run")

"""stall.py DB COUNT: the slowest request in 2.5 s windows with 64 mixed connections, by turns with and without a createBackup (command only, no copying)."""
from common import *
import threading
db="kalkidb"; n=5000000; p=pristine(db,n); cp(p,"run"); os.sync(); s=Server(db,"run"); load("read",64,1,4,n,cpus="2")
for i in range(int(sys.argv[1])):
    for b in 0,1:
        info={}
        def f():
            time.sleep(1); t=time.time(); s.run({"createBackup":1,"backupDir":D+"/snap","$db":"admin"}); info["command_s"]=round(time.time()-t,4)
        th=threading.Thread(target=f) if b else None
        if b: th.start()
        x=load("mixed",64,1,2.5,n,cpus="2")
        if b: th.join(); rm("snap")
        rec(test="stall",db=db,n=n,round=i+1,backup=bool(b),max_us=x["max_us"],p999_us=x["p999_us"],ops_s=x["ops_s"],**info); time.sleep(.5)
s.stop(); rm("run")

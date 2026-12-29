"""Does each level sync? 1: strace with one client. Every reply to an insert must come after a completed fdatasync/fsync begun after the request arrived.
2: power cut: only synced contents survive (cut.c); 16 clients write, SIGKILL, start on the shadow, look for every answered document."""
import sys, re, os, json, time, threading, shutil, signal, subprocess, pymongo
from pymongo.write_concern import WriteConcern
from bench import *
WC = {"w1": dict(w=1, j=False), "j": dict(w=1, j=True), "majority": dict(w="majority")}
def trace(kind, lv, repl, n=200):
    s = Server(kind, repl); cl = s.c.bench.docs.with_options(write_concern=WriteConcern(**WC[lv])); cl.insert_one({"x": 0}); time.sleep(.5)
    f = H + "/trace.txt"
    t = subprocess.Popen(["strace", "-f", "-tt", "-T", "-s", "60", "-o", f, "-p", str(s.pid()), "-e", "trace=fdatasync,fsync,sendto,sendmsg,write,writev,recvfrom,recvmsg,read,readv,pwrite64,pwritev"], stderr=subprocess.DEVNULL); time.sleep(1.5)
    for i in range(n): cl.insert_one({"tag": "MARK%04d" % i})
    t.send_signal(signal.SIGINT); t.wait(); s.stop()
    # order of lines is order of events; an unfinished sync ends at its 'resumed' line
    lines = open(f, errors="replace").read().splitlines(); ok = bad = 0; got = False; began = {}; synced = False; syncs = 0
    for l in lines:
        pid = l.split()[0]
        if re.search(r"(recv\w+|read)\b.*(insert)", l) : got, synced, began = True, False, {}; continue
        m = re.search(r"(fdatasync|fsync)\(", l)
        if m:
            if "unfinished" in l: began[pid] = 1
            else: syncs += 1; synced = True
            continue
        if re.search(r"<\.\.\. (fdatasync|fsync) resumed", l):
            syncs += 1
            if pid in began: synced = True
            continue
        if got and re.search(r"(send\w+|write|writev)\(.*\\1\\0\\0\\0|(sendto|sendmsg)\(", l):
            ok += synced; bad += not synced; got = False
    return dict(test="trace", server=kind, level=lv, repl=repl, inserts=n, replies_after_a_sync=ok, replies_without=bad, syncs=syncs)
def cut(kind, lv, repl, secs=4):
    s = Server(kind, repl); s.c.bench.docs.insert_one({"_id": "first"}); s.stop()
    sh = s.d + "-shadow"; shutil.rmtree(sh, ignore_errors=True); shutil.copytree(s.d, sh)
    s = Server(kind, repl, dict(LD_PRELOAD="/cut.so" if s.mongo else H + "/cut.so", CUT_DATA=s.inner, CUT_SHADOW=s.inner + "-shadow"), fresh=False)
    acked = [[] for _ in range(16)]; go = True
    def w(t):
        c = pymongo.MongoClient("127.0.0.1", PORT, directConnection=True, retryWrites=False, serverSelectionTimeoutMS=1000).bench.docs.with_options(write_concern=WriteConcern(**WC[lv])); i = 0
        while go:
            try: c.insert_one({"_id": f"{t}-{i}", "p": "x" * 100})
            except Exception: return
            acked[t].append(i); i += 1
    ts = [threading.Thread(target=w, args=(t,)) for t in range(16)]; [t.start() for t in ts]; time.sleep(secs + .037)
    os.kill(s.pid(), signal.SIGKILL); s.p.wait(); go = False; [t.join() for t in ts]
    shutil.rmtree(s.d); os.rename(sh, s.d); s = Server(kind, repl, fresh=False)
    have = {d["_id"] for d in s.c.bench.docs.find({}, {"_id": 1})}; n = sum(map(len, acked)); lost = sum(f"{t}-{i}" not in have for t in range(16) for i in acked[t]); s.stop()
    return dict(test="cut", server=kind, level=lv, repl=repl, answered=n, lost=lost)
if __name__ == "__main__":
    shutil.copy(H + "/cut.so", H + "/mongo/cut.so")
    for test in sys.argv[2:] or ["trace", "cut"]:
        for kind in ("kalkidb", "mongodb"):
            for lv, repl in (("w1", False), ("j", False), ("w1", True), ("majority", True)):
                r = globals()[test](kind, lv, repl); print(json.dumps(r), flush=True); open(sys.argv[1], "a").write(json.dumps(r) + "\n")

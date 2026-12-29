"""Disk space with compression: KalkiDB with --compress on btrfs, MongoDB with zstd on ext4. usage: small.py <results.jsonl> [case...]"""
import json, os, subprocess as sp, sys, time
import bench, gen
from bench import sh, P, BOX, IMAGE, HERE, DATA
out = sys.argv[1]; IMG = "/home/user/w/btrfs.img"; MNT = "/home/user/w/btrfs"
class Small(bench.Server):
    def __init__(self, name):
        import pymongo
        self.name = name; sh("docker", "rm", "-f", BOX, ok=False)
        if name == "kalkidb":
            sh("umount", MNT, ok=False); os.makedirs(MNT, exist_ok=True); sh("rm", "-f", IMG); sh("truncate", "-s", "8G", IMG); sh("mkfs.btrfs", "-q", IMG); sh("mount", "-o", "loop,noatime", IMG, MNT); d = MNT
        else: d = bench.DB; sh("rm", "-rf", d); os.makedirs(d)
        self.d = d; cmd = ["/kalkidb", "--compress"] if name == "kalkidb" else ["mongod", "--wiredTigerCollectionBlockCompressor", "zstd"]
        sh("docker", "run", "-d", "--name", BOX, "--network", "host", "--cpuset-cpus", "0,1", "--memory", "4g", "--memory-swap", "4g", "--user", "root", "-v", f"{d}:/data/db", "-v", f"{HERE}/../kalkidb:/kalkidb:ro", "--entrypoint", cmd[0], IMAGE, *cmd[1:], "--dbpath", "/data/db", "--port", str(P), "--bind_ip", "127.0.0.1")
        self.c = pymongo.MongoClient("127.0.0.1", P, directConnection=True, serverSelectionTimeoutMS=30000); self.c.admin.command("ping")
def used(): return int(next(l for l in sh("btrfs", "filesystem", "df", "-b", MNT).splitlines() if l.startswith("Data")).split("used=")[1]) / 1e6
for case in sys.argv[2:]:
    for name in "kalkidb", "mongodb":
        s = Small(name); size = gen.SIZES[case.split("-")[2]]; open("/tmp/tpl2", "wb").write(b"x")
        r = sp.run([HERE + "/client", str(P), "load", "4", "2", "0", "0", f"{DATA}/{case}", "/tmp/tpl2", str(max(1, min(500, 4_000_000 // size))), "0", "0"], capture_output=True, text=True); assert r.returncode == 0, r.stderr
        s.flush(); x = {}
        if name == "kalkidb":
            last, same = None, 0
            for _ in range(60):
                time.sleep(1); os.sync(); u = used(); same = same + 1 if u == last else 0; last = u
                if same >= 6: break
            x = {"disk_all": round(u, 1), "segments_compressed": s.c.admin.command("serverStatus")["kalkidb"].get("segmentsCompressed")}
        else: bench.DB = s.d; k = s.disk(); x = {"disk_all": k["all"], "disk_without_journal": k["without_journal"]}
        line = json.dumps({"case": case, "server": name, **x}); print(line, flush=True); open(out, "a").write(line + "\n")
        s.c.close(); sh("docker", "stop", BOX); sh("docker", "rm", "-f", BOX)
        if name == "kalkidb": sh("umount", MNT); os.remove(IMG)
        else: sh("rm", "-rf", bench.DB)

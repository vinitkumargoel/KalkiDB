#!/usr/bin/env python3
"""Starts MongoDB 9.0.9 and KalkiDB alike: replica sets of one member with a key file, --auth and TLS for those who ask.

  python3 servers.py start [mongodb|kalkidb]    both on empty folders, with the first user boss/boss-pw and the certificates in $DATA/certs
  python3 servers.py stop [mongodb|kalkidb]     ends them
  python3 servers.py restart kalkidb [kill]     the same folder again, after a normal stop or after SIGKILL
  python3 servers.py size                       memory and disk of each

DATA (default /tmp/login), KALKIDB (the program), CORES (for taskset, e.g. 0,1), MEMORY (GB, a control group of its own) and CACHE (GB, for MongoDB's cache) change the defaults.
Only starts and stops its own processes, by the numbers in $DATA/*.pid."""
import os, shutil, signal, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path[:0] = [os.path.join(HERE, "../../harness"), os.path.join(HERE, "../../security")]
DATA = os.environ.get("DATA", "/tmp/login")
OURS = os.environ.get("KALKIDB", os.path.join(HERE, "../../../target/release/kalkidb"))
PORTS = {"mongodb": 28101, "kalkidb": 28102}
CERTS = f"{DATA}/certs"


def certificates():
    if os.path.exists(f"{CERTS}/done"): return
    from certs import CLIENT, SERVER, Certificates
    shutil.rmtree(CERTS, ignore_errors=True)
    c = Certificates(CERTS)
    c.make("ca", [("O", "login"), ("CN", "authority")], ca=True)
    c.make("other_ca", [("O", "login"), ("CN", "authority")], ca=True)
    c.make("server", [("O", "servers"), ("OU", "db"), ("CN", "localhost")], by="ca")
    c.make("server2", [("O", "servers"), ("OU", "db"), ("CN", "localhost")], by="ca")
    c.make("service", [("O", "platform"), ("OU", "services"), ("CN", "token-service")], by="ca")
    c.make("roles", [("O", "platform"), ("OU", "services"), ("CN", "from-certificate")], by="ca", roles=[("sessions_reader", "admin"), ("read", "login")])
    c.make("stranger", [("O", "platform"), ("OU", "services"), ("CN", "token-service")], by="other_ca")
    c.make("expired", [("O", "platform"), ("OU", "services"), ("CN", "token-service")], by="ca", start=-60, end=-2)
    with open(f"{CERTS}/key", "w") as f: f.write("bG9naW4gcGxhdGZvcm0gdGVzdCBrZXkgZmlsZQ==\n")
    os.chmod(f"{CERTS}/key", 0o600)
    open(f"{CERTS}/done", "w").close()


def command(name):
    if name == "mongodb":
        from mongodb import program
        cmd = [*program("mongod"), "--wiredTigerCacheSizeGB", os.environ.get("CACHE", "2"), "--setParameter", "ttlMonitorSleepSecs=1"]
    else:
        cmd = [OURS, "--dashboard", "off", "--setParameter", "ttlMonitorSleepSecs=1"]
    cores = os.environ.get("CORES")
    return (["taskset", "-c", cores] if cores else []) + cmd + [
        "--port", str(PORTS[name]), "--dbpath", f"{DATA}/{name}", "--replSet", "rs0", "--bind_ip", "127.0.0.1", "--auth", "--keyFile", f"{CERTS}/key",
        "--tlsMode", "preferTLS", "--tlsCertificateKeyFile", f"{CERTS}/server.pem", "--tlsCAFile", f"{CERTS}/ca.pem", "--tlsAllowConnectionsWithoutCertificates",
        "--setParameter", "authenticationMechanisms=SCRAM-SHA-1,SCRAM-SHA-256,MONGODB-X509"]


def pid(name):
    try: n = int(open(f"{DATA}/{name}.pid").read())
    except (OSError, ValueError): return None
    try: os.kill(n, 0)
    except OSError: return None
    try:
        if open(f"/proc/{n}/stat").read().rsplit(")", 1)[1].split()[0] == "Z": return None
    except OSError: return None
    return n


def stop(name, sig=signal.SIGTERM):
    n = pid(name)
    if n is None: return
    os.kill(n, sig)
    for _ in range(600):
        if pid(name) is None: return time.sleep(.5)   # its last threads may still hold the folder
        time.sleep(.05)
    raise SystemExit(f"{name} does not stop")


def limited():
    """Puts the process that is about to start into a control group (version 1 or 2) with MEMORY GB."""
    v1 = "/sys/fs/cgroup/memory"
    group = f"{v1 if os.path.isdir(v1) else '/sys/fs/cgroup'}/login"
    os.makedirs(group, exist_ok=True)
    with open(f"{group}/{'memory.limit_in_bytes' if group.startswith(v1) else 'memory.max'}", "w") as f: f.write(str(int(float(os.environ["MEMORY"]) * 2**30)))
    with open(f"{group}/cgroup.procs", "w") as f: f.write(str(os.getpid()))


def run(name):
    log = open(f"{DATA}/{name}.log", "ab")
    p = subprocess.Popen(command(name), stdout=log, stderr=log, stdin=subprocess.DEVNULL, start_new_session=True, preexec_fn=limited if os.environ.get("MEMORY") else None)
    with open(f"{DATA}/{name}.pid", "w") as f: f.write(str(p.pid))
    return p


def start(name):
    stop(name)
    shutil.rmtree(f"{DATA}/{name}", ignore_errors=True)
    os.makedirs(f"{DATA}/{name}")
    certificates()
    run(name)
    subprocess.run(["node", os.path.join(HERE, "lib.js"), "first", str(PORTS[name])], check=True)


def size():
    for name in PORTS:
        n = pid(name)
        if n is None: continue
        v = dict(l.split(":", 1) for l in open(f"/proc/{n}/status") if ":" in l)
        mb = lambda k: int(v[k].split()[0]) // 1024
        disk = int(subprocess.run(["du", "-sm", f"{DATA}/{name}"], capture_output=True, text=True).stdout.split()[0])
        print(f'{{"server": "{name}", "memoryMB": {mb("RssAnon")}, "withFileCacheMB": {mb("VmRSS")}, "peakMB": {mb("VmHWM")}, "diskMB": {disk}}}')


if __name__ == "__main__":
    what, *rest = sys.argv[1:] or ["help"]
    names = [r for r in rest if r in PORTS] or list(PORTS)
    if what == "start": [start(n) for n in names]
    elif what == "stop": [stop(n) for n in names]
    elif what == "restart": [(stop(n, signal.SIGKILL if "kill" in rest else signal.SIGTERM), run(n)) for n in names]
    elif what == "size": size()
    else: print(__doc__)

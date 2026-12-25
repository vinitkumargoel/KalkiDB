"""Real MongoDB and its tools, taken once from the official Docker image and kept in ~/.cache."""
import concurrent.futures, hashlib, json, os, shutil, sys, tarfile, tempfile, time, urllib.error, urllib.request

VERSION = "9.0.9"
HOME = os.environ.get("HARNESS_CACHE", os.path.expanduser("~/.cache/sandpiperdb-harness"))
ROOT = f"{HOME}/mongodb-{VERSION}"
HUB = "https://registry-1.docker.io/v2/library/mongo"
KINDS = ("application/vnd.oci.image.index.v1+json", "application/vnd.docker.distribution.manifest.list.v2+json",
         "application/vnd.oci.image.manifest.v1+json", "application/vnd.docker.distribution.manifest.v2+json")
LIBS = "usr/lib/x86_64-linux-gnu/"

def fetch(url, token=None):
    headers = {"Accept": ",".join(KINDS), **({"Authorization": f"Bearer {token}"} if token else {})}
    for wait in (1, 2, 4, 8, None):
        try:
            with urllib.request.urlopen(urllib.request.Request(url, headers=headers), timeout=300) as r: return r.read()
        except (urllib.error.URLError, OSError):
            if wait is None: raise
            time.sleep(wait)

def wanted(m):
    """The programs, and the libraries they are linked to."""
    name = m.name.removeprefix("./")
    if name.startswith("usr/bin/mongo"): return m.isfile()
    return name.startswith(LIBS) and name.count("/") == 3 and (m.isfile() or m.issym() and "/" not in m.linkname)

def install():
    """Unpacks into a temporary directory first, so that an interrupted or a second download does no harm."""
    print(f"Downloading MongoDB {VERSION}...", file=sys.stderr, flush=True)
    os.makedirs(HOME, exist_ok=True)
    tmp = tempfile.mkdtemp(dir=HOME)
    try:
        token = json.loads(fetch("https://auth.docker.io/token?service=registry.docker.io&scope=repository:library/mongo:pull"))["token"]
        index = json.loads(fetch(f"{HUB}/manifests/{VERSION}", token))
        image = next(m["digest"] for m in index["manifests"] if m["platform"]["architecture"] == "amd64" and m["platform"]["os"] == "linux")
        layers = json.loads(fetch(f"{HUB}/manifests/{image}", token))["layers"]
        def layer(n):
            data = fetch(f"{HUB}/blobs/{layers[n]['digest']}", token)
            if "sha256:" + hashlib.sha256(data).hexdigest() != layers[n]["digest"]: raise OSError("a layer arrived damaged")
            with open(f"{tmp}/{n}.tgz", "wb") as f: f.write(data)
        with concurrent.futures.ThreadPoolExecutor(4) as pool: list(pool.map(layer, range(len(layers))))
        for n in range(len(layers)):
            with tarfile.open(f"{tmp}/{n}.tgz") as t: t.extractall(f"{tmp}/root", [m for m in t if wanted(m)], filter="data")
        try: os.rename(f"{tmp}/root", ROOT)
        except OSError:
            if not os.path.exists(f"{ROOT}/usr/bin/mongod"): raise
    finally: shutil.rmtree(tmp, ignore_errors=True)

def program(name):
    """The command that starts one of MongoDB's programs with the libraries it came with."""
    if not os.path.exists(f"{ROOT}/usr/bin/mongod"): install()
    libs = f"{ROOT}/{LIBS}"
    return [f"{libs}ld-linux-x86-64.so.2", "--library-path", libs, f"{ROOT}/usr/bin/{name}"]

def shell_home():
    """A home directory for mongosh, with its usage reports switched off."""
    home = f"{HOME}/home"; config = f"{home}/.mongodb/mongosh/config"
    if not os.path.exists(config):
        os.makedirs(os.path.dirname(config), exist_ok=True)
        with open(config, "w") as f: f.write('{"enableTelemetry": false, "disableGreetingMessage": true}')
    return home

if __name__ == "__main__": print(*program(sys.argv[1] if len(sys.argv) > 1 else "mongod"))

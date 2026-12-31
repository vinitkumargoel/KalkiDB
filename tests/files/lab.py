"""What several tests of files share: requests that a test signs itself, and what the server process takes."""
import datetime, hashlib, hmac, http.client, os, shutil, subprocess, sys, tempfile, time, urllib.parse
from botocore.exceptions import BotoCoreError, ClientError
from server import EXE  # noqa: F401  (tests start tools beside it)

LONG = bool(os.environ.get("LONG"))   # run.py --long: more of everything
SKIPPED = 3                           # the exit code of a test that can't run here


def skip(why):
    print("skipped:", why)
    sys.exit(SKIPPED)


def kit():
    """The folder with Amazon's kit for JavaScript, which npm fetches once. None without npm. run.py calls this before the tests."""
    here = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../target/s3-kit")
    if not shutil.which("npm"):
        return None
    if not os.path.exists(f"{here}/node_modules/@aws-sdk/s3-presigned-post"):
        os.makedirs(here, exist_ok=True)
        subprocess.run(["npm", "install", "--prefix", here, "--no-audit", "--no-fund", "@aws-sdk/client-s3", "@aws-sdk/s3-request-presigner", "@aws-sdk/lib-storage", "@aws-sdk/s3-presigned-post"], check=True, stdout=subprocess.DEVNULL)
    return os.path.realpath(here)


def sha(b):
    return hashlib.sha256(b).hexdigest()


def code_of(f):
    """The word with which S3 refuses this, or its status where there is no body to read. None: it was done. "lost": no answer."""
    try:
        f()
    except ClientError as e:
        return e.response["Error"]["Code"]
    except BotoCoreError:
        return "lost"
    return None


def refused(f, *codes):
    got = code_of(f)
    assert got in codes, f"{got}, not {' or '.join(codes)}"


def until(f, seconds, what):
    """Waits until f gives something true, and gives that."""
    end = time.monotonic() + seconds
    while not (r := f()):
        assert time.monotonic() < end, f"not within {seconds} s: {what}"
        time.sleep(.1)
    return r


def keys_of(s3, bucket, **more):
    """All keys, page by page."""
    pages = s3.get_paginator("list_objects_v2").paginate(Bucket=bucket, **more)
    return [o["Key"] for p in pages for o in p.get("Contents", [])]


def memory(pid):
    """MB that belong to the process alone, without files in the system's cache."""
    with open(f"/proc/{pid}/status") as f:
        return next(int(x.split()[1]) for x in f if x.startswith("RssAnon")) / 1024


def secret(s):
    """Id and secret of the key that a server's own client uses."""
    c = s.s3._request_signer._credentials
    return c.access_key, c.secret_key


def sign(who, method, host, path, query=None, headers=None, body="UNSIGNED-PAYLOAD", at=None, region="us-east-1"):
    """The headers of a signed request, and its address. `path` is as people write it, `body` what x-amz-content-sha256 says. Written
    anew here, so that the tests don't rest on the same program that boto3 does, and can sign what boto3 refuses to send."""
    at = at or datetime.datetime.now(datetime.timezone.utc)
    stamp, day = at.strftime("%Y%m%dT%H%M%SZ"), at.strftime("%Y%m%d")
    mac = lambda k, t: hmac.new(k, t.encode(), hashlib.sha256).digest()
    all = {**{k.lower(): v for k, v in (headers or {}).items()}, "host": host, "x-amz-date": stamp, "x-amz-content-sha256": body}
    names = ";".join(sorted(all))
    place = urllib.parse.quote(path, safe="/-._~")
    asked = "&".join(sorted(f"{urllib.parse.quote(k, safe='-._~')}={urllib.parse.quote(v, safe='-._~')}" for k, v in (query or {}).items()))
    text = "\n".join([method, place, asked, *(f"{k}:{all[k].strip()}" for k in sorted(all)), "", names, body])
    scope = f"{day}/{region}/s3/aws4_request"
    key = ("AWS4" + who[1]).encode()
    for part in scope.split("/"):
        key = mac(key, part)
    signature = mac(key, f"AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{sha(text.encode())}").hex()
    all["authorization"] = f"AWS4-HMAC-SHA256 Credential={who[0]}/{scope}, SignedHeaders={names}, Signature={signature}"
    return all, place + ("?" + asked if asked else "")


class Line:
    """One connection that is kept. boto3 takes 2 ms of work for each request, and this a tenth of that."""

    def __init__(self, port, who):
        self.c, self.host, self.who = http.client.HTTPConnection("127.0.0.1", port, timeout=60), f"127.0.0.1:{port}", who

    def ask(self, method, path, body=None, query=None, headers=None):
        """Status, headers and body."""
        h, address = sign(self.who, method, self.host, path, query, headers)
        self.c.request(method, address, body, h)
        r = self.c.getresponse()
        return r.status, r.headers, r.read()


SHIM = """
#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
int clock_gettime(clockid_t id, struct timespec *t) {
    static int (*real)(clockid_t, struct timespec *);
    if (!real) real = dlsym(RTLD_NEXT, "clock_gettime");
    int r = real(id, t);
    long by = 0;
    FILE *f = id == CLOCK_REALTIME ? fopen(getenv("CLOCK_FILE"), "r") : 0;
    if (f) { if (fscanf(f, "%ld", &by) != 1) by = 0; fclose(f); }
    t->tv_sec += by;
    return r;
}
"""


def clock_of():
    """What sets the clock of a server by so many seconds while it runs, and the environment that this server needs. (None, {}) without a C compiler."""
    d = tempfile.mkdtemp(prefix="kalkidb-files-")
    lib, at = os.path.join(d, "clock.so"), os.path.join(d, "clock")
    with open(lib + ".c", "w") as f:
        f.write(SHIM)
    try:
        subprocess.run(["cc", "-shared", "-fPIC", "-o", lib, lib + ".c", "-ldl"], check=True, capture_output=True)
    except (OSError, subprocess.CalledProcessError):
        return None, {}

    def set(seconds):
        with open(at + ".new", "w") as f:
            f.write(str(seconds))
        os.rename(at + ".new", at)

    set(0)
    return set, {"LD_PRELOAD": lib, "CLOCK_FILE": at}

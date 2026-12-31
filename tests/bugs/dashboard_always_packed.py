"""The dashboard's pages come packed only for clients that can unpack them: curl got bytes that nobody can read."""
import http.client, zlib
from lab import *

at = port()
s = Server("--dashboard", f"127.0.0.1:{at}")


def get(path, how, tag=None):
    c = http.client.HTTPConnection("127.0.0.1", at, timeout=10)
    c.putrequest("GET", path, skip_accept_encoding=True)
    if how is not None:
        c.putheader("Accept-Encoding", how)
    if tag:
        c.putheader("If-None-Match", tag)
    c.endheaders()
    r = c.getresponse()
    return r.status, r.headers, r.read()


wrong = []
for path, begins in (("/", b"<!DOCTYPE html>"), ("/app.js", None), ("/app.css", None), ("/logo.svg", b"<svg")):
    plain = get(path, None)[2]
    if begins and not plain.startswith(begins):
        wrong.append(f"{path} begins with {plain[:20]!r}")
    for how, packed in ((None, False), ("identity", False), ("gzip", False), ("deflate;q=0", False), ("*;q=0", False), ("gzip, deflate, br, zstd", True), ("Deflate;q=0.5", True), ("*", True)):
        status, headers, body = get(path, how)
        is_packed = headers["Content-Encoding"] == "deflate"
        if status != 200 or is_packed != packed or (zlib.decompress(body) if is_packed else body) != plain or headers["Vary"] != "Accept-Encoding":
            wrong.append(f"{path} for {how}: {status}, {headers['Content-Encoding']}, {len(body)} bytes")
        # what a cache holds in one form is not taken for the other
        if get(path, how, headers["ETag"])[0] != 304 or get(path, "identity" if packed else "deflate", headers["ETag"])[0] != 200:
            wrong.append(f"{path} for {how}: a wrong answer about the tag")
verdict(wrong, "; ".join(wrong) or "all pages come as asked")

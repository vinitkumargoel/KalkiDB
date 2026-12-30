"""Makes time series buckets by hand, for the bucket_*.py programs. Goes into tests/bugs beside lab.py (which run.py must then leave out of its list, too)."""
from lab import *
import datetime
from bson import ObjectId

T = 1_780_000_000_000


def again(k):
    """Words of a column that say `k` times: the last value 120 times more."""
    o = b""
    while k:
        words = []
        while k and len(words) < 16:
            m = min(k, 16)
            words.append(struct.pack("<Q", (m - 1) << 4 | 15))
            k -= m
        o += bytes([0x80 | len(words) - 1]) + b"".join(words)
    return o


def column(kind, value, k=0):
    """A value of this BSON type, 1 + 120 k times."""
    return Binary(bytes([kind, 0]) + value + again(k) + b"\0", 7)


def bucket(k, data, n=None, version=2):
    date = datetime.datetime.fromtimestamp(T / 1000, datetime.timezone.utc)
    data = {"t": column(9, struct.pack("<q", T), k), **data}
    ends = {f: date if f == "t" else 0 for f in data}
    return {"_id": ObjectId(struct.pack(">I", T // 1000) + b"abcdefgh"), "control": {"version": version, "min": ends, "max": ends, "count": n or 1 + 120 * k}, "data": data}


def insert(w, b):
    return w.run({"insert": "s", "documents": [b], "rawData": True}, "db")


def peak(s):
    """The most memory the server has had, in MB."""
    return next(int(l.split()[1]) >> 10 for l in open(f"/proc/{s.p.pid}/status") if l.startswith("VmHWM"))
